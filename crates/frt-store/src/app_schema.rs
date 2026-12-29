//! The tables and the package of an app, as its `schema.sql` describes them.
//!
//! The checks are for the installer. No database, file or session is opened here.

use fdb_query::error::Error as FdbError;
use fdb_query::local::{LocalQuery, LocalTable};
use fdb_query::types::DataType;
use frt_app_schema::{AppSchema, Error, Result};
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo, UniqueIndex};
use frt_sync::tx_fdb::{Defaults, row_from_fdb};

use fdb_query::sql::binder::check_token_budget;
use sqlparser::ast::Expr;
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::app::Package;
use crate::deep::with_deep_stack;
use crate::errors;
use crate::grant::Grant;
use crate::schema::StoreSchema;
use crate::store::Settings;

const DIALECT: PostgreSqlDialect = PostgreSqlDialect {};

fn error(text: impl Into<String>) -> Error {
    Error {
        text: text.into(),
        at: None,
    }
}

pub fn column_type(ty: DataType, max_bytes: Option<u32>) -> Result<ColumnType> {
    // Unbounded columns are never indexable. The change row limit still applies.
    let max_bytes = max_bytes.unwrap_or(u32::MAX);
    Ok(match ty {
        DataType::Bool => ColumnType::Bool,
        DataType::Int32 => ColumnType::Int32,
        DataType::Int64 => ColumnType::Int64,
        DataType::UInt64 => ColumnType::UInt64,
        DataType::Float32 => ColumnType::Float32,
        DataType::Float64 => ColumnType::Float64,
        DataType::Timestamp => ColumnType::Timestamp,
        DataType::VarChar => ColumnType::Text { max_bytes },
        DataType::VarBytes => ColumnType::Bytes { max_bytes },
        DataType::List { .. } => return Err(error("an array cannot be shared")),
    })
}

pub(crate) fn data_type(ty: &ColumnType) -> DataType {
    match ty {
        ColumnType::Bool => DataType::Bool,
        ColumnType::Int32 => DataType::Int32,
        ColumnType::Int64 => DataType::Int64,
        ColumnType::UInt64 => DataType::UInt64,
        ColumnType::Float32 => DataType::Float32,
        ColumnType::Float64 => DataType::Float64,
        ColumnType::Timestamp => DataType::Timestamp,
        ColumnType::Text { .. } => DataType::VarChar,
        ColumnType::Bytes { .. } => DataType::VarBytes,
    }
}

fn column_no(index: usize) -> Result<ColumnNo> {
    u16::try_from(index)
        .map(ColumnNo)
        .map_err(|_| error("too many columns"))
}

fn numbers(columns: &[usize]) -> Result<Vec<ColumnNo>> {
    columns.iter().copied().map(column_no).collect()
}

pub fn store_schema(schema: &AppSchema) -> Result<StoreSchema> {
    let mut defaults = Defaults::new();
    let (mut tables, mut unique) = (Vec::new(), Vec::new());
    for table in schema.tables().iter().filter(|t| t.sync.is_shared()) {
        let no = TableNo(u16::try_from(tables.len()).map_err(|_| error("too many tables"))?);
        let mut columns = Vec::new();
        for (position, column) in table.columns.iter().enumerate() {
            columns.push(Column {
                name: column.name.clone(),
                ty: column_type(column.data_type, column.max_bytes)?,
                nullable: column.nullable,
                indexable: !column.data_type.is_varlen() || column.max_bytes.is_some(),
            });
            if let Some(default) = &column.default {
                let value = row_from_fdb(vec![default.clone()])
                    .map_err(|e| error(e.to_string()))?
                    .pop()
                    .ok_or_else(|| error("missing default"))?;
                defaults.insert((no, column_no(position)?), value);
            }
        }
        tables.push(Table {
            name: table.name.clone(),
            columns,
            key: numbers(&table.key)?,
        });
        for (position, columns) in table.unique.iter().enumerate() {
            unique.push(UniqueIndex {
                name: format!("{}_{position}", table.name),
                table: no,
                columns: numbers(columns)?,
            });
        }
    }
    let schema = Schema::new(tables, unique).map_err(|e| error(e.to_string()))?;
    StoreSchema::new(schema, defaults).map_err(|e| error(e.to_string()))
}

/// Parse a text that must be one expression and nothing else.
///
/// The caller needs [`with_deep_stack`], also to drop the result.
fn one_expression(text: &str) -> Result<Expr> {
    let tokens = Tokenizer::new(&DIALECT, text).tokenize()?;
    check_token_budget(tokens.iter())?;
    let mut parser = Parser::new(&DIALECT).with_tokens(tokens);
    let expr = parser.parse_expr()?;
    parser.expect_token(&Token::EOF)?;
    Ok(expr)
}

/// Whether a text stays one expression within parentheses that stand on lines of their own. What
/// the expression means is for fdb to check.
pub(crate) fn check_one_expression(text: &str) -> std::result::Result<(), String> {
    with_deep_stack(|| one_expression(text).map(drop).map_err(|err| err.text))
}

/// A GRANT filter must be safe even on rows hidden from the app. In particular,
/// division by a hidden column could reveal the presence of a zero through an error.
/// Use fdb's scalar binder and its pre-optimization infallibility test.
fn check_condition(table: &LocalTable, condition: &str) -> Result<()> {
    use fdb_query::sql::binder::{
        BoundRelation, BoundSource, Scope, ScopeColumn, bind_scalar_expr,
    };
    use fdb_query::sql::ir::{ColInfo, MirExpr};
    use fdb_query::sql::opt::rewrite::is_infallible_pred;

    let expr = one_expression(condition)?;
    let columns = table.columns();
    let relation = BoundRelation {
        source: BoundSource::Table(Default::default()),
        name: table.name().into(),
        alias: table.name().into(),
        offset: 0,
        width: columns.len(),
        user_col_count: columns.len(),
        columns: columns
            .iter()
            .map(|c| ScopeColumn {
                name: c.name.clone(),
                data_type: c.data_type,
                nullable: c.nullable,
                is_system: false,
                hidden: false,
            })
            .collect(),
        schema_version: None,
        indexes: vec![],
        boundary: false,
    };
    let bound = bind_scalar_expr(&expr, &Scope::from_single(&relation))?;
    let info: Vec<_> = columns
        .iter()
        .map(|c| ColInfo {
            name: c.name.clone(),
            data_type: c.data_type,
            nullable: c.nullable,
        })
        .collect();
    if bound.has_params()
        || bound.inferred_type() != Some(DataType::Bool)
        || !is_infallible_pred(&MirExpr::from_bound_expr(&bound)?, &info)
    {
        return Err(error(
            "expected a Boolean condition without parameters that cannot fail",
        ));
    }
    Ok(())
}

/// Bind row filters on the full table and the package's SELECTs (including the store's
/// rewrites of INSERT, UPDATE and DELETE) on just the columns visible to this app.
pub fn check_package(
    schema: &AppSchema,
    grant: &Grant,
    package: Package<'_>,
) -> errors::Result<()> {
    let store = store_schema(schema).map_err(|err| errors::Error::Schema(err.to_string()))?;
    let checked = with_deep_stack(|| Ok(check_parsed(schema, &store, grant, package)));
    checked.map_err(errors::Error::Schema)?
}

fn check_parsed(
    schema: &AppSchema,
    store: &StoreSchema,
    grant: &Grant,
    package: Package<'_>,
) -> errors::Result<()> {
    let error = errors::Error::Grant;
    {
        let mut readable = Vec::new();
        for rights in &grant.tables {
            let table = schema
                .table(&rights.table)
                .ok_or_else(|| error(format!("unknown table '{}'", rights.table)))?;
            let full = table.local_table();
            if let Some(condition) = rights
                .row_condition(grant.spaces.as_deref())
                .map_err(error)?
            {
                check_condition(&full, &condition)
                    .map_err(|e| error(format!("condition for '{}': {}", table.name, e.text)))?;
            }
            let columns = full
                .columns()
                .iter()
                .filter(|col| rights.read.contains(&col.name))
                .cloned()
                .collect();
            readable.push(LocalTable::new(table.name.clone(), columns));
        }
        store.check_package(
            grant,
            package,
            Settings::default().memory_limit_bytes,
            |sql, params| {
                let types: Vec<_> = params.iter().map(data_type).collect();
                match LocalQuery::new(&readable, &types, sql, None) {
                    // One-off queries do not have to work as incremental views.
                    Ok(_) | Err(FdbError::ViewNotIncremental(_)) => Ok(()),
                    Err(err) => Err(err.to_string()),
                }
            },
        )
    }
}
