//! Live lists: many of them share one source, and the store finds the changed rows of each one.
//!
//! The source has no contents. It delivers the changed rows of all lists, with the columns that the
//! lists compare in front. The rows of a list come from an ordinary query, which can use indexes.

use std::cmp::Ordering;

use frt_app_schema::{Condition, Followed, Test};
use frt_sync::value::{Row, Value};

/// What the store needs to know of a live query that is a list.
#[derive(Debug, Clone)]
pub(crate) struct List {
    /// The source for all values. Its first columns are those of `followed.conditions`.
    pub(crate) followed: Followed,
    /// The table, and the conditions for which an index would help.
    pub(crate) table: String,
    pub(crate) conditions: Vec<Condition>,
}

impl List {
    /// The parameters that the source needs.
    pub(crate) fn source_params(&self, params: &[Value]) -> Vec<Value> {
        let used = self.followed.params.iter();
        used.map(|no| params[*no].clone()).collect()
    }

    /// Which rows of the source belong to the list with these values.
    pub(crate) fn filter(&self, params: &[Value]) -> Filter {
        let tests = self.followed.conditions.iter();
        Filter(tests.map(|one| Range::new(&one.test, params)).collect())
    }

    /// Whether one of these indexes finds the rows of a list without reading many others.
    ///
    /// It has to begin with all columns that must be equal to something, in any order. Without such
    /// columns, it has to begin with one that must be in a range.
    pub(crate) fn has_index<'a>(&self, mut indexes: impl Iterator<Item = Vec<&'a str>>) -> bool {
        let is_equal = |one: &&Condition| matches!(one.test, Test::Equals(_) | Test::In(_));
        let mut equal: Vec<_> = (self.conditions.iter().filter(is_equal))
            .map(|one| one.column.as_str())
            .collect();
        equal.sort_unstable();
        equal.dedup();
        self.conditions.is_empty()
            || indexes.any(|index| match index.get(..equal.len()) {
                Some([]) => (index.first())
                    .is_some_and(|first| self.conditions.iter().any(|one| one.column == *first)),
                Some(first) => equal.iter().all(|column| first.contains(column)),
                None => false,
            })
    }
}

/// The conditions of one list, with its values.
#[derive(Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Filter(Vec<Range>);

impl Filter {
    /// The columns of the list, if the row belongs to it.
    pub(crate) fn choose<'a>(&self, row: &'a Row) -> Option<&'a [Value]> {
        let (compared, rest) = row.split_at_checked(self.0.len())?;
        let mut tests = self.0.iter().zip(compared);
        tests.all(|(range, value)| range.has(value)).then_some(rest)
    }
}

/// The values that a column can have. `NULL` is never one of them, and a bound that is `NULL` leaves
/// none.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Range {
    In(Vec<Value>),
    /// The flag says whether the bound itself is part of it.
    Between(Option<(Value, bool)>, Option<(Value, bool)>),
}

impl Range {
    fn new(test: &Test, params: &[Value]) -> Self {
        let value = |no: &usize| params[*no].clone();
        match test {
            Test::Equals(no) => Self::In(vec![value(no)]),
            Test::In(list) => Self::In(list.iter().map(value).collect()),
            Test::Between(low, high) => {
                Self::Between(Some((value(low), true)), Some((value(high), true)))
            }
            Test::Less(no) => Self::Between(None, Some((value(no), false))),
            Test::LessOrEqual(no) => Self::Between(None, Some((value(no), true))),
            Test::Greater(no) => Self::Between(Some((value(no), false)), None),
            Test::GreaterOrEqual(no) => Self::Between(Some((value(no), true)), None),
        }
    }

    fn has(&self, value: &Value) -> bool {
        let is = |bound: &Option<(Value, bool)>, wanted: Ordering| {
            bound.as_ref().is_none_or(|(bound, included)| {
                compare(value, bound)
                    .is_some_and(|found| found == wanted || (*included && found.is_eq()))
            })
        };
        match self {
            Self::In(list) => list
                .iter()
                .any(|one| compare(value, one) == Some(Ordering::Equal)),
            Self::Between(low, high) => is(low, Ordering::Greater) && is(high, Ordering::Less),
        }
    }
}

/// As fdb compares two values of the same type. `None` for `NULL`. There are no floating-point
/// numbers here, see [`frt_app_schema::split`].
fn compare(one: &Value, other: &Value) -> Option<Ordering> {
    Some(match (one, other) {
        (Value::Bool(one), Value::Bool(other)) => one.cmp(other),
        (Value::Int32(one), Value::Int32(other)) => one.cmp(other),
        (Value::Int64(one), Value::Int64(other)) => one.cmp(other),
        (Value::UInt64(one), Value::UInt64(other)) => one.cmp(other),
        (Value::Timestamp(one), Value::Timestamp(other)) => one.cmp(other),
        (Value::Text(one), Value::Text(other)) => one.as_bytes().cmp(other.as_bytes()),
        (Value::Bytes(one), Value::Bytes(other)) => one.cmp(other),
        _ => return None,
    })
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
