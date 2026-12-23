//! A database of sorted maps. It finds mistakes in the rules, and is fast enough to try millions of
//! changes.

use std::collections::{BTreeMap, BTreeSet};

use crate::errors::{Error, Result};
use crate::schema::{IndexNo, Schema, TableNo};
use crate::tx::{RowChange, Tx};
use crate::value::{Key, Row, Value};

#[derive(Debug, Clone)]
pub struct MemTx<'a> {
    schema: &'a Schema,
    rows: BTreeMap<TableNo, BTreeMap<Key, Row>>,
    owners: BTreeMap<IndexNo, BTreeMap<Vec<Value>, Key>>,
}

impl<'a> MemTx<'a> {
    pub fn new(schema: &'a Schema) -> Self {
        Self {
            schema,
            rows: schema
                .tables()
                .map(|(no, _)| (no, BTreeMap::new()))
                .collect(),
            owners: schema
                .unique()
                .map(|(no, _)| (no, BTreeMap::new()))
                .collect(),
        }
    }

    /// All rows of all tables.
    pub fn rows(&self) -> &BTreeMap<TableNo, BTreeMap<Key, Row>> {
        &self.rows
    }

    /// Refuse what a real database would refuse. Until then, nothing has changed.
    fn check(&self, difference: &[RowChange]) -> Result<()> {
        let bug = |text: &str, row: &RowChange| Err(Error::Bug(format!("{text}: {row:?}")));
        let mut written = BTreeSet::new();
        for row in difference {
            if self.get(row.table, &row.key)? != row.old {
                return bug("the stored row differs from the old one", row);
            }
            if !written.insert((row.table, &row.key)) {
                return bug("a row is written twice", row);
            }
        }
        let mut taken = BTreeSet::new();
        for row in difference {
            for (no, index) in self.schema.unique_of(row.table) {
                let Some(values) = row.new.as_ref().and_then(|new| index.values_of(new)) else {
                    continue;
                };
                // The old values of a row that is written too become free.
                let owner = self.owners[&no].get(&values);
                if owner.is_some_and(|owner| !written.contains(&(row.table, owner)))
                    || !taken.insert((no, values))
                {
                    return bug("a unique value is taken", row);
                }
            }
        }
        Ok(())
    }
}

impl Tx for MemTx<'_> {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        Ok(self.rows[&table].get(key).cloned())
    }

    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        Ok(self.owners[&index].get(values).cloned())
    }

    fn write(&mut self, difference: &[RowChange]) -> Result<()> {
        self.check(difference)?;
        // All old values go first, because another row of the same difference may take them.
        for row in difference {
            for (no, index) in self.schema.unique_of(row.table) {
                if let Some(values) = row.old.as_ref().and_then(|old| index.values_of(old)) {
                    self.owners.entry(no).or_default().remove(&values);
                }
            }
        }
        for row in difference {
            let rows = self.rows.entry(row.table).or_default();
            let Some(new) = &row.new else {
                rows.remove(&row.key);
                continue;
            };
            rows.insert(row.key.clone(), new.clone());
            for (no, index) in self.schema.unique_of(row.table) {
                if let Some(values) = index.values_of(new) {
                    let owners = self.owners.entry(no).or_default();
                    owners.insert(values, row.key.clone());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tables::{TASKS, schema, task, task_key};

    fn row(id: u64, old: Option<&str>, new: Option<&str>) -> RowChange {
        RowChange {
            table: TASKS,
            key: task_key(id),
            old: old.map(|title| task(id, title, 0)),
            new: new.map(|title| task(id, title, 0)),
        }
    }

    #[test]
    fn a_wrong_difference_changes_nothing() {
        let schema = schema();
        let mut tx = MemTx::new(&schema);
        tx.write(&[row(1, None, Some("a")), row(2, None, Some("b"))])
            .unwrap();
        let before = tx.rows().clone();
        let wrong = [
            vec![row(3, None, Some("c")), row(1, Some("x"), None)],
            vec![row(3, None, Some("c")), row(1, None, Some("d"))],
            vec![row(3, None, Some("c")), row(4, None, Some("c"))],
            vec![row(3, None, Some("a"))],
            vec![row(3, None, Some("c")), row(3, None, Some("d"))],
        ];
        for difference in wrong {
            assert!(matches!(tx.write(&difference), Err(Error::Bug(_))));
            assert_eq!(tx.rows(), &before);
        }
    }

    #[test]
    fn unique_values_can_be_swapped() {
        let schema = schema();
        let title = |title: &str| [Value::UInt64(7), Value::Text(title.into())];
        let mut tx = MemTx::new(&schema);
        tx.write(&[row(1, None, Some("a")), row(2, None, Some("b"))])
            .unwrap();
        tx.write(&[row(1, Some("a"), Some("b")), row(2, Some("b"), Some("a"))])
            .unwrap();
        assert_eq!(
            tx.unique_owner(IndexNo(0), &title("a")),
            Ok(Some(task_key(2)))
        );
        assert_eq!(
            tx.unique_owner(IndexNo(0), &title("b")),
            Ok(Some(task_key(1)))
        );
        tx.write(&[row(1, Some("b"), None)]).unwrap();
        assert_eq!(tx.unique_owner(IndexNo(0), &title("b")), Ok(None));
    }
}
