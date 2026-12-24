//! Rows that are worked out in memory, on top of a database.
//!
//! Many changes can be applied, undone and repeated here. Only the difference between the start and
//! the end is written, so a view does not see the steps in between.

use std::collections::BTreeMap;

use crate::errors::{Error, Result};
use crate::schema::{IndexNo, Schema, TableNo};
use crate::tx::{RowChange, Tx};
use crate::value::{Key, Row, Value, row_bytes};

/// A row that was read or changed.
struct Cell {
    /// As it is in the database.
    start: Option<Row>,
    now: Option<Row>,
}

pub struct Rows<'a, T> {
    schema: &'a Schema,
    tx: &'a T,
    cells: BTreeMap<TableNo, BTreeMap<Key, Cell>>,
    /// The unique values of the rows that were changed, as they are now.
    owners: BTreeMap<IndexNo, BTreeMap<Vec<Value>, Key>>,
    bytes: usize,
}

impl<'a, T: Tx> Rows<'a, T> {
    /// `tx` must have the tables of `schema`.
    pub fn new(schema: &'a Schema, tx: &'a T) -> Self {
        Self {
            schema,
            tx,
            cells: BTreeMap::new(),
            owners: BTreeMap::new(),
            bytes: 0,
        }
    }

    pub fn schema(&self) -> &'a Schema {
        self.schema
    }

    /// The size of everything that was read or replaced so far. It only grows.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn cell(&self, table: TableNo, key: &Key) -> Option<&Cell> {
        self.cells.get(&table)?.get(key)
    }

    /// The row as it is now.
    pub fn get(&mut self, table: TableNo, key: &Key) -> Result<Option<&Row>> {
        let cells = self.cells.entry(table).or_default();
        if !cells.contains_key(key) {
            let row = self.tx.get(table, key)?;
            self.bytes += row.as_ref().map_or(0, row_bytes);
            let cell = Cell {
                start: row.clone(),
                now: row,
            };
            cells.insert(key.clone(), cell);
        }
        Ok(cells[key].now.as_ref())
    }

    /// The row that has these values in a unique index now. None of them is `NULL`.
    pub fn unique_owner(&self, no: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        if let Some(key) = self.owners.get(&no).and_then(|owners| owners.get(values)) {
            return Ok(Some(key.clone()));
        }
        let Some(key) = self.tx.unique_owner(no, values)? else {
            return Ok(None);
        };
        // The database does not know what has changed here since.
        let given_up = (self.schema.index(no))
            .and_then(|index| Some((index, self.cell(index.table, &key)?)))
            .is_some_and(|(index, cell)| {
                let now = cell.now.as_ref().and_then(|row| index.values_of(row));
                now.as_deref() != Some(values)
            });
        Ok((!given_up).then_some(key))
    }

    /// Replace rows, each at most once. Either all of them change, or none does.
    ///
    /// Every row must be as `old` says. The unique values must be right afterwards, but not after
    /// each single row.
    pub fn replace(&mut self, changes: &[RowChange]) -> Result<()> {
        for change in changes {
            if self.get(change.table, &change.key)? != change.old.as_ref() {
                return Err(Error::Bug(format!(
                    "a row is not as the last change left it: {change:?}"
                )));
            }
        }
        // All old values go first, because another row of the same change may take them.
        for change in changes {
            for (no, index) in self.schema.unique_of(change.table) {
                if let Some(values) = change.old.as_ref().and_then(|old| index.values_of(old)) {
                    self.owners.entry(no).or_default().remove(&values);
                }
            }
        }
        for change in changes {
            for (no, index) in self.schema.unique_of(change.table) {
                if let Some(values) = change.new.as_ref().and_then(|new| index.values_of(new)) {
                    let owners = self.owners.entry(no).or_default();
                    owners.insert(values, change.key.clone());
                }
            }
            self.bytes += change.new.as_ref().map_or(0, row_bytes);
            let cells = self.cells.entry(change.table).or_default();
            let cell = cells.get_mut(&change.key).expect("read above");
            cell.now.clone_from(&change.new);
        }
        Ok(())
    }

    /// Every row that differs from the database, sorted by table and key. Rows that are the same
    /// again are not in it.
    pub fn difference(&self) -> Vec<RowChange> {
        let mut difference = Vec::new();
        for (&table, cells) in &self.cells {
            for (key, cell) in cells {
                if cell.start != cell.now {
                    difference.push(RowChange {
                        table,
                        key: key.clone(),
                        old: cell.start.clone(),
                        new: cell.now.clone(),
                    });
                }
            }
        }
        difference
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tables::{TASKS, schema, task, task_key};
    use crate::tx::Records;
    use crate::tx_mem::MemTx;

    fn row(id: u64, old: Option<&str>, new: Option<&str>) -> RowChange {
        RowChange {
            table: TASKS,
            key: task_key(id),
            old: old.map(|title| task(id, title, 0)),
            new: new.map(|title| task(id, title, 0)),
        }
    }

    fn owner(rows: &Rows<MemTx>, title: &str) -> Option<Key> {
        let values = [Value::UInt64(7), Value::Text(title.into())];
        rows.unique_owner(IndexNo(0), &values).unwrap()
    }

    #[test]
    fn the_difference_leaves_out_rows_that_are_the_same_again() {
        let schema = schema();
        let mut tx = MemTx::new(&schema);
        let start = [row(1, None, Some("a")), row(2, None, Some("b"))];
        tx.write(&start, &Records::default()).unwrap();
        let mut rows = Rows::new(&schema, &tx);
        rows.replace(&[row(1, Some("a"), Some("x")), row(2, Some("b"), None)])
            .unwrap();
        rows.replace(&[row(1, Some("x"), Some("a")), row(3, None, Some("c"))])
            .unwrap();
        rows.replace(&[row(3, Some("c"), None)]).unwrap();
        assert_eq!(rows.difference(), [row(2, Some("b"), None)]);
    }

    #[test]
    fn a_unique_value_belongs_to_the_row_that_has_it_now() {
        let schema = schema();
        let mut tx = MemTx::new(&schema);
        let start = [row(1, None, Some("a")), row(2, None, Some("b"))];
        tx.write(&start, &Records::default()).unwrap();
        let mut rows = Rows::new(&schema, &tx);
        assert_eq!(owner(&rows, "a"), Some(task_key(1)));
        rows.get(TASKS, &task_key(1)).unwrap();
        assert_eq!(owner(&rows, "a"), Some(task_key(1)), "only read");

        rows.replace(&[row(1, Some("a"), Some("c"))]).unwrap();
        assert_eq!(owner(&rows, "a"), None);
        assert_eq!(owner(&rows, "c"), Some(task_key(1)));
        rows.replace(&[row(1, Some("c"), Some("b")), row(2, Some("b"), Some("c"))])
            .unwrap();
        assert_eq!(owner(&rows, "b"), Some(task_key(1)));
        assert_eq!(owner(&rows, "c"), Some(task_key(2)));
        rows.replace(&[row(1, Some("b"), None)]).unwrap();
        assert_eq!(owner(&rows, "b"), None);
    }

    #[test]
    fn a_row_that_is_not_as_expected_changes_nothing() {
        let schema = schema();
        let tx = MemTx::new(&schema);
        let mut rows = Rows::new(&schema, &tx);
        let wrong = [row(1, None, Some("a")), row(2, Some("b"), None)];
        assert!(matches!(rows.replace(&wrong), Err(Error::Bug(_))));
        assert_eq!(rows.difference(), []);
        assert_eq!(owner(&rows, "a"), None);
    }
}
