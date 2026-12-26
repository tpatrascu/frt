//! The tables of the examples in the specifications.

use fdb_query::types::DataType;

use crate::params::{Param, ParamType};
use crate::schema::AppSchema;

pub(crate) const TEXT: DataType = DataType::VarChar;
pub(crate) const INT: DataType = DataType::Int64;
pub(crate) const ID: DataType = DataType::UInt64;

pub(crate) fn schema() -> AppSchema {
    AppSchema::parse(include_str!("../tests/schema.sql")).unwrap()
}

pub(crate) fn value(name: &str, ty: DataType) -> Param {
    Param::new(name, ParamType::Value(ty))
}

/// `$name.space` and `$name.id`
pub(crate) fn key(name: &str) -> Param {
    Param::new(name, schema().table("lists").unwrap().key_type())
}
