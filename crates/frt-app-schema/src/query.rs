//! What the macros need to know about a query, beyond what fdb says about it.

use std::ops::ControlFlow;

use fdb_query::error::Error as FdbError;
use fdb_query::local::{LocalQuery, LocalTable};
use fdb_query::types::DataType;
use sqlparser::ast::{
    self, BinaryOperator, Expr, GroupByExpr, Ident, JoinConstraint, JoinOperator, LimitClause,
    ObjectName, SelectItem, SetExpr, Spanned, Statement, Visit, Visitor,
};
use sqlparser::tokenizer::Token;

use crate::error::{Error, Result};
use crate::params::{Positional, Translated, tokens};
use crate::schema::TableDef;
use crate::scope::{Scope, outputs};
use crate::split::{TOTALS, list};
use crate::sql::{check_complete, name_of, parse_one, quoted, with_deep_stack};

/// What a query can read: a table of `schema.sql`, or in the app also the result of another query.
#[derive(Debug, Clone)]
pub struct Source {
    pub table: LocalTable,
    /// Positions of columns whose values, taken together, belong to at most one row. The primary key
    /// comes first. `None` if nothing is known about that.
    pub keys: Option<Vec<Vec<usize>>>,
    /// Whether a live query over it must name a `window:`.
    pub large: bool,
}

impl From<&TableDef> for Source {
    fn from(table: &TableDef) -> Self {
        // Several rows can have `NULL` in a `UNIQUE`.
        let is_certain = |columns: &&Vec<usize>| {
            let mut columns = columns.iter();
            columns.all(|&no| !table.columns[no].nullable)
        };
        let unique = table.unique.iter().filter(is_certain);
        Self {
            table: table.local_table(),
            keys: Some(std::iter::once(&table.key).chain(unique).cloned().collect()),
            large: table.large,
        }
    }
}

/// How many rows a query can have, as far as its text says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    /// At most one: a total without `GROUP BY`, or `LIMIT 1`.
    One,
    /// Only as many as `LIMIT` allows.
    Limited,
    Any,
}

/// Check all names and types of a query. It fails for whatever a view cannot contain.
pub fn bind(query: &Translated, sources: &[Source]) -> Result<LocalQuery> {
    // First alone, because only this parser says where an error is.
    read(query, |_| Ok(()))?;
    let tables: Vec<_> = sources.iter().map(|source| source.table.clone()).collect();
    query
        .bind(&tables)
        .map_err(|err| query.original(explain(query, sources, err)))
}

/// The names of all sources that a query names, also those that cannot change its result.
pub fn reads(query: &Translated, sources: &[Source]) -> Result<Vec<String>> {
    struct Names(Vec<String>);
    impl Visitor for Names {
        type Break = ();

        fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
            let ident = name.0.last().and_then(|part| part.as_ident());
            self.0.extend(ident.map(name_of));
            ControlFlow::Continue(())
        }
    }
    let mut names = Names(Vec::new());
    read(query, |parsed| {
        let _ = parsed.visit(&mut names);
        Ok(())
    })?;
    let known = sources.iter().map(|source| source.table.name());
    let read = known.filter(|name| names.0.iter().any(|read| read == name));
    Ok(read.map(Into::into).collect())
}

/// Refuse `SELECT *`, also in a subquery, and `NATURAL JOIN`. With each new column of the table, the
/// app would need the right to read more, although nothing in it has changed.
pub fn check_named(sql: &Translated) -> Result<()> {
    struct Look(Option<Error>);
    impl Look {
        fn body(&mut self, body: &SetExpr) {
            match body {
                SetExpr::Select(select) => {
                    let joins = select.from.iter().flat_map(|from| &from.joins);
                    for join in joins {
                        if let Some(JoinConstraint::Natural) = constraint(&join.join_operator) {
                            let text = "NATURAL JOIN depends on all columns. Name them with USING";
                            self.0 = Some(Error::at(join.span(), text));
                        }
                    }
                    let mut items = select.projection.iter();
                    let all = items.find(|item| {
                        matches!(
                            item,
                            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)
                        )
                    });
                    if let Some(item) = all {
                        let text = "`*` is not possible here, because the app would ask for the \
                                    right to read every column. Name those that it needs";
                        self.0 = Some(Error::at(item.span(), text));
                    }
                }
                SetExpr::SetOperation { left, right, .. } => {
                    self.body(left);
                    self.body(right);
                }
                _ => {}
            }
        }
    }
    impl Visitor for Look {
        type Break = ();

        fn pre_visit_query(&mut self, query: &ast::Query) -> ControlFlow<()> {
            self.body(&query.body);
            ControlFlow::Continue(())
        }
    }
    with_deep_stack(|| {
        let mut look = Look(None);
        let _ = parse_one(&sql.sql)?.visit(&mut look);
        look.0.map_or(Ok(()), Err)
    })
    .map_err(|err| sql.original(err))
}

/// Why the store would have much work with this live query after each change. The text names the shape
/// that does it. Only for the developer, because an expensive query can still be the right one.
pub fn costs(sql: &str) -> Vec<&'static str> {
    #[derive(Default)]
    struct Look {
        window: bool,
        product: bool,
    }
    impl Visitor for Look {
        type Break = ();

        fn pre_visit_query(&mut self, query: &ast::Query) -> ControlFlow<()> {
            let mut bodies = vec![&*query.body];
            while let Some(body) = bodies.pop() {
                match body {
                    SetExpr::Select(select) => self.product |= is_product(select),
                    SetExpr::SetOperation { left, right, .. } => bodies.extend([&**left, right]),
                    _ => {}
                }
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            self.window |= matches!(expr, Expr::Function(function) if function.over.is_some());
            ControlFlow::Continue(())
        }
    }
    let look = with_deep_stack(|| {
        let mut look = Look::default();
        let _ = parse_one(sql)?.visit(&mut look);
        Ok(look)
    });
    let Look { window, product } = look.unwrap_or_default();
    let window = window.then_some(
        "with OVER (...), one change can mean that all rows of a group are computed again",
    );
    let product = product.then_some(
        "no `=` connects its tables, so each changed row is compared with all rows of the other one",
    );
    window.into_iter().chain(product).collect()
}

/// Whether tables are joined without any condition that finds the rows of one by those of the other.
fn is_product(select: &ast::Select) -> bool {
    let joins: Vec<_> = select.from.iter().flat_map(|from| &from.joins).collect();
    let by_name = |join: &ast::Join| match constraint(&join.join_operator) {
        Some(JoinConstraint::On(on)) => connects(on),
        Some(JoinConstraint::Using(_) | JoinConstraint::Natural) => true,
        _ => false,
    };
    let is_joined = select.from.len() + joins.len() > 1;
    is_joined
        && !select.selection.as_ref().is_some_and(connects)
        && !(select.from.len() == 1 && joins.iter().all(|join| by_name(join)))
}

/// Whether a condition always contains `a.x = b.y`.
fn connects(condition: &Expr) -> bool {
    let is_column = |expr: &Expr| matches!(expr, Expr::Identifier(_) | Expr::CompoundIdentifier(_));
    match condition {
        Expr::Nested(inner) => connects(inner),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        } => connects(left) || connects(right),
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => is_column(left) && is_column(right),
        _ => false,
    }
}

fn constraint(join: &JoinOperator) -> Option<&JoinConstraint> {
    match join {
        JoinOperator::Join(on)
        | JoinOperator::Inner(on)
        | JoinOperator::CrossJoin(on)
        | JoinOperator::Left(on)
        | JoinOperator::LeftOuter(on)
        | JoinOperator::Right(on)
        | JoinOperator::RightOuter(on)
        | JoinOperator::FullOuter(on)
        | JoinOperator::Semi(on)
        | JoinOperator::LeftSemi(on)
        | JoinOperator::RightSemi(on)
        | JoinOperator::Anti(on)
        | JoinOperator::LeftAnti(on)
        | JoinOperator::RightAnti(on) => Some(on),
        _ => None,
    }
}

pub fn rows(query: &Translated) -> Result<Rows> {
    read(query, |parsed| Ok(rows_of(parsed)))
}

/// Whether it has an `ORDER BY` at the end, but no `LIMIT`.
pub fn is_only_sorted(query: &Translated) -> Result<bool> {
    read(query, |parsed| {
        Ok(parsed.order_by.is_some() && limit_of(parsed).is_none())
    })
}

/// The same query with `LIMIT 1`, if it has none. A view cannot contain `ORDER BY` without `LIMIT`,
/// so this is only for checking a query that is not followed.
pub fn with_limit(query: &Translated) -> Result<Translated> {
    let sql = read(query, |parsed| {
        let mut parsed = parsed.clone();
        if limit_of(&parsed).is_none() {
            parsed.fetch = None;
            parsed.limit_clause = Some(LimitClause::LimitOffset {
                limit: Some(Expr::value(ast::Value::Number("1".into(), false))),
                offset: None,
                limit_by: Vec::new(),
            });
        }
        printed(parsed)
    })?;
    Ok(query.rewritten(sql, []))
}

/// The same query for the rows of a range. Its two ends become the last two parameters.
///
/// `column` is the position of a column in the result. In a [list](crate::Extraction::Filter), the
/// range is a part of `WHERE`, so that the store can [take it out](crate::split::split).
pub fn in_window(
    query: &Translated,
    sources: &[Source],
    columns: &[String],
    column: usize,
    data_type: DataType,
) -> Result<Translated> {
    let ends = ["low", "high"].map(|end| Positional {
        param: "window".into(),
        field: Some(end.into()),
        data_type,
    });
    let first = query.params.len() + 1;
    let sql = read(query, |parsed| {
        if rows_of(parsed) != Rows::Any {
            return Err(Error::new(
                "a query with LIMIT, or for a single row, cannot have a `window:`",
            ));
        }
        let mut parsed = parsed.clone();
        let of_list = list(&parsed).and_then(|(select, _)| {
            let scope = Scope::new(select, sources)?;
            outputs(select, &scope, columns.len())?
                .into_iter()
                .nth(column)
        });
        let Some(value) = of_list else {
            let name = quoted(&columns[column]);
            return Ok(format!(
                "SELECT * FROM ({parsed}) AS windowed WHERE {name} BETWEEN ${first} AND ${}",
                first + 1
            ));
        };
        let end = |no: usize| {
            let name = ast::Value::Placeholder(format!("${no}"));
            Box::new(Expr::value(name))
        };
        let range = Expr::Between {
            expr: Box::new(in_parentheses(value)),
            negated: false,
            low: end(first),
            high: end(first + 1),
        };
        if let SetExpr::Select(select) = &mut *parsed.body {
            select.selection = Some(match select.selection.take() {
                None => range,
                Some(condition) => Expr::BinaryOp {
                    left: Box::new(Expr::Nested(Box::new(condition))),
                    op: BinaryOperator::And,
                    right: Box::new(range),
                },
            });
        }
        printed(parsed)
    })?;
    Ok(query.rewritten(sql, ends))
}

/// Look at the syntax tree of a query.
pub(crate) fn read<T: Send>(
    query: &Translated,
    work: impl FnOnce(&ast::Query) -> Result<T> + Send,
) -> Result<T> {
    with_deep_stack(|| match &parse_one(&query.sql)? {
        Statement::Query(parsed) => work(parsed),
        _ => Err(Error::new("it must be a SELECT")),
    })
    .map_err(|err| query.original(err))
}

fn printed(query: ast::Query) -> Result<String> {
    let text = query.to_string();
    check_complete(&text, &Statement::Query(Box::new(query)))?;
    Ok(text)
}

fn in_parentheses(expr: Expr) -> Expr {
    match expr {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Nested(_) => expr,
        other => Expr::Nested(Box::new(other)),
    }
}

fn limit_of(query: &ast::Query) -> Option<&Expr> {
    match query.limit_clause.as_ref()? {
        LimitClause::LimitOffset { limit, .. } => limit.as_ref(),
        LimitClause::OffsetCommaLimit { limit, .. } => Some(limit),
    }
}

pub(crate) fn rows_of(query: &ast::Query) -> Rows {
    let is_total = matches!(&*query.body, SetExpr::Select(select) if is_total(select));
    match limit_of(query) {
        _ if is_total => Rows::One,
        Some(Expr::Value(value)) if matches!(&value.value, ast::Value::Number(no, _) if no == "1") => {
            Rows::One
        }
        Some(_) => Rows::Limited,
        None => Rows::Any,
    }
}

/// Whether it makes one row of all rows.
fn is_total(select: &ast::Select) -> bool {
    /// How many queries are around the current expression.
    struct Look(usize);
    impl Visitor for Look {
        type Break = ();

        fn pre_visit_query(&mut self, _: &ast::Query) -> ControlFlow<()> {
            self.0 += 1;
            ControlFlow::Continue(())
        }

        fn post_visit_query(&mut self, _: &ast::Query) -> ControlFlow<()> {
            self.0 -= 1;
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            match expr {
                Expr::Function(function) if function.over.is_none() && self.0 == 0 => {
                    let name = function.name.0.last().and_then(|part| part.as_ident());
                    match name.map(|name| name.value.to_ascii_lowercase()) {
                        Some(name) if TOTALS.contains(&name.as_str()) => ControlFlow::Break(()),
                        _ => ControlFlow::Continue(()),
                    }
                }
                _ => ControlFlow::Continue(()),
            }
        }
    }
    let has_groups =
        !matches!(&select.group_by, GroupByExpr::Expressions(groups, _) if groups.is_empty());
    !has_groups && (select.having.is_some() || select.projection.visit(&mut Look(0)).is_break())
}

/// Say what is wrong, where it is, and what would be right.
fn explain(query: &Translated, sources: &[Source], err: FdbError) -> Error {
    if let FdbError::ViewNotIncremental(reason) = &err {
        return Error::new(format!("it contains what a view cannot: {reason}"));
    }
    let mut err = Error::from(err);
    // The name between the first quotes, without the table in front of it.
    let name = err.text.split('\'').nth(1).map(str::to_owned);
    let last = name.as_deref().and_then(|name| name.rsplit('.').next());
    if let Some(last) = last
        && err.at.is_none()
        && let Ok(tokens) = tokens(&query.sql)
    {
        let is_name = |token: &Token| match token {
            Token::Word(word) => {
                name_of(&Ident {
                    value: word.value.clone(),
                    quote_style: word.quote_style,
                    span: sqlparser::tokenizer::Span::empty(),
                }) == last
            }
            _ => false,
        };
        let found = tokens.iter().find(|token| is_name(&token.token));
        err = found.map_or(err.clone(), |token| err.or_at(token.span));
    }
    let list = |names: Vec<&str>| names.join(", ");
    if err.text.starts_with("there is no table") {
        let known = list(sources.iter().map(|source| source.table.name()).collect());
        err.text += &format!(". There are: {known}");
    } else if err.text.starts_with("unknown column") {
        for read in reads(query, sources).unwrap_or_default() {
            let source = sources.iter().find(|source| source.table.name() == read);
            let columns = source.map_or(&[][..], |source| source.table.columns());
            let known = list(columns.iter().map(|column| column.name.as_str()).collect());
            err.text += &format!(". '{read}' has: {known}");
        }
    } else if err.text.starts_with("cannot ") && !query.params.is_empty() {
        let types = query.params.iter().enumerate().map(|(no, param)| {
            let number = no + 1;
            format!("{param} is {} (${number})", param.data_type.name())
        });
        err.text += &format!(
            ". Of the parameters, {}",
            types.collect::<Vec<_>>().join(", ")
        );
    }
    err
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
