//! Values of a column.

use std::cmp::Ordering;

/// The value of one column. The types are the scalar types of fdb.
///
/// Two values are equal exactly if fdb treats them as the same content of a row: `NULL` equals
/// `NULL`, and floats are compared by their bits, so `-0.0` differs from `0.0` and a NaN equals
/// itself. Values of different types are never equal.
///
/// The order only serves sorted maps. It is the same on every device, but has no further meaning.
#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int32(i32),
    Int64(i64),
    UInt64(u64),
    Float32(f32),
    Float64(f64),
    /// Microseconds since 1970-01-01 00:00:00 UTC.
    Timestamp(i64),
    Text(String),
    Bytes(Vec<u8>),
}

impl Value {
    /// The number of the case in the encoding. Numbers are never reused.
    pub(crate) fn case(&self) -> u16 {
        match self {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Int32(_) => 2,
            Value::Int64(_) => 3,
            Value::UInt64(_) => 4,
            Value::Float32(_) => 5,
            Value::Float64(_) => 6,
            Value::Timestamp(_) => 7,
            Value::Text(_) => 8,
            Value::Bytes(_) => 9,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
}

impl Ord for Value {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
            (Value::Int32(a), Value::Int32(b)) => a.cmp(b),
            (Value::Int64(a), Value::Int64(b)) => a.cmp(b),
            (Value::UInt64(a), Value::UInt64(b)) => a.cmp(b),
            // `total_cmp` calls two floats equal only if all their bits are.
            (Value::Float32(a), Value::Float32(b)) => a.total_cmp(b),
            (Value::Float64(a), Value::Float64(b)) => a.total_cmp(b),
            (Value::Timestamp(a), Value::Timestamp(b)) => a.cmp(b),
            (Value::Text(a), Value::Text(b)) => a.cmp(b),
            (Value::Bytes(a), Value::Bytes(b)) => a.cmp(b),
            _ => self.case().cmp(&other.case()),
        }
    }
}

impl PartialOrd for Value {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Value {}

/// All values of a row, in the order of the columns of its table.
pub type Row = Vec<Value>;

/// The size of a row for the limits: 8 bytes for each value, and the length of texts and bytes.
pub fn row_bytes(row: &Row) -> usize {
    let long = |value: &Value| match value {
        Value::Text(text) => text.len(),
        Value::Bytes(bytes) => bytes.len(),
        _ => 0,
    };
    row.iter().map(|value| 8 + long(value)).sum()
}

/// The values of the key columns, in the order of the key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key(pub Vec<Value>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_equal_only_if_every_bit_is() {
        assert_eq!(Value::Null, Value::Null);
        assert_ne!(Value::Float64(0.0), Value::Float64(-0.0));
        assert_ne!(Value::Float32(0.0), Value::Float32(-0.0));
        assert_eq!(Value::Float64(f64::NAN), Value::Float64(f64::NAN));
        assert_ne!(Value::Float64(f64::NAN), Value::Float64(-f64::NAN));
        assert_ne!(Value::Int32(1), Value::Int64(1));
        assert_ne!(Value::Int64(1), Value::Timestamp(1));
        assert_ne!(Value::Text("a".into()), Value::Bytes(b"a".to_vec()));
    }
}
