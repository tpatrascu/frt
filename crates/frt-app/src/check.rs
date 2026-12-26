//! Checks that the compiler makes for the code of a `local_view!` outside of `queries!`. The macro
//! cannot see other queries, so it compares what the developer wrote about them.

use fdb_query::types::DataType;

use crate::query::QueryInfo;
use crate::row::Column;

/// Whether the query has this column at this position.
pub const fn has_column(query: &QueryInfo, position: usize, column: &Column) -> bool {
    if position >= query.columns.len() {
        return false;
    }
    let found = &query.columns[position];
    same_text(found.name, column.name)
        && same_type(found.data_type, column.data_type)
        && found.nullable == column.nullable
}

/// Whether all columns of the `key:` of the query are among these.
pub const fn has_key_in(query: &QueryInfo, columns: &[&str]) -> bool {
    let mut no = 0;
    while no < query.key.len() {
        let name = query.columns[query.key[no]].name;
        let mut place = 0;
        while place < columns.len() && !same_text(columns[place], name) {
            place += 1;
        }
        if place == columns.len() {
            return false;
        }
        no += 1;
    }
    true
}

const fn same_text(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut no = 0;
    while no < a.len() {
        if a[no] != b[no] {
            return false;
        }
        no += 1;
    }
    true
}

/// Two arrays are never the same here, because a query cannot have any.
const fn same_type(a: DataType, b: DataType) -> bool {
    use DataType::*;
    matches!(
        (a, b),
        (Bool, Bool)
            | (Int32, Int32)
            | (Int64, Int64)
            | (UInt64, UInt64)
            | (Float32, Float32)
            | (Float64, Float64)
            | (Timestamp, Timestamp)
            | (VarChar, VarChar)
            | (VarBytes, VarBytes)
    )
}
