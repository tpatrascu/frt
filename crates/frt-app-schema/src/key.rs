//! Whether the `key:` of a query finds at most one row, as far as `schema.sql` shows it.
//!
//! The columns of the key determine others: those that `WHERE` compares with one parameter or
//! constant, all columns of a table whose primary key is determined, and so on. A key is right if it
//! determines enough.

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use sqlparser::ast::{
    self, BinaryOperator, Distinct, Expr, GroupByExpr, Select, SetExpr, Visit, Visitor,
};

use crate::error::{Error, Result};
use crate::params::Translated;
use crate::query::{Rows, Source, read, rows_of};
use crate::scope::{Column, Scope, outputs};
use crate::split::connected_by_and;
use crate::sql::without_parentheses;

/// What is known about a key that was not refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Uniqueness {
    Proven,
    /// Right if these columns of the source contain its key, which is not known here.
    IfKeyIn {
        source: String,
        columns: Vec<String>,
    },
    /// Only two rows with the same key will show that it is wrong.
    Unknown,
}

/// Refuse a key that is not unique. `columns` are the names of all columns of the result, and `key`
/// has positions in them. The query must have been [bound](crate::query::bind) before.
pub fn check(
    query: &Translated,
    sources: &[Source],
    columns: &[String],
    key: &[usize],
) -> Result<Uniqueness> {
    read(query, |parsed| {
        if rows_of(parsed) == Rows::One {
            return Ok(Uniqueness::Proven);
        }
        let (None, SetExpr::Select(select)) = (&parsed.with, &*parsed.body) else {
            return Ok(Uniqueness::Unknown);
        };
        let Some(scope) = Scope::new(select, sources) else {
            return Ok(Uniqueness::Unknown);
        };
        let Some(outputs) = outputs(select, &scope, columns.len()) else {
            return Ok(Uniqueness::Unknown);
        };
        let equal = equalities(select, &scope);
        let known = Known::new(&scope, key.iter().map(|&no| &outputs[no]), &equal);
        let checker = Checker {
            scope: &scope,
            known,
            outputs: &outputs,
            columns,
            key,
        };
        checker.check(select)
    })
}

struct Checker<'a> {
    scope: &'a Scope<'a>,
    known: Known<'a>,
    outputs: &'a [Expr],
    columns: &'a [String],
    key: &'a [usize],
}

impl Checker<'_> {
    fn check(&self, select: &Select) -> Result<Uniqueness> {
        let missing = |exprs: &[Expr]| -> Vec<Expr> {
            let missing = exprs.iter().filter(|expr| !self.known.determines(expr));
            missing.cloned().collect()
        };
        if let GroupByExpr::Expressions(groups, _) = &select.group_by
            && !groups.is_empty()
        {
            let missing = missing(groups);
            return match missing.is_empty() {
                true => Ok(Uniqueness::Proven),
                false => self.refuse("GROUP BY makes a row for each of its values", &missing),
            };
        }
        let different = match &select.distinct {
            Some(Distinct::On(exprs)) => Some(exprs.as_slice()),
            Some(Distinct::Distinct) => Some(self.outputs),
            _ => None,
        };
        let missing_different = different.map(missing);
        if missing_different.as_ref().is_some_and(Vec::is_empty) {
            return Ok(Uniqueness::Proven);
        }
        let [relation] = &self.scope.relations[..] else {
            return Ok(Uniqueness::Unknown);
        };
        let is_known = |column: usize| self.known.columns.contains(&(0, column));
        let source = relation.source.table.name();
        let names = relation.source.table.columns();
        let Some(keys) = &relation.source.keys else {
            let columns = names.iter().enumerate().filter(|(no, _)| is_known(*no));
            return Ok(Uniqueness::IfKeyIn {
                source: source.into(),
                columns: columns.map(|(_, column)| column.name.clone()).collect(),
            });
        };
        let missing_of = |key: &Vec<usize>| -> Vec<usize> {
            let missing = key.iter().filter(|column| !is_known(**column));
            missing.copied().collect()
        };
        // The first of those that miss the least, so usually the primary key.
        let Some((key, missing)) = keys
            .iter()
            .map(|key| (key, missing_of(key)))
            .min_by_key(|(_, missing)| missing.len())
        else {
            return Ok(Uniqueness::Unknown);
        };
        if missing.is_empty() {
            return Ok(Uniqueness::Proven);
        }
        if let Some(missing) = missing_different {
            return self.refuse("DISTINCT leaves a row for each of its values", &missing);
        }
        let what = match *key == keys[0] {
            true => "the primary key",
            false => "a UNIQUE",
        };
        let key: Vec<_> = key.iter().map(|&no| names[no].name.as_str()).collect();
        let reason = format!("{what} of '{source}' is ({})", key.join(", "));
        let missing = missing.iter().map(|&no| {
            let name = &relation.columns[no];
            Expr::Identifier(ast::Ident::with_quote('"', name))
        });
        self.refuse(&reason, &missing.collect::<Vec<_>>())
    }

    /// Say which columns are missing, and what to do about each.
    fn refuse<T>(&self, reason: &str, missing: &[Expr]) -> Result<T> {
        let key: Vec<_> = self
            .key
            .iter()
            .map(|&no| self.columns[no].as_str())
            .collect();
        let is_same = |expr: &Expr, output: &Expr| match self.scope.column(expr) {
            Some(column) => self.scope.column(output) == Some(column),
            None => without_parentheses(expr) == without_parentheses(output),
        };
        let mut names = Vec::new();
        let mut to_do = Vec::new();
        for expr in missing {
            let output = self.outputs.iter().position(|output| is_same(expr, output));
            let column = self.scope.column(expr);
            let name = match column {
                Some((relation, column)) => self.scope.relations[relation].columns[column].clone(),
                None => expr.to_string(),
            };
            let mut text = match output {
                Some(no) => format!("add `{}` to `key:`", self.columns[no]),
                None => format!("add `{name}` to SELECT and to `key:`"),
            };
            if column.is_some() {
                text += &format!(
                    ", or compare it in WHERE with one parameter, such as `{name} = ${name}`"
                );
            }
            names.push(format!("`{name}`"));
            to_do.push(text);
        }
        Err(Error::new(format!(
            "several rows can have the same `key: ({})`, because {reason}. Missing: {}. To fix it, {}",
            key.join(", "),
            names.join(", "),
            to_do.join("; ")
        )))
    }
}

/// Two columns with the same value in every row, or a column that always has the same value.
type Equality = (Column, Option<Column>);

/// What a row must have, from `WHERE` and the joins.
fn equalities(select: &Select, scope: &Scope<'_>) -> Vec<Equality> {
    let on = scope.on.iter().copied().filter(|_| !scope.has_outer);
    let conditions = select.selection.iter().chain(on);
    let equal = conditions
        .flat_map(connected_by_and)
        .filter_map(|expr| match expr {
            Expr::BinaryOp {
                left,
                op: BinaryOperator::Eq,
                right,
            } => Some((&**left, &**right)),
            _ => None,
        });
    let mut found = Vec::new();
    for (left, right) in equal {
        for (one, other) in [(left, right), (right, left)] {
            let Some(column) = scope.column(one) else {
                continue;
            };
            let other_column = scope.column(other);
            if other_column.is_some() || is_constant(other) {
                found.push((column, other_column));
            }
        }
    }
    found
}

/// A parameter or a literal. fdb compares numbers of different types exactly, without rounding, and
/// `0.0` is not equal to `-0.0`. So at most one value of a column is equal to it.
fn is_constant(expr: &Expr) -> bool {
    match without_parentheses(expr) {
        Expr::Value(_) => true,
        Expr::UnaryOp {
            op: ast::UnaryOperator::Minus,
            expr,
        } => matches!(without_parentheses(expr), Expr::Value(_)),
        _ => false,
    }
}

/// What has only one value for each value of the key.
struct Known<'a> {
    scope: &'a Scope<'a>,
    columns: BTreeSet<Column>,
    /// Columns of the result that are in the key.
    exprs: Vec<&'a Expr>,
}

impl<'a> Known<'a> {
    fn new(scope: &'a Scope<'a>, key: impl Iterator<Item = &'a Expr>, equal: &[Equality]) -> Self {
        let exprs: Vec<_> = key.map(without_parentheses).collect();
        let columns = exprs.iter().filter_map(|expr| scope.column(expr));
        let mut columns: BTreeSet<_> = columns.collect();
        loop {
            let before = columns.len();
            for (column, other) in equal {
                if other.is_none_or(|other| columns.contains(&other)) {
                    columns.insert(*column);
                }
            }
            for (no, relation) in scope.relations.iter().enumerate() {
                let definitions = relation.source.table.columns();
                let finds_one_row = |key: &Vec<usize>| {
                    // `NULL` can also mean that a join has found no row.
                    let is_certain = !scope.has_outer
                        || !key.is_empty()
                            && key.iter().all(|&column| !definitions[column].nullable);
                    is_certain && key.iter().all(|&column| columns.contains(&(no, column)))
                };
                let mut keys = relation.source.keys.iter().flatten();
                if keys.any(finds_one_row) {
                    columns.extend((0..definitions.len()).map(|column| (no, column)));
                }
            }
            if columns.len() == before {
                break;
            }
        }
        Self {
            scope,
            columns,
            exprs,
        }
    }

    /// Whether an expression has only one value for each key. A subquery has, if all columns from
    /// around it are known. Its own columns are not, so most are refused.
    fn determines(&self, expr: &Expr) -> bool {
        struct Unknown<'a>(&'a Known<'a>);
        impl Visitor for Unknown<'_> {
            type Break = ();

            fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
                let is_name = matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_));
                let column = self.0.scope.column(expr);
                match is_name && !column.is_some_and(|column| self.0.columns.contains(&column)) {
                    true => ControlFlow::Break(()),
                    false => ControlFlow::Continue(()),
                }
            }
        }
        self.exprs.contains(&without_parentheses(expr))
            || expr.visit(&mut Unknown(self)).is_continue()
    }
}

#[cfg(test)]
#[path = "key_tests.rs"]
mod tests;
