//! Installation checks for queries that the store can follow.

use fdb_query::local::{LocalQuery, LocalTable};
use fdb_query::types::ColumnDef;
use frt_app_schema::split::split;
use frt_app_schema::{Param, ParamType, Translated};

use crate::app::Query;
use crate::app_schema::data_type;
use crate::deep::with_deep_stack;
use crate::grant::Rights;
use crate::schema::StoreSchema;

/// The longest text of a live query, without its values.
const MAX_BYTES: usize = 16 << 10;

type Refused<T> = Result<T, String>;

/// A live query of a package that the store can follow.
#[derive(Debug, Clone)]
pub(crate) struct Shape {
    pub(crate) query: Query,
}

impl Shape {
    /// `tables` are the ones that the app reads, with the columns that it reads. Fails with a
    /// reason for the developer of the app, which names nothing that is hidden.
    pub(crate) fn new(query: &Query, tables: &[LocalTable]) -> Refused<Self> {
        if query.sql.len() > MAX_BYTES {
            return Err(format!("it is longer than {MAX_BYTES} bytes"));
        }
        query.check()?;
        with_deep_stack(|| {
            let declared = (1..).zip(&query.params);
            let declared: Vec<_> = declared
                .map(|(no, ty)| Param::new(format!("{no}"), ParamType::Value(data_type(ty))))
                .collect();
            let named = Translated::new(&query.sql, &declared).map_err(|err| err.to_string())?;
            split(&named, tables).map_err(|err| err.to_string())?;
            let types: Vec<_> = query.params.iter().map(data_type).collect();
            let bound = LocalQuery::new(tables, &types, &query.sql, None);
            let bound = bound.map_err(|err| err.to_string())?;
            if let Some(list) = (bound.columns().iter()).find(|column| column.data_type.is_list()) {
                return Err(format!("the column '{}' is an array", list.name));
            }
            let sql = if types.is_empty() {
                query.sql.clone()
            } else {
                let sql = frt_app_schema::params::typed_sql(&query.sql, &types)
                    .map_err(|err| err.to_string())?;
                let typed =
                    LocalQuery::new(tables, &types, &sql, None).map_err(|err| err.to_string())?;
                let same_types = bound.columns().len() == typed.columns().len()
                    && (bound.columns().iter().zip(typed.columns()))
                        .all(|(before, after)| before.data_type == after.data_type);
                if !same_types {
                    return Err("parameter type annotations changed the result columns".into());
                }
                sql
            };
            Ok(Self {
                query: Query {
                    sql,
                    params: query.params.clone(),
                },
            })
        })
    }
}

/// The tables as an app sees them.
pub(crate) fn readable(schema: &StoreSchema, rights: &Rights) -> Vec<LocalTable> {
    let tables = schema.tables().tables().filter_map(|(no, table)| {
        let read = &rights.table(no)?.read;
        let columns = read.iter().filter_map(|no| table.column(*no));
        let columns = columns.map(|column| ColumnDef {
            name: column.name.clone(),
            data_type: data_type(&column.ty),
            nullable: column.nullable,
            default: None,
        });
        Some(LocalTable::new(table.name.clone(), columns.collect()))
    });
    tables.collect()
}

#[cfg(test)]
#[path = "shape_tests.rs"]
mod tests;
