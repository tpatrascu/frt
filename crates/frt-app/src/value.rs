//! Values between Rust, SQL and Arrow. The macros use this for each column and parameter.

use std::hash::Hasher;

use arrow_array::Array;
use arrow_array::cast::AsArray;
use arrow_array::types::{
    Float32Type, Float64Type, Int32Type, Int64Type, TimestampMicrosecondType, UInt64Type,
};
use fdb_query::types::Value;

use crate::row::{OrdValue, SortValue};
use crate::window::WindowValue;

/// A time, in microseconds since 1970 without a time zone. The type `TIMESTAMP` of SQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Timestamp(pub i64);

impl SortValue for Timestamp {
    fn compare(&self, other: &Self) -> std::cmp::Ordering {
        self.cmp(other)
    }

    fn feed<H: Hasher>(&self, hasher: &mut H) {
        self.0.feed(hasher);
    }
}

impl WindowValue for Timestamp {
    const LAST: u64 = i64::LAST;

    fn number(self) -> u64 {
        self.0.number()
    }

    fn from_number(number: u64) -> Self {
        Self(i64::from_number(number))
    }
}

/// A value for a parameter or a column. `None` is `NULL`.
pub trait ToValue {
    fn to_value(&self) -> Value;
}

/// A value that is read from a column of a batch, or from a saved row. Text and bytes can be
/// borrowed.
///
/// The macros have checked the types, and a [`LiveTable`](crate::LiveTable) checks each batch.
pub trait FromColumn<'a>: Sized {
    /// Fails if the column has another type, or `NULL` where this type cannot be.
    fn from_array(column: &'a dyn Array, row: usize) -> Self;

    /// `None` for a value of another type.
    fn from_value(value: &'a Value) -> Option<Self>;
}

macro_rules! numbers {
    ($($kind:ty, $case:ident, $arrow:ty;)*) => {$(
        impl ToValue for $kind {
            fn to_value(&self) -> Value {
                Value::$case(*self)
            }
        }

        impl FromColumn<'_> for $kind {
            fn from_array(column: &dyn Array, row: usize) -> Self {
                column.as_primitive::<$arrow>().value(row)
            }

            fn from_value(value: &Value) -> Option<Self> {
                match value {
                    Value::$case(value) => Some(*value),
                    _ => None,
                }
            }
        }
    )*};
}

numbers! {
    i32, Int32, Int32Type;
    i64, Int64, Int64Type;
    u64, UInt64, UInt64Type;
    f32, Float32, Float32Type;
    f64, Float64, Float64Type;
}

impl ToValue for bool {
    fn to_value(&self) -> Value {
        Value::Bool(*self)
    }
}

impl FromColumn<'_> for bool {
    fn from_array(column: &dyn Array, row: usize) -> Self {
        column.as_boolean().value(row)
    }

    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

impl ToValue for Timestamp {
    fn to_value(&self) -> Value {
        Value::Timestamp(self.0)
    }
}

impl FromColumn<'_> for Timestamp {
    fn from_array(column: &dyn Array, row: usize) -> Self {
        Self(column.as_primitive::<TimestampMicrosecondType>().value(row))
    }

    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Timestamp(value) => Some(Self(*value)),
            _ => None,
        }
    }
}

impl ToValue for String {
    fn to_value(&self) -> Value {
        Value::VarChar(self.clone())
    }
}

impl<'a> FromColumn<'a> for &'a str {
    fn from_array(column: &'a dyn Array, row: usize) -> Self {
        column.as_string_view().value(row)
    }

    fn from_value(value: &'a Value) -> Option<Self> {
        match value {
            Value::VarChar(value) => Some(value),
            _ => None,
        }
    }
}

impl<'a> FromColumn<'a> for String {
    fn from_array(column: &'a dyn Array, row: usize) -> Self {
        <&str>::from_array(column, row).into()
    }

    fn from_value(value: &'a Value) -> Option<Self> {
        <&str>::from_value(value).map(Into::into)
    }
}

impl ToValue for Vec<u8> {
    fn to_value(&self) -> Value {
        Value::VarBytes(self.clone())
    }
}

impl<'a> FromColumn<'a> for &'a [u8] {
    fn from_array(column: &'a dyn Array, row: usize) -> Self {
        column.as_binary_view().value(row)
    }

    fn from_value(value: &'a Value) -> Option<Self> {
        match value {
            Value::VarBytes(value) => Some(value),
            _ => None,
        }
    }
}

impl<'a> FromColumn<'a> for Vec<u8> {
    fn from_array(column: &'a dyn Array, row: usize) -> Self {
        <&[u8]>::from_array(column, row).into()
    }

    fn from_value(value: &'a Value) -> Option<Self> {
        <&[u8]>::from_value(value).map(Into::into)
    }
}

impl<T: ToValue> ToValue for Option<T> {
    fn to_value(&self) -> Value {
        self.as_ref().map_or(Value::Null, T::to_value)
    }
}

impl<'a, T: FromColumn<'a>> FromColumn<'a> for Option<T> {
    fn from_array(column: &'a dyn Array, row: usize) -> Self {
        column.is_valid(row).then(|| T::from_array(column, row))
    }

    fn from_value(value: &'a Value) -> Option<Self> {
        match value {
            Value::Null => Some(None),
            value => T::from_value(value).map(Some),
        }
    }
}

impl<T: ToValue> ToValue for OrdValue<T> {
    fn to_value(&self) -> Value {
        self.0.to_value()
    }
}

impl<'a, T: FromColumn<'a>> FromColumn<'a> for OrdValue<T> {
    fn from_array(column: &'a dyn Array, row: usize) -> Self {
        Self(T::from_array(column, row))
    }

    fn from_value(value: &'a Value) -> Option<Self> {
        T::from_value(value).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use fdb_query::local::LocalTable;
    use fdb_query::types::{ColumnDef, DataType};

    use super::*;

    /// A value survives the way through a batch, and `NULL` too.
    fn survives<T>(data_type: DataType, values: [T; 2])
    where
        T: ToValue + PartialEq + std::fmt::Debug + for<'a> FromColumn<'a>,
    {
        let [first, second] = values;
        let values = [Some(first), None, Some(second)];
        let table = LocalTable::new("t", vec![ColumnDef::new("v", data_type, true)]);
        let rows = values.iter().map(|value| vec![value.to_value()]);
        let batch = table.batch(rows).unwrap();
        for (row, value) in values.iter().enumerate() {
            let column = batch.column(0);
            assert_eq!(Option::<T>::from_array(column, row), *value);
            assert_eq!(
                Option::<T>::from_value(&value.to_value()).as_ref(),
                Some(value)
            );
            if let Some(value) = value {
                assert_eq!(T::from_array(column, row), *value);
            }
        }
        assert_eq!(T::from_value(&Value::Null), None);
        assert_eq!(
            T::from_value(&Value::List {
                elem: fdb_query::types::ScalarType::Int32,
                depth: std::num::NonZeroU8::MIN,
                values: Vec::new(),
            }),
            None
        );
    }

    #[test]
    fn values_of_every_type_can_be_read_and_written() {
        survives(DataType::Bool, [true, false]);
        survives(DataType::Int32, [i32::MIN, 1]);
        survives(DataType::Int64, [i64::MIN, 1]);
        survives(DataType::UInt64, [u64::MAX, 1]);
        survives(DataType::Float32, [f32::MIN, 1.5]);
        survives(DataType::Float64, [f64::MIN, 1.5]);
        survives(DataType::Timestamp, [Timestamp(i64::MIN), Timestamp(1)]);
        survives(
            DataType::VarChar,
            ["", "longer than the view itself"].map(String::from),
        );
        survives(DataType::VarBytes, [&b""[..], b"\0"].map(Vec::from));
        survives(DataType::Float64, [OrdValue(f64::NAN), OrdValue(-0.0)]);
    }

    #[test]
    fn times_have_a_place_in_a_window() {
        for time in [i64::MIN, -1, 0, i64::MAX].map(Timestamp) {
            assert_eq!(Timestamp::from_number(time.number()), time);
        }
        assert!(Timestamp(-1).number() < Timestamp(0).number());
    }
}
