//! The shared tables, together with what only the store of the author needs to know about them.

use frt_sync::apply::check_value;
use frt_sync::schema::{ColumnNo, Schema, TableNo};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

use crate::errors::{Error, Result};

/// Names of the store and of fdb itself.
const RESERVED: [&str; 2] = ["frt_", "fdb_"];

#[derive(Debug, Clone)]
pub struct StoreSchema {
    schema: Schema,
    defaults: Defaults,
}

impl StoreSchema {
    pub fn new(schema: Schema, defaults: Defaults) -> Result<Self> {
        for (_, table) in schema.tables() {
            let name = table.name.to_lowercase();
            if RESERVED.iter().any(|prefix| name.starts_with(prefix)) {
                return Err(Error::Schema(format!("the name '{name}' is reserved")));
            }
        }
        for (&(table_no, no), value) in &defaults {
            let table = schema.table(table_no);
            let known = table.and_then(|table| Some((table, table.column(no)?)));
            let Some((table, column)) = known else {
                return Err(Error::Schema("a default for an unknown column".into()));
            };
            if let Err(problem) = check_value(table, no, value) {
                return Err(Error::Schema(format!(
                    "the default of '{}.{}' does not fit: {problem:?}",
                    table.name, column.name
                )));
            }
        }
        Ok(Self { schema, defaults })
    }

    pub fn tables(&self) -> &Schema {
        &self.schema
    }

    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }

    /// `None` if an app that does not give this column cannot insert a row.
    pub fn default_of(&self, table: TableNo, no: ColumnNo) -> Option<Value> {
        if let Some(value) = self.defaults.get(&(table, no)) {
            return Some(value.clone());
        }
        let nullable = self.schema.table(table)?.column(no)?.nullable;
        nullable.then_some(Value::Null)
    }
}
