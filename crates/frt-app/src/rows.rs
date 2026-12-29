//! The result of a query that runs once.

use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use arrow_array::RecordBatch;
use arrow_schema::{Field, Schema};

use crate::backend::{Backend, StoreError};
use crate::bundle::{Batch, Version};
use crate::chunk::Arrived;
use crate::query::{Query, SingleQuery};

/// The rows of a `query!`, in the order of its `ORDER BY`. They are a copy, so they can be kept.
pub struct Rows<Q: Query> {
    version: Version,
    batches: Vec<RecordBatch>,
    query: PhantomData<fn() -> Q>,
}

/// Run a query once. It waits for the store, so this belongs on another thread than that of the user
/// interface.
pub fn read<Q: SingleQuery>(backend: &dyn Backend, query: &Q) -> Result<Rows<Q>, StoreError> {
    let (version, batches) = backend.query(&Q::INFO, query.values())?;
    let fields = Q::INFO.columns.iter().map(|column| {
        let ty = column.data_type.to_arrow_type();
        Field::new(column.name, ty, column.nullable)
    });
    let schema = Arc::new(Schema::new(fields.collect::<Vec<_>>()));
    let batches = batches.into_iter().map(|batch: Batch| {
        let mut arrived = Arrived::new(batch, &Arc::default());
        // The store gives columns of the wrong type only if it does not belong to this app.
        (arrived.check(&schema)).map_err(|_| StoreError::Internal)?;
        Ok(arrived.rows.batch)
    });
    Ok(Rows {
        version,
        batches: batches.collect::<Result<_, StoreError>>()?,
        query: PhantomData,
    })
}

impl<Q: Query> Rows<Q> {
    /// The state of the database that all rows are from.
    pub fn version(&self) -> Version {
        self.version
    }

    pub fn len(&self) -> usize {
        self.batches.iter().map(RecordBatch::num_rows).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = Q::Item<'_>> {
        let batches = self.batches.iter();
        batches.flat_map(|batch| (0..batch.num_rows()).map(|row| Q::item(batch, row)))
    }
}

impl<Q: Query> fmt::Debug for Rows<Q> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rows")
            .field("query", &Q::INFO.name)
            .field("version", &self.version)
            .field("rows", &self.len())
            .finish()
    }
}
