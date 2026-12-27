//! The SQL of a live query, with its values in the places of the parameters.
//!
//! fdb cannot follow a query with parameters. The values come from the app at any time, so they get
//! into the text only as parts of its syntax tree. What is printed is read again and compared.

use std::ops::ControlFlow;

use fdb_query::local::{LocalQuery, LocalTable};
use fdb_query::types::ColumnDef;
use frt_app_schema::split::split;
use frt_app_schema::{Param, ParamType, Translated};
use frt_sync::schema::ColumnType;
use frt_sync::value::Value;
use sqlparser::ast::{self, Expr, VisitMut, VisitorMut};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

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
            let bound = LocalQuery::new(tables, &types, &query.sql);
            let bound = bound.map_err(|err| err.to_string())?;
            if let Some(list) = (bound.columns().iter()).find(|column| column.data_type.is_list()) {
                return Err(format!("the column '{}' is an array", list.name));
            }
            // The types decide whether a text with values works, not the values.
            for null in [false, true] {
                let values: Vec<_> = (query.params.iter())
                    .map(|ty| if null { Value::Null } else { example(ty) })
                    .collect();
                let text = with_values(query, &values)?;
                // `LIMIT NULL` and the like are the problem of the call.
                if !null {
                    LocalQuery::new(tables, &[], &text).map_err(|err| err.to_string())?;
                }
            }
            Ok(())
        })?;
        Ok(Self {
            query: query.clone(),
        })
    }

    /// The query with these values, which must be [accepted](Query::accepts).
    pub(crate) fn text(&self, values: &[Value]) -> Refused<String> {
        with_deep_stack(|| with_values(&self.query, values))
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

fn example(ty: &ColumnType) -> Value {
    match ty {
        ColumnType::Bool => Value::Bool(true),
        ColumnType::Int32 => Value::Int32(1),
        ColumnType::Int64 => Value::Int64(1),
        ColumnType::UInt64 => Value::UInt64(1),
        ColumnType::Float32 => Value::Float32(1.0),
        ColumnType::Float64 => Value::Float64(1.0),
        ColumnType::Timestamp => Value::Timestamp(1),
        ColumnType::Text { .. } => Value::Text("'".into()),
        ColumnType::Bytes { .. } => Value::Bytes(vec![1]),
    }
}

fn parse(sql: &str) -> Refused<ast::Statement> {
    let mut statements = Parser::parse_sql(&PostgreSqlDialect {}, sql);
    match statements.as_deref_mut() {
        Ok([ast::Statement::Query(_)]) => {}
        Ok(_) => return Err("a live query must be one SELECT".into()),
        Err(err) => return Err(err.to_string()),
    }
    let last = statements.ok().and_then(|mut all| all.pop());
    last.ok_or_else(|| "a live query must be one SELECT".into())
}

fn with_values(query: &Query, values: &[Value]) -> Refused<String> {
    let mut statement = parse(&query.sql)?;
    let mut places = Places {
        types: &query.params,
        values,
    };
    if let ControlFlow::Break(reason) = VisitMut::visit(&mut statement, &mut places) {
        return Err(reason);
    }
    let text = statement.to_string();
    // A mistake in printing could let a value end the text around it.
    if parse(&text)? != statement {
        return Err("it has two quotes or a backslash in front of a quote".into());
    }
    Ok(text)
}

struct Places<'a> {
    types: &'a [ColumnType],
    values: &'a [Value],
}

impl VisitorMut for Places<'_> {
    type Break = String;

    /// Afterwards, so that it does not look into the values.
    fn post_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<String> {
        let Expr::Value(value) = expr else {
            return ControlFlow::Continue(());
        };
        let ast::Value::Placeholder(name) = &value.value else {
            return ControlFlow::Continue(());
        };
        let no = name.strip_prefix('$').and_then(|no| no.parse().ok());
        let position = no.and_then(|no: usize| no.checked_sub(1));
        let found = position.and_then(|no| Some((self.types.get(no)?, self.values.get(no)?)));
        let Some((ty, value)) = found else {
            return ControlFlow::Break(format!("the parameter {name} has no value"));
        };
        *expr = literal(ty, value);
        ControlFlow::Continue(())
    }
}

/// An expression that is exactly this value, with the type of the parameter.
fn literal(ty: &ColumnType, value: &Value) -> Expr {
    let text = |text: String| Expr::value(ast::Value::SingleQuotedString(text));
    let hex = |bytes: &[u8]| {
        let hex = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        Expr::value(ast::Value::HexStringLiteral(hex))
    };
    let inner = match value {
        Value::Null => Expr::value(ast::Value::Null),
        Value::Bool(value) => return Expr::value(ast::Value::Boolean(*value)),
        Value::Int32(value) => text(value.to_string()),
        Value::Int64(value) => text(value.to_string()),
        Value::UInt64(value) => text(value.to_string()),
        // Rust prints the shortest text that means the same number, but no sign for a NaN.
        Value::Float32(value) if value.is_nan() => text(nan(value.is_sign_negative())),
        Value::Float64(value) if value.is_nan() => text(nan(value.is_sign_negative())),
        Value::Float32(value) => text(value.to_string()),
        Value::Float64(value) => text(value.to_string()),
        // The number of microseconds, because not every time has a text.
        Value::Timestamp(value) => cast(text(value.to_string()), ast::DataType::BigInt(None)),
        // The parser takes some quotes for escaped ones when it prints them, such as in `\'`.
        Value::Text(value) if value.contains('\'') => hex(value.as_bytes()),
        Value::Text(value) => text(value.clone()),
        Value::Bytes(value) => hex(value),
    };
    cast(inner, sql_type(ty))
}

fn nan(negative: bool) -> String {
    if negative { "-NaN" } else { "NaN" }.into()
}

fn cast(expr: Expr, data_type: ast::DataType) -> Expr {
    Expr::Cast {
        kind: ast::CastKind::Cast,
        expr: Box::new(expr),
        data_type,
        format: None,
    }
}

fn sql_type(ty: &ColumnType) -> ast::DataType {
    match ty {
        ColumnType::Bool => ast::DataType::Boolean,
        ColumnType::Int32 => ast::DataType::Int(None),
        ColumnType::Int64 => ast::DataType::BigInt(None),
        ColumnType::UInt64 => ast::DataType::BigIntUnsigned(None),
        ColumnType::Float32 => ast::DataType::Real,
        ColumnType::Float64 => ast::DataType::DoublePrecision,
        ColumnType::Timestamp => ast::DataType::Timestamp(None, ast::TimezoneInfo::None),
        ColumnType::Text { .. } => ast::DataType::Varchar(None),
        ColumnType::Bytes { .. } => ast::DataType::Varbinary(None),
    }
}

#[cfg(test)]
#[path = "shape_tests.rs"]
mod tests;
