//! The shared tables, together with what only the store of the author needs to know about them.

use frt_sync::apply::check_value;
use frt_sync::schema::{ColumnNo, Schema, TableNo};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

use crate::app::Package;
use crate::errors::{Error, Result};
use crate::grant::{AppId, Grant};
use crate::own::{validate_grant, validate_indexes};
use crate::shape::{Shape, readable};
use crate::statement::Statement;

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

    /// Run the same grant, parameter, DML and index checks as installation without opening
    /// a database. The caller binds the resulting SELECTs against the readable columns.
    pub fn check_package(
        &self,
        grant: &Grant,
        package: Package<'_>,
        memory_limit: usize,
        mut bind: impl FnMut(&str, &[frt_sync::schema::ColumnType]) -> std::result::Result<(), String>,
    ) -> Result<()> {
        validate_grant(self, AppId(1), grant, memory_limit)?;
        let rights = grant.rights(self).map_err(Error::Grant)?;
        for (number, query) in package.queries.iter().enumerate() {
            query
                .check()
                .and_then(|()| bind(&query.sql, &query.params))
                .map_err(|reason| Error::Query { number, reason })?;
        }
        let tables = readable(self, &rights);
        for (number, query) in package.live.iter().enumerate() {
            Shape::new(query, &tables).map_err(|reason| Error::Live { number, reason })?;
        }
        for (number, from) in package.statements.iter().enumerate() {
            let error = |reason| Error::Statement { number, reason };
            let statement = Statement::new(from, self, &rights).map_err(error)?;
            bind(&statement.query, &from.params).map_err(error)?;
            if let Some(count) = statement.counts_columns {
                bind(&count, &from.params).map_err(error)?;
            }
        }
        validate_indexes(self, grant, package.indexes)?;
        Ok(())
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
