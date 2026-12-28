//! What the library must know about the rows of a query. The macros write this for each query.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::BitOr;
use std::sync::Arc;

use arrow_array::cast::AsArray;
use arrow_array::types::{
    Float32Type, Float64Type, Int32Type, Int64Type, TimestampMicrosecondType, UInt64Type,
};
use arrow_array::{Array, RecordBatch};
use arrow_schema::{Field, Schema, SchemaRef};
use fdb_query::types::{DataType, OrdValue as OrdAny};

/// A column of a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    pub name: &'static str,
    pub data_type: DataType,
    pub nullable: bool,
}

/// The rows of one query.
///
/// All functions get batches with exactly the [`COLUMNS`](Row::COLUMNS). A
/// [`LiveTable`](crate::LiveTable) has checked their types, and that only nullable ones contain
/// `NULL`.
pub trait Row: 'static {
    /// Finds a row. Two rows of the query never have the same key.
    type Key: Clone + Ord + Hash + fmt::Debug + Send + Sync + 'static;

    /// Rows are sorted by this, and equal ones by their key. For the order of SQL, it needs
    /// [`OrdValue`] around numbers with a fraction and around columns that can be `NULL`.
    type OrderKey: Clone + Ord + fmt::Debug + Send + Sync + 'static;

    /// What the app sees of a row. It borrows from the batch.
    type Borrowed<'a>;

    /// At most [`ColumnMask::MAX_COLUMNS`].
    const COLUMNS: &'static [Column];

    fn borrow(batch: &RecordBatch, row: usize) -> Self::Borrowed<'_>;

    fn key_at(batch: &RecordBatch, row: usize) -> Self::Key;

    fn order_key_at(batch: &RecordBatch, row: usize) -> Self::OrderKey;

    /// The columns in which two rows differ.
    fn changed_columns(
        old: &RecordBatch,
        old_row: usize,
        new: &RecordBatch,
        new_row: usize,
    ) -> ColumnMask {
        let mut changed = ColumnMask::EMPTY;
        for (column, (old, new)) in old.columns().iter().zip(new.columns()).enumerate() {
            if !same_value(old, old_row, new, new_row) {
                changed = changed | ColumnMask::of(column);
            }
        }
        changed
    }
}

/// The columns as Arrow describes them.
pub(crate) fn schema_of<R: Row>() -> SchemaRef {
    let fields = R::COLUMNS.iter().map(|column| {
        Field::new(
            column.name,
            column.data_type.to_arrow_type(),
            column.nullable,
        )
    });
    Arc::new(Schema::new(fields.collect::<Vec<_>>()))
}

/// Whether two values are the same for fdb. So `-0.0` is not `0.0`, and a `NaN` is itself.
fn same_value(a: &dyn Array, a_row: usize, b: &dyn Array, b_row: usize) -> bool {
    use arrow_schema::DataType as Arrow;
    match (a.is_null(a_row), b.is_null(b_row)) {
        (true, true) => return true,
        (false, false) => {}
        _ => return false,
    }
    macro_rules! same {
        ($array:ident :: <$kind:ty>) => {
            a.$array::<$kind>().value(a_row) == b.$array::<$kind>().value(b_row)
        };
        ($array:ident) => {
            a.$array().value(a_row) == b.$array().value(b_row)
        };
    }
    match a.data_type() {
        Arrow::Boolean => same!(as_boolean),
        Arrow::Int32 => same!(as_primitive::<Int32Type>),
        Arrow::Int64 => same!(as_primitive::<Int64Type>),
        Arrow::UInt64 => same!(as_primitive::<UInt64Type>),
        Arrow::Timestamp(..) => same!(as_primitive::<TimestampMicrosecondType>),
        Arrow::Float32 => {
            let bits = |array: &dyn Array, row| {
                let values = array.as_primitive::<Float32Type>();
                values.value(row).to_bits()
            };
            bits(a, a_row) == bits(b, b_row)
        }
        Arrow::Float64 => {
            let bits = |array: &dyn Array, row| {
                let values = array.as_primitive::<Float64Type>();
                values.value(row).to_bits()
            };
            bits(a, a_row) == bits(b, b_row)
        }
        Arrow::Utf8View => same!(as_string_view),
        Arrow::BinaryView => same!(as_binary_view),
        Arrow::List(_) => {
            let a = a.as_list::<i32>().value(a_row);
            let b = b.as_list::<i32>().value(b_row);
            a.len() == b.len() && (0..a.len()).all(|item| same_value(&a, item, &b, item))
        }
        other => unreachable!("fdb has no columns of type {other}"),
    }
}

/// A set of columns.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ColumnMask(u128);

impl ColumnMask {
    pub const MAX_COLUMNS: usize = u128::BITS as usize;
    pub const EMPTY: Self = Self(0);

    /// Only this column, by its position in the query.
    pub const fn of(column: usize) -> Self {
        assert!(column < Self::MAX_COLUMNS, "too many columns");
        Self(1 << column)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, column: usize) -> bool {
        column < Self::MAX_COLUMNS && self.0 & (1 << column) != 0
    }

    /// Whether they have a column in common.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub fn columns(self) -> impl Iterator<Item = usize> {
        (0..Self::MAX_COLUMNS).filter(move |&column| self.contains(column))
    }
}

impl BitOr for ColumnMask {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl FromIterator<usize> for ColumnMask {
    fn from_iter<I: IntoIterator<Item = usize>>(columns: I) -> Self {
        let columns = columns.into_iter().map(Self::of);
        columns.fold(Self::EMPTY, Self::bitor)
    }
}

impl fmt::Debug for ColumnMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.columns()).finish()
    }
}

/// Compact, comparable row-key token used to index per-row bindings without boxing every key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RowKeyId {
    Unit,
    I64(i64),
    U64(u64),
    Pair(u64, i64),
    Text(String),
    /// Any other key, such as those that the macros make.
    Values(Vec<OrdAny>),
}

/// Convert a [`Row::Key`] into a [`RowKeyId`]. The macros write this for each `key:`.
pub trait ToRowKeyId {
    fn to_row_key_id(&self) -> RowKeyId;
}

impl ToRowKeyId for () {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::Unit
    }
}

impl ToRowKeyId for i64 {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::I64(*self)
    }
}

impl ToRowKeyId for u64 {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::U64(*self)
    }
}

impl ToRowKeyId for (u64, i64) {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::Pair(self.0, self.1)
    }
}

impl ToRowKeyId for String {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::Text(self.clone())
    }
}

impl ToRowKeyId for RowKeyId {
    fn to_row_key_id(&self) -> RowKeyId {
        self.clone()
    }
}

/// A value in the order of `ORDER BY`: `NULL` comes last. Numbers with a fraction have the total
/// order of IEEE 754, so `-0.0` comes before `0.0`, and `NaN` has a place too.
#[derive(Debug, Clone, Copy, Default)]
pub struct OrdValue<T>(pub T);

/// What can be in an [`OrdValue`].
pub trait SortValue {
    fn compare(&self, other: &Self) -> Ordering;
    /// Equal values must feed the same.
    fn feed<H: Hasher>(&self, hasher: &mut H);
}

macro_rules! sort_value {
    ($($kind:ty),*) => {$(
        impl SortValue for $kind {
            fn compare(&self, other: &Self) -> Ordering {
                self.cmp(other)
            }

            fn feed<H: Hasher>(&self, hasher: &mut H) {
                self.hash(hasher);
            }
        }
    )*};
    ($($kind:ty),*; by bits) => {$(
        impl SortValue for $kind {
            fn compare(&self, other: &Self) -> Ordering {
                self.total_cmp(other)
            }

            fn feed<H: Hasher>(&self, hasher: &mut H) {
                self.to_bits().hash(hasher);
            }
        }
    )*};
}

sort_value!(bool, u8, i32, i64, u64, String);
sort_value!(f32, f64; by bits);

impl<T: SortValue> SortValue for Option<T> {
    fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Some(a), Some(b)) => a.compare(b),
            // `NULL` comes last.
            _ => self.is_none().cmp(&other.is_none()),
        }
    }

    fn feed<H: Hasher>(&self, hasher: &mut H) {
        self.is_some().hash(hasher);
        if let Some(value) = self {
            value.feed(hasher);
        }
    }
}

impl<T: SortValue> SortValue for Vec<T> {
    fn compare(&self, other: &Self) -> Ordering {
        let items = self.iter().zip(other).map(|(a, b)| a.compare(b));
        let first = items.into_iter().find(|order| order.is_ne());
        first.unwrap_or_else(|| self.len().cmp(&other.len()))
    }

    fn feed<H: Hasher>(&self, hasher: &mut H) {
        self.len().hash(hasher);
        self.iter().for_each(|item| item.feed(hasher));
    }
}

impl<T: SortValue> Ord for OrdValue<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.compare(&other.0)
    }
}

impl<T: SortValue> PartialOrd for OrdValue<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T: SortValue> PartialEq for OrdValue<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl<T: SortValue> Eq for OrdValue<T> {}

impl<T: SortValue> Hash for OrdValue<T> {
    fn hash<H: Hasher>(&self, hasher: &mut H) {
        self.0.feed(hasher);
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher, RandomState};
    use std::num::NonZeroU8;

    use fdb_query::local::LocalTable;
    use fdb_query::types::{ColumnDef, ScalarType, Value};

    use super::*;

    #[test]
    fn values_have_the_order_of_sql() {
        let sorted = [
            Some(-f64::NAN),
            Some(f64::NEG_INFINITY),
            Some(-1.5),
            Some(-0.0),
            Some(0.0),
            Some(f64::INFINITY),
            Some(f64::NAN),
            None,
        ]
        .map(OrdValue);
        let state = RandomState::new();
        for (i, a) in sorted.iter().enumerate() {
            for (j, b) in sorted.iter().enumerate() {
                assert_eq!(a.cmp(b), i.cmp(&j), "{a:?} {b:?}");
                assert_eq!(state.hash_one(a) == state.hash_one(b), i == j);
            }
        }
        let bytes = [&b""[..], b"\0", b"a", b"a\0", b"b"].map(|bytes| OrdValue(bytes.to_vec()));
        assert!(bytes.is_sorted_by(|a, b| a < b));
        assert!(OrdValue(Some(String::from("z"))) < OrdValue(None));
    }

    #[test]
    fn masks_are_sets_of_columns() {
        let mask: ColumnMask = [0, 3, 127].into_iter().collect();
        assert!(mask.columns().eq([0, 3, 127]));
        assert!(mask.contains(3) && !mask.contains(4) && !mask.contains(500));
        assert!(mask.intersects(ColumnMask::of(127)));
        assert!(!mask.intersects(ColumnMask::of(1) | ColumnMask::of(126)));
        assert_eq!(format!("{mask:?}"), "{0, 3, 127}");
        assert!(ColumnMask::EMPTY.is_empty() && !mask.is_empty());
    }

    /// Each pair of values of a type must be the same exactly when it is the same value.
    #[test]
    fn values_of_every_type_are_compared() {
        let lists = |lists: &[&[Option<i64>]]| -> Vec<Value> {
            let item = |item: &Option<i64>| item.map_or(Value::Null, Value::Int64);
            let list = |list: &&[Option<i64>]| Value::List {
                elem: ScalarType::Int64,
                depth: NonZeroU8::MIN,
                values: list.iter().map(item).collect(),
            };
            lists.iter().map(list).collect()
        };
        let types = [
            (DataType::Bool, vec![Value::Bool(false), Value::Bool(true)]),
            (DataType::Int32, vec![Value::Int32(0), Value::Int32(-1)]),
            (DataType::Int64, vec![Value::Int64(0), Value::Int64(1)]),
            (DataType::UInt64, vec![Value::UInt64(0), Value::UInt64(1)]),
            (
                DataType::Timestamp,
                vec![Value::Timestamp(0), Value::Timestamp(1)],
            ),
            (
                DataType::Float32,
                [0.0, -0.0, f32::NAN, 1.0].map(Value::Float32).into(),
            ),
            (
                DataType::Float64,
                [0.0, -0.0, f64::NAN, 1.0].map(Value::Float64).into(),
            ),
            (
                DataType::VarChar,
                ["", "a", "a text that does not fit into the view", "b"]
                    .map(|text| Value::VarChar(text.into()))
                    .into(),
            ),
            (
                DataType::VarBytes,
                [&b""[..], b"\0", b"bytes that do not fit into the view"]
                    .map(|bytes| Value::VarBytes(bytes.into()))
                    .into(),
            ),
            (
                DataType::list(ScalarType::Int64, 1).unwrap(),
                lists(&[&[], &[None], &[Some(0)], &[Some(1)], &[Some(1), None]]),
            ),
        ];
        for (data_type, mut values) in types {
            values.push(Value::Null);
            let table = LocalTable::new("t", vec![ColumnDef::new("v", data_type, true)]);
            let rows = |values: &[Value]| {
                let rows = values.iter().map(|value| vec![value.clone()]);
                table.batch(rows).unwrap()
            };
            let (one, two) = (rows(&values), rows(&values));
            for i in 0..values.len() {
                for j in 0..values.len() {
                    let same = same_value(one.column(0), i, two.column(0), j);
                    assert_eq!(same, i == j, "{:?} {:?}", values[i], values[j]);
                }
            }
        }
    }
}
