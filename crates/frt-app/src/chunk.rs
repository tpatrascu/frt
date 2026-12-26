//! The memory of a [`LiveTable`](crate::LiveTable): batches, and which of their rows are in use.

use std::sync::{Arc, Mutex, PoisonError};

use arrow_array::cast::AsArray;
use arrow_array::{Array, RecordBatch, RecordBatchOptions, UInt32Array};
use arrow_schema::{DataType, SchemaRef};
use fdb_query::exec::batch::ExecBatch;

use crate::bundle::{Batch, BatchId, BundleError};

/// Smaller batches are copied, and larger ones stay where they are.
pub(crate) const SMALL_BATCH_BYTES: usize = 64 * 1024;

/// With more small chunks than this, they become one. Otherwise a list that changes for hours would
/// end up with a chunk per row.
pub(crate) const MAX_SMALL_CHUNKS: usize = 32;

/// Batches that the store can use again.
#[derive(Debug, Default)]
pub(crate) struct Releases(Mutex<Vec<BatchId>>);

impl Releases {
    pub(crate) fn take(&self) -> Vec<BatchId> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Releases its batch when nobody reads it anymore. That includes the thread that prepares an
/// update, so the store never writes over rows that are being read.
#[derive(Debug)]
struct Lease {
    id: BatchId,
    releases: Arc<Releases>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut released = (self.releases.0.lock()).unwrap_or_else(PoisonError::into_inner);
        released.push(self.id);
    }
}

/// A batch that has arrived and is in use until it is dropped.
#[derive(Debug, Clone)]
pub(crate) struct Arrived {
    pub(crate) rows: ExecBatch,
    // Below the rows, because fields are dropped in this order.
    lease: Option<Arc<Lease>>,
}

impl Arrived {
    pub(crate) fn new(batch: Batch, releases: &Arc<Releases>) -> Self {
        let lease = batch.id.map(|id| {
            Arc::new(Lease {
                id,
                releases: Arc::clone(releases),
            })
        });
        Self {
            rows: batch.rows,
            lease,
        }
    }

    /// Check that the rows have these columns, and give them the names from there.
    pub(crate) fn check(&mut self, schema: &SchemaRef) -> Result<(), BundleError> {
        let batch = &self.rows.batch;
        let fail = |what| Err(BundleError::Columns(what));
        if batch.num_columns() != schema.fields().len() {
            let (got, expected) = (batch.num_columns(), schema.fields().len());
            return fail(format!("{got} columns instead of {expected}"));
        }
        if u32::try_from(batch.num_rows()).is_err() {
            return fail(format!("{} rows in one batch", batch.num_rows()));
        }
        for (values, field) in batch.columns().iter().zip(schema.fields()) {
            let (name, expected) = (field.name(), field.data_type());
            if values.data_type() != expected {
                let got = values.data_type();
                return fail(format!("'{name}' has type {got} instead of {expected}"));
            }
            if !field.is_nullable() && values.null_count() > 0 {
                return fail(format!("'{name}' contains NULL"));
            }
        }
        // The fields of a batch are public, so its constructor may not have checked the weights.
        if let Some(weights) = &self.rows.weights
            && (weights.len() != batch.num_rows() || weights.null_count() > 0)
        {
            return fail("a row has no weight".into());
        }
        let options = RecordBatchOptions::new().with_row_count(Some(batch.num_rows()));
        let columns = batch.columns().to_vec();
        let named = RecordBatch::try_new_with_options(Arc::clone(schema), columns, &options);
        self.rows.batch = named.map_err(|error| BundleError::Columns(error.to_string()))?;
        Ok(())
    }

    pub(crate) fn weight(&self, row: usize) -> i64 {
        (self.rows.weights.as_ref()).map_or(1, |weights| weights.value(row))
    }
}

/// A batch or a chunk, and a row in it.
pub(crate) type Place = (u32, u32);

/// Rows in one piece of memory.
#[derive(Debug, Clone)]
pub(crate) struct Chunk {
    pub(crate) batch: RecordBatch,
    lease: Option<Arc<Lease>>,
    /// A bit for each row that the table contains.
    live: Vec<u64>,
    pub(crate) live_rows: usize,
    /// Copied, and small enough to be copied again.
    pub(crate) small: bool,
}

impl Chunk {
    /// Keep a batch where it is. No row is in use yet.
    fn keep(arrived: &Arrived) -> Self {
        let batch = arrived.rows.batch.clone();
        Self {
            live: vec![0; batch.num_rows().div_ceil(64)],
            live_rows: 0,
            small: false,
            batch,
            lease: arrived.lease.clone(),
        }
    }

    /// Copy rows of several batches one after the other. All of them are in use.
    pub(crate) fn copy(
        schema: &SchemaRef,
        sources: &[(&RecordBatch, Vec<u32>)],
    ) -> Result<Self, BundleError> {
        let copy = || {
            let parts = sources.iter().map(|(batch, rows)| {
                let rows = UInt32Array::from(rows.clone());
                ExecBatch::new((*batch).clone()).take(&rows)
            });
            let parts = parts.collect::<fdb_query::error::Result<Vec<_>>>()?;
            // Texts would still point to the old memory without `detached`.
            ExecBatch::concat(schema, &parts)?.detached()
        };
        let copied = copy().map_err(|error| BundleError::Copy(error.to_string()))?;
        let batch = copied.batch;
        let rows = batch.num_rows();
        let mut live = vec![u64::MAX; rows.div_ceil(64)];
        if let Some(last) = live.last_mut()
            && !rows.is_multiple_of(64)
        {
            *last = (1 << (rows % 64)) - 1;
        }
        Ok(Self {
            small: logical_bytes(&batch) < SMALL_BATCH_BYTES,
            batch,
            lease: None,
            live,
            live_rows: rows,
        })
    }

    fn is_live(&self, row: usize) -> bool {
        self.live[row / 64] & (1 << (row % 64)) != 0
    }

    fn add(&mut self, row: usize) {
        debug_assert!(!self.is_live(row));
        self.live[row / 64] |= 1 << (row % 64);
        self.live_rows += 1;
    }

    pub(crate) fn remove(&mut self, row: usize) {
        debug_assert!(self.is_live(row));
        self.live[row / 64] &= !(1 << (row % 64));
        self.live_rows -= 1;
    }

    /// The rows in use.
    pub(crate) fn rows(&self) -> Vec<u32> {
        let mut rows = Vec::with_capacity(self.live_rows);
        for (word, &bits) in self.live.iter().enumerate() {
            let mut bits = bits;
            while bits != 0 {
                rows.push(word as u32 * 64 + bits.trailing_zeros());
                bits &= bits - 1;
            }
        }
        rows
    }

    /// Whether less than a quarter is in use.
    pub(crate) fn is_sparse(&self) -> bool {
        is_sparse(self.live_rows, self.batch.num_rows())
    }

    pub(crate) fn batch_id(&self) -> Option<BatchId> {
        self.lease.as_ref().map(|lease| lease.id)
    }
}

fn is_sparse(live: usize, total: usize) -> bool {
    live.saturating_mul(4) < total
}

/// Make chunks of the rows that a table takes from the batches, given as batch and row. Returns
/// also where each of them is now, as chunk and row.
///
/// Small batches are copied, and large ones of which the table needs only a little.
pub(crate) fn store(
    schema: &SchemaRef,
    arrived: &[Arrived],
    wanted: impl Iterator<Item = Place> + Clone,
) -> Result<(Vec<Chunk>, Vec<Place>), BundleError> {
    let mut counts = vec![0; arrived.len()];
    wanted
        .clone()
        .for_each(|(batch, _)| counts[batch as usize] += 1);
    let copied = |(batch, &count): (&Arrived, &usize)| {
        let batch = &batch.rows.batch;
        is_sparse(count, batch.num_rows()) || logical_bytes(batch) < SMALL_BATCH_BYTES
    };
    let copied: Vec<_> = arrived.iter().zip(&counts).map(copied).collect();
    let mut chunks = Vec::new();
    let mut places = Vec::new();
    // For each batch its chunk, unless nothing of it stays.
    let mut numbers = vec![0; arrived.len()];
    for (at, batch) in arrived.iter().enumerate() {
        if counts[at] > 0 {
            numbers[at] = chunks.len() as u32;
            // Those to be copied follow below.
            chunks.push(Chunk::keep(batch));
        }
    }
    let mut taken = vec![Vec::new(); arrived.len()];
    for (batch, row) in wanted {
        let at = batch as usize;
        if copied[at] {
            places.push((numbers[at], taken[at].len() as u32));
            taken[at].push(row);
        } else {
            places.push((numbers[at], row));
            chunks[numbers[at] as usize].add(row as usize);
        }
    }
    for (at, rows) in taken.into_iter().enumerate() {
        if !rows.is_empty() {
            let source = [(&arrived[at].rows.batch, rows)];
            chunks[numbers[at] as usize] = Chunk::copy(schema, &source)?;
        }
    }
    Ok((chunks, places))
}

/// What the rows of a batch need themselves. The memory behind it can be much larger, for example if
/// the batch is a part of another one.
pub(crate) fn logical_bytes(batch: &RecordBatch) -> usize {
    let columns = batch.columns().iter();
    columns.map(|column| array_bytes(column)).sum()
}

fn array_bytes(array: &dyn Array) -> usize {
    // Shorter texts are in the view itself.
    let long = |len: u32| if len > 12 { len as usize } else { 0 };
    let views =
        |views: &[u128]| -> usize { views.iter().map(|&view| 16 + long(view as u32)).sum() };
    let nulls = array.nulls().map_or(0, |_| array.len().div_ceil(8));
    let values = match array.data_type() {
        DataType::Boolean => array.len().div_ceil(8),
        DataType::Utf8View => views(array.as_string_view().views()),
        DataType::BinaryView => views(array.as_binary_view().views()),
        DataType::List(_) => {
            let lists = array.as_list::<i32>();
            let ends = lists.value_offsets();
            let (first, last) = (ends[0] as usize, ends[lists.len()] as usize);
            4 * ends.len() + array_bytes(&lists.values().slice(first, last - first))
        }
        other => other.primitive_width().unwrap_or(0) * array.len(),
    };
    nulls + values
}
