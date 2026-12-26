//! Changes that are not committed yet, for the views of the app.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use fdb_query::types::{OrdValue, Value};

use crate::staging::TableInfo;

/// The values of a primary key, in its order.
pub(crate) type RowId = Vec<OrdValue>;

/// What a staging area will do to a row. Positions are those of the columns in the table.
#[derive(Debug, Clone, PartialEq)]
pub enum StagedRow {
    /// A new row, with a value for each column.
    Inserted(Vec<Value>),
    /// New values, and amounts to add to whole numbers. No column is in both.
    Updated {
        set: Vec<(usize, Value)>,
        add: Vec<(usize, i64)>,
    },
    Deleted,
}

impl StagedRow {
    /// Do something else to the row afterwards.
    pub(crate) fn then(&mut self, next: Self) {
        match (&mut *self, next) {
            (Self::Inserted(row), Self::Updated { set, add }) => {
                change(&set, &add, Some, row);
            }
            (
                Self::Updated { set, add },
                Self::Updated {
                    set: next_set,
                    add: next_add,
                },
            ) => {
                for (column, value) in next_set {
                    add.retain(|(other, _)| *other != column);
                    put(set, column, value);
                }
                for (column, amount) in next_add {
                    if let Some((_, value)) = set.iter_mut().find(|(other, _)| *other == column) {
                        *value = added(value, amount).unwrap_or_else(|| value.clone());
                        continue;
                    }
                    let before = add.iter().find(|(other, _)| *other == column);
                    let sum = before.map_or(0, |(_, amount)| *amount);
                    put(add, column, sum.saturating_add(amount));
                }
            }
            // Nothing is left to be changed. The store will refuse this.
            (Self::Deleted, Self::Updated { .. }) => {}
            (_, next) => *self = next,
        }
    }
}

fn put<T>(list: &mut Vec<(usize, T)>, column: usize, value: T) {
    match list.iter_mut().find(|(other, _)| *other == column) {
        Some((_, old)) => *old = value,
        None => list.push((column, value)),
    }
}

/// Change the values of a row. `place` is where a column of the table is in the row.
pub(crate) fn change(
    set: &[(usize, Value)],
    add: &[(usize, i64)],
    place: impl Fn(usize) -> Option<usize>,
    row: &mut [Value],
) {
    for (column, value) in set {
        if let Some(place) = place(*column) {
            row[place] = value.clone();
        }
    }
    for (column, amount) in add {
        // The store refuses what cannot be added, so until then the row stays as it is.
        if let Some(place) = place(*column)
            && let Some(sum) = added(&row[place], *amount)
        {
            row[place] = sum;
        }
    }
}

/// `None` for `NULL`, a value that is not a whole number, and a sum that is too large.
pub(crate) fn added(value: &Value, amount: i64) -> Option<Value> {
    match value {
        Value::Int32(value) => {
            let sum = i64::from(*value).checked_add(amount)?;
            Some(Value::Int32(sum.try_into().ok()?))
        }
        Value::Int64(value) => Some(Value::Int64(value.checked_add(amount)?)),
        Value::UInt64(value) => Some(Value::UInt64(value.checked_add_signed(amount)?)),
        _ => None,
    }
}

/// All rows that one or several staging areas will change. Views show them
/// [on top of the saved data](crate::LocalViewSet).
///
/// The effect of an SQL statement is known only to the store, so it is not in here.
#[derive(Debug, Clone, Default)]
pub struct StageOverlay {
    tables: BTreeMap<&'static str, BTreeMap<RowId, StagedRow>>,
}

impl StageOverlay {
    pub fn is_empty(&self) -> bool {
        self.tables.values().all(BTreeMap::is_empty)
    }

    /// Change a row, after what is known about it already.
    pub fn change(&mut self, table: &TableInfo, key: &[Value], row: StagedRow) {
        let key = key.iter().cloned().map(OrdValue).collect();
        self.put(table.name, key, row);
    }

    /// Put another area on top of this one.
    pub fn extend(&mut self, other: &Self) {
        for (table, rows) in &other.tables {
            for (key, row) in rows {
                self.put(table, key.clone(), row.clone());
            }
        }
    }

    fn put(&mut self, table: &'static str, key: RowId, row: StagedRow) {
        match self.tables.entry(table).or_default().entry(key) {
            Entry::Vacant(place) => _ = place.insert(row),
            Entry::Occupied(mut place) => place.get_mut().then(row),
        }
    }

    pub(crate) fn rows(&self, table: &str) -> impl Iterator<Item = (&RowId, &StagedRow)> {
        self.tables.get(table).into_iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: TableInfo = TableInfo {
        name: "t",
        columns: &[],
        key: &[0],
    };

    fn after(rows: &[StagedRow]) -> StagedRow {
        let mut overlay = StageOverlay::default();
        assert!(overlay.is_empty());
        for row in rows {
            overlay.change(&TABLE, &[Value::Int64(1)], row.clone());
        }
        assert!(!overlay.is_empty() && overlay.rows("other").next().is_none());
        overlay.rows("t").next().unwrap().1.clone()
    }

    #[test]
    fn later_changes_of_a_row_come_on_top() {
        use StagedRow::*;
        let int = Value::Int64;
        let updated = |set: &[(usize, i64)], add: &[(usize, i64)]| Updated {
            set: set.iter().map(|&(no, value)| (no, int(value))).collect(),
            add: add.to_vec(),
        };
        let row = |values: [i64; 3]| Inserted(values.map(int).into());
        let cases = [
            (
                vec![updated(&[(1, 5)], &[]), updated(&[(1, 6)], &[])],
                updated(&[(1, 6)], &[]),
            ),
            // Added to what was set, but set after what was added.
            (
                vec![updated(&[(1, 5)], &[]), updated(&[], &[(1, 2)])],
                updated(&[(1, 7)], &[]),
            ),
            (
                vec![updated(&[], &[(1, 2)]), updated(&[(1, 5)], &[])],
                updated(&[(1, 5)], &[]),
            ),
            (
                vec![updated(&[], &[(1, 2)]), updated(&[], &[(1, 3)])],
                updated(&[], &[(1, 5)]),
            ),
            (
                vec![row([1, 2, 3]), updated(&[(1, 9)], &[(2, 1)])],
                row([1, 9, 4]),
            ),
            (vec![updated(&[(1, 5)], &[]), Deleted], Deleted),
            (vec![Deleted, updated(&[(1, 5)], &[])], Deleted),
            (vec![Deleted, row([1, 2, 3])], row([1, 2, 3])),
        ];
        for (rows, expected) in cases {
            assert_eq!(after(&rows), expected, "{rows:?}");
        }
    }

    #[test]
    fn only_possible_sums_are_added() {
        assert_eq!(added(&Value::Int32(i32::MAX), 1), None);
        assert_eq!(added(&Value::Int32(1), -2), Some(Value::Int32(-1)));
        assert_eq!(added(&Value::UInt64(1), -2), None);
        assert_eq!(added(&Value::Int64(i64::MAX), 1), None);
        assert_eq!(added(&Value::Null, 1), None);
        let mut row = [Value::Null, Value::Int64(4)];
        change(
            &[],
            &[(0, 1), (1, 1), (7, 1)],
            |no| (no < 2).then_some(no),
            &mut row,
        );
        assert_eq!(row, [Value::Null, Value::Int64(5)]);
    }
}
