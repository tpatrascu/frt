//! What has changed in one live query since the app has seen it.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use arrow_schema::SchemaRef;
use fdb::ExecBatch;
use fdb::exec::batch::rows_to_record_batch;
use frt_sync::tx_fdb::{row_from_fdb, to_fdb};
use frt_sync::value::{Row, Value};

/// What the map needs for each row besides its values.
const ENTRY_BYTES: usize = 48;

/// Rows with their weights, as a source delivers them.
pub(crate) type Weighted = Vec<(Row, i64)>;

/// How often each row was added, minus how often it was removed.
///
/// Rows are merged as a whole, and values only if all of their bits are equal. So it does not matter
/// whether the query has a key, and `-0.0` and `NaN` neither get lost nor stay for ever.
#[derive(Debug, Default)]
pub(crate) struct Waiting {
    rows: BTreeMap<Row, i64>,
    bytes: usize,
}

pub(crate) fn memory_of(row: &[Value]) -> usize {
    let long = |value: &Value| match value {
        Value::Text(text) => text.len(),
        Value::Bytes(bytes) => bytes.len(),
        _ => 0,
    };
    let values: usize = row.iter().map(long).sum();
    ENTRY_BYTES + size_of_val(row) + values
}

impl Waiting {
    pub(crate) fn add(&mut self, row: &[Value], weight: i64) {
        if weight == 0 {
            return;
        }
        // Most changed rows are new here, or go away again. Both need the row only once.
        match self.rows.entry(row.to_vec()) {
            Entry::Vacant(entry) => {
                self.bytes += memory_of(row);
                entry.insert(weight);
            }
            Entry::Occupied(mut entry) => {
                *entry.get_mut() += weight;
                if *entry.get() == 0 {
                    entry.remove();
                    self.bytes -= memory_of(row);
                }
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// About the memory that it needs.
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn batch(&self, schema: &SchemaRef) -> Result<ExecBatch, String> {
        let rows = self.rows.iter();
        let (rows, weights): (Vec<_>, Vec<_>) = rows
            .map(|(row, weight)| (row.iter().map(to_fdb).collect(), *weight))
            .unzip();
        let batch = rows_to_record_batch(schema, &rows).map_err(|err| err.to_string())?;
        ExecBatch::with_weights(batch, weights.into()).map_err(|err| err.to_string())
    }
}

/// The rows of a batch. Without weights, each is there once.
pub(crate) fn rows_of(batch: &ExecBatch) -> Result<Weighted, String> {
    let mut rows = Vec::with_capacity(batch.num_rows());
    batch
        .append_rows(&mut rows)
        .map_err(|err| err.to_string())?;
    let weights = batch.weights_slice();
    let rows = rows.into_iter().enumerate().map(|(no, row)| {
        let row = row_from_fdb(row).map_err(|err| err.to_string())?;
        Ok((row, weights.map_or(1, |weights| weights[no])))
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn double(value: f64) -> Row {
        vec![Value::Float64(value)]
    }

    #[test]
    fn what_adds_up_to_nothing_is_gone() {
        let mut waiting = Waiting::default();
        for (value, weight) in [(1.0, 1), (0.0, 1), (-0.0, -1), (f64::NAN, 2), (1.0, -1)] {
            waiting.add(&double(value), weight);
        }
        waiting.add(&double(5.0), 0);
        assert_eq!(waiting.rows.len(), 3);
        waiting.add(&double(f64::NAN), -2);
        waiting.add(&double(-0.0), 1);
        assert_eq!(waiting.bytes, memory_of(&double(0.0)));
        assert_eq!(waiting.rows, BTreeMap::from([(double(0.0), 1)]));
        waiting.clear();
        assert!(waiting.is_empty());
        assert_eq!(waiting.bytes, 0);
    }

    #[test]
    fn a_row_can_be_there_several_times() {
        let mut waiting = Waiting::default();
        let row = vec![Value::Text("a".into()), Value::Null];
        for weight in [1, 1, 1, -1] {
            waiting.add(&row, weight);
        }
        assert_eq!(waiting.rows, BTreeMap::from([(row, 2)]));
    }
}
