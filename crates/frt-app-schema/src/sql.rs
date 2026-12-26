//! What all checks need to work with syntax trees.

use std::panic::resume_unwind;

use sqlparser::ast::{self, Expr, Ident, ObjectName};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

use crate::error::{Error, Result};

/// The dialect of fdb.
pub(crate) const DIALECT: PostgreSqlDialect = PostgreSqlDialect {};

/// Enough for the longest statements, also without optimizations. Only what is used takes memory.
const STACK_BYTES: usize = 256 << 20;

/// Work with a syntax tree. `1+1+1` has a level for each operator, and printing, comparing and even
/// dropping it calls itself for each level. Otherwise a long text would end the compiler without
/// any message.
pub(crate) fn with_deep_stack<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        // The package checker runs in Profile::App, which forbids prctl(PR_SET_NAME).
        let thread = std::thread::Builder::new().stack_size(STACK_BYTES);
        let thread = thread.spawn_scoped(scope, work);
        let thread =
            thread.map_err(|err| Error::new(format!("no thread for the parser: {err}")))?;
        thread.join().unwrap_or_else(|panic| resume_unwind(panic))
    })
}

pub(crate) fn parse(sql: &str) -> Result<Vec<ast::Statement>> {
    Ok(Parser::parse_sql(&DIALECT, sql)?)
}

pub(crate) fn parse_one(sql: &str) -> Result<ast::Statement> {
    let mut statements = parse(sql)?;
    match (statements.pop(), statements.is_empty()) {
        (Some(statement), true) => Ok(statement),
        _ => Err(Error::new("it must be exactly one statement")),
    }
}

/// `text` has been put together from all parts that were understood. If it means the same as the
/// statement, nothing was overlooked. It also means that each part can be printed safely.
pub(crate) fn check_complete(text: &str, statement: &ast::Statement) -> Result<()> {
    if parse_one(text).is_ok_and(|parsed| parsed == *statement) {
        Ok(())
    } else {
        Err(Error::new(format!(
            "only this part of it is supported: {text}"
        )))
    }
}

/// The name of a column or table, as fdb reads it.
pub(crate) fn name_of(ident: &Ident) -> String {
    match ident.quote_style {
        Some(_) => ident.value.clone(),
        None => ident.value.to_ascii_lowercase(),
    }
}

/// The identifier of a name without a schema in front of it.
pub(crate) fn single_ident(name: &ObjectName) -> Result<&Ident> {
    match &name.0[..] {
        [part] => part.as_ident(),
        _ => None,
    }
    .ok_or_else(|| Error::new(format!("'{name}' is not a simple name")))
}

pub(crate) fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(crate) fn without_parentheses(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}
