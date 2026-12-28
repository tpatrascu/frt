//! How the store follows a live query, and which conditions of a list it checks itself, so that many
//! lists need only one source ([store, section 4.2](../../../specs/frt_store.md)).

use std::ops::ControlFlow;

use fdb_query::local::LocalTable;
use fdb_query::types::DataType;
use sqlparser::ast::{
    self, BinaryOperator, Distinct, Expr, GroupByExpr, Ident, InTarget, OrderBy, OrderByKind,
    Select, SelectItem, SetExpr, Statement, TableFactor, UnaryOperator, ValueWithSpan, Visit,
    VisitMut, Visitor, VisitorMut,
};
use sqlparser::tokenizer::Span;

use crate::error::{Error, Result};
use crate::params::Translated;
use crate::sql::{check_complete, name_of, parse_one, with_deep_stack, without_parentheses};

/// The functions of fdb that compute one value from several rows.
pub(crate) const TOTALS: [&str; 24] = [
    "count",
    "sum",
    "avg",
    "min",
    "max",
    "arg_min",
    "min_by",
    "arg_max",
    "max_by",
    "array_agg",
    "string_agg",
    "bool_and",
    "every",
    "bool_or",
    "bit_and",
    "bit_or",
    "bit_xor",
    "var_pop",
    "var_samp",
    "variance",
    "stddev_pop",
    "stddev_samp",
    "stddev",
    "mode",
];

/// How the store follows a live query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub extraction: Extraction,
    /// What the store takes out of `WHERE`. All of them must hold. Only a [list](Extraction::Filter)
    /// has any. The store binds all remaining parameters to the source.
    pub conditions: Vec<Condition>,
}

/// A condition of `WHERE` that compares a column of the table with parameters of the same type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub column: String,
    pub test: Test,
}

/// Numbers are positions in [`Translated::params`], so 0 stands for `$1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    Equals(usize),
    In(Vec<usize>),
    Between(usize, usize),
    Less(usize),
    LessOrEqual(usize),
    Greater(usize),
    GreaterOrEqual(usize),
}

/// The query that delivers the changes for all lists that differ only in the values of their
/// [conditions](Split::conditions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Followed {
    /// The only table of the list.
    pub table: String,
    /// First a column for each condition, and then those of the list.
    pub sql: String,
    /// What the store checks in the first columns. Empty if the source is the list itself.
    pub conditions: Vec<Condition>,
    /// The parameters of the list that the source needs, as positions in [`Translated::params`].
    /// The first one is `$1` in [`Self::sql`].
    pub params: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extraction {
    /// A list: columns, expressions and `WHERE` over one table. The store follows it without the
    /// conditions, and checks each changed row.
    Filter,
    /// Anything else, such as a total, a join, `DISTINCT` or `LIMIT`. Each set of values needs a
    /// view of its own.
    Values,
}

/// Find out how the store follows a live query over these tables. The query must have been
/// [bound](Translated::bind) before.
///
/// Parameters can be anywhere, except alone in `ORDER BY` or `DISTINCT ON`.
pub fn split(query: &Translated, tables: &[LocalTable]) -> Result<Split> {
    with_deep_stack(|| {
        let Statement::Query(parsed) = parse_one(&query.sql)? else {
            return Err(Error::new("a live query must be a SELECT"));
        };
        if let ControlFlow::Break((no, span, place)) = parsed.visit(&mut Positions) {
            let name = &query.params[no];
            return Err(Error::at(
                span,
                format!("{name} stands alone in {place}. Use a column or an expression instead"),
            ));
        }
        let Some((select, table)) = list(&parsed) else {
            return Ok(Split {
                extraction: Extraction::Values,
                conditions: Vec::new(),
            });
        };
        let table = tables
            .iter()
            .find(|known| known.name() == table)
            .ok_or_else(|| Error::new(format!("there is no table '{table}'")))?;
        let parts = select.selection.iter().flat_map(connected_by_and);
        Ok(Split {
            extraction: Extraction::Filter,
            conditions: parts
                .filter_map(condition)
                .filter(|condition| is_comparable(condition, table, &query.types()))
                .collect(),
        })
    })
    .map_err(|err| query.original(err))
}

/// How the store follows a query with this [`split`]. `None` if it is not a [list](Extraction::Filter).
///
/// If something else in the query can fail for a row, such as a division, nothing is taken out.
/// Otherwise a row of one list could end all others.
pub fn followed(
    query: &Translated,
    split: &Split,
    tables: &[LocalTable],
) -> Result<Option<Followed>> {
    if split.extraction != Extraction::Filter {
        return Ok(None);
    }
    with_deep_stack(|| {
        let mut statement = parse_one(&query.sql)?;
        let found = match &statement {
            Statement::Query(parsed) => list(parsed),
            _ => None,
        };
        let Some((_, table)) = found else {
            return Ok(None);
        };
        let whole = Followed {
            table: table.clone(),
            sql: query.sql.clone(),
            conditions: Vec::new(),
            params: (0..query.params.len()).collect(),
        };
        let Statement::Query(parsed) = &mut statement else {
            return Ok(None);
        };
        let SetExpr::Select(select) = &mut *parsed.body else {
            return Ok(None);
        };
        let mut rest = Vec::new();
        for part in select.selection.iter().flat_map(connected_by_and) {
            let taken = condition(part).is_some_and(|one| split.conditions.contains(&one));
            if !taken {
                rest.push(part.clone());
            }
        }
        let mut failing = Failing {
            table: tables.iter().find(|known| known.name() == table),
            types: query.types(),
        };
        let can_fail = select.projection.visit(&mut failing).is_break()
            || rest.visit(&mut failing).is_break()
            || rest.iter().any(|part| failing.is_text(part));
        if split.conditions.is_empty() || can_fail {
            return Ok(Some(whole));
        }
        select.selection = (rest.into_iter())
            .map(|part| Expr::Nested(Box::new(part)))
            .reduce(|left, right| Expr::BinaryOp {
                left: Box::new(left),
                op: BinaryOperator::And,
                right: Box::new(right),
            });
        // No name twice, whatever the list calls its columns.
        let text = query.sql.to_ascii_lowercase();
        let mut prefix = String::from("frt_");
        while text.contains(&prefix) {
            prefix.push('_');
        }
        let columns = split.conditions.iter().enumerate();
        let columns = columns.map(|(no, condition)| SelectItem::ExprWithAlias {
            expr: Expr::Identifier(Ident::with_quote('"', &condition.column)),
            alias: Ident::new(format!("{prefix}{no}")),
        });
        select.projection.splice(0..0, columns.collect::<Vec<_>>());
        let mut numbers = Renumbered(Vec::new());
        let _ = select.visit(&mut numbers);
        let sql = statement.to_string();
        check_complete(&sql, &statement)?;
        Ok(Some(Followed {
            table,
            sql,
            conditions: split.conditions.clone(),
            params: numbers.0,
        }))
    })
}

/// The query and the name of its table, if it is a list.
pub(crate) fn list(query: &ast::Query) -> Option<(&Select, String)> {
    let SetExpr::Select(select) = &*query.body else {
        return None;
    };
    let is_plain = query.with.is_none()
        && query.limit_clause.is_none()
        && query.fetch.is_none()
        && select.distinct.is_none()
        && select.having.is_none()
        && select.qualify.is_none()
        && matches!(&select.group_by, GroupByExpr::Expressions(groups, _) if groups.is_empty());
    let [from] = &select.from[..] else {
        return None;
    };
    let TableFactor::Table {
        name,
        alias,
        args: None,
        ..
    } = &from.relation
    else {
        return None;
    };
    // `AS t(a, b)` gives the columns other names.
    let is_renamed = alias
        .as_ref()
        .is_some_and(|alias| !alias.columns.is_empty());
    if !is_plain || !from.joins.is_empty() || is_renamed {
        return None;
    }
    let needs_more_rows = select.projection.visit(&mut MoreRows).is_break()
        || select.selection.visit(&mut MoreRows).is_break();
    let table = name.0.last()?.as_ident()?;
    (!needs_more_rows).then(|| (&**select, name_of(table)))
}

/// The parts of a condition that must all be true.
pub(crate) fn connected_by_and(condition: &Expr) -> Vec<&Expr> {
    let mut parts = Vec::new();
    let mut open = vec![condition];
    while let Some(expr) = open.pop() {
        match without_parentheses(expr) {
            Expr::BinaryOp {
                left,
                op: BinaryOperator::And,
                right,
            } => open.extend([&**right, &**left]),
            other => parts.push(other),
        }
    }
    parts
}

/// The condition if it has one of the forms that the store understands.
fn condition(expr: &Expr) -> Option<Condition> {
    let (column, test) = match expr {
        Expr::BinaryOp { left, op, right } => match (number(left), number(right)) {
            (None, Some(no)) => (left, comparison(op, no)?),
            (Some(no), None) => (right, comparison(&mirrored(op)?, no)?),
            _ => return None,
        },
        Expr::In {
            expr,
            target: InTarget::List(list),
            negated: false,
            global: false,
        } => (
            expr,
            Test::In(list.iter().map(number).collect::<Option<_>>()?),
        ),
        Expr::Between {
            expr,
            negated: false,
            low,
            high,
        } => (expr, Test::Between(number(low)?, number(high)?)),
        _ => return None,
    };
    let column = column_of(column)?;
    Some(Condition { column, test })
}

/// `column op $no`
fn comparison(op: &BinaryOperator, no: usize) -> Option<Test> {
    Some(match op {
        BinaryOperator::Eq => Test::Equals(no),
        BinaryOperator::Lt => Test::Less(no),
        BinaryOperator::LtEq => Test::LessOrEqual(no),
        BinaryOperator::Gt => Test::Greater(no),
        BinaryOperator::GtEq => Test::GreaterOrEqual(no),
        _ => return None,
    })
}

/// The operator if both sides are exchanged.
fn mirrored(op: &BinaryOperator) -> Option<BinaryOperator> {
    Some(match op {
        BinaryOperator::Eq => BinaryOperator::Eq,
        BinaryOperator::Lt => BinaryOperator::Gt,
        BinaryOperator::LtEq => BinaryOperator::GtEq,
        BinaryOperator::Gt => BinaryOperator::Lt,
        BinaryOperator::GtEq => BinaryOperator::LtEq,
        _ => return None,
    })
}

/// Whether the store can compare the values as fdb does. Values of two types would first have to
/// become one, and floating-point numbers have `NaN` and two zeros.
fn is_comparable(condition: &Condition, table: &LocalTable, types: &[DataType]) -> bool {
    let mut columns = table.columns().iter();
    let Some(column) = columns.find(|column| column.name == condition.column) else {
        return false;
    };
    let is_float = matches!(column.data_type, DataType::Float32 | DataType::Float64);
    let mut numbers = condition.test.params().into_iter();
    !is_float && numbers.all(|no| types.get(no) == Some(&column.data_type))
}

impl Test {
    /// The parameters it uses.
    pub fn params(&self) -> Vec<usize> {
        match self {
            Self::In(list) => list.clone(),
            Self::Between(low, high) => vec![*low, *high],
            Self::Equals(no)
            | Self::Less(no)
            | Self::LessOrEqual(no)
            | Self::Greater(no)
            | Self::GreaterOrEqual(no) => vec![*no],
        }
    }
}

/// The position of a parameter that stands alone.
fn number(expr: &Expr) -> Option<usize> {
    match without_parentheses(expr) {
        Expr::Value(value) => number_of(value),
        _ => None,
    }
}

fn number_of(value: &ValueWithSpan) -> Option<usize> {
    let ast::Value::Placeholder(name) = &value.value else {
        return None;
    };
    name.strip_prefix('$')?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)
}

/// The column, with or without the only table in front of it.
fn column_of(expr: &Expr) -> Option<String> {
    match without_parentheses(expr) {
        Expr::Identifier(name) => Some(name_of(name)),
        Expr::CompoundIdentifier(parts) => match &parts[..] {
            [_, name] => Some(name_of(name)),
            _ => None,
        },
        _ => None,
    }
}

/// Finds a parameter in a place where fdb takes a number for the position of a column. In `GROUP BY`,
/// and in parentheses, it does not.
struct Positions;

impl Visitor for Positions {
    type Break = (usize, Span, &'static str);

    fn pre_visit_order_by(&mut self, order_by: &OrderBy) -> ControlFlow<Self::Break> {
        let OrderByKind::Expressions(columns) = &order_by.kind else {
            return ControlFlow::Continue(());
        };
        stands_alone(columns.iter().map(|column| &column.expr), "ORDER BY")
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<Self::Break> {
        match &select.distinct {
            Some(Distinct::On(columns)) => stands_alone(columns, "DISTINCT ON"),
            _ => ControlFlow::Continue(()),
        }
    }
}

fn stands_alone<'a>(
    columns: impl IntoIterator<Item = &'a Expr>,
    place: &'static str,
) -> ControlFlow<(usize, Span, &'static str)> {
    let found = columns.into_iter().find_map(|expr| match expr {
        Expr::Value(value) => Some((number_of(value)?, value.span, place)),
        _ => None,
    });
    found.map_or(ControlFlow::Continue(()), ControlFlow::Break)
}

/// Finds what cannot be computed from one row: a total, `OVER` or a subquery.
struct MoreRows;

impl Visitor for MoreRows {
    type Break = ();

    fn pre_visit_query(&mut self, _: &ast::Query) -> ControlFlow<()> {
        ControlFlow::Break(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let Expr::Function(function) = expr {
            let name = function.name.to_string().to_ascii_lowercase();
            if function.over.is_some() || TOTALS.contains(&name.trim_matches('"')) {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }
}

/// Finds what could fail for some rows. Everything that is not known counts.
struct Failing<'a> {
    table: Option<&'a LocalTable>,
    types: Vec<DataType>,
}

impl Failing<'_> {
    /// Whether these can be compared for every row. fdb reads a text as a number or a time if it is
    /// compared with one, which fails for most texts.
    fn are_comparable<'a>(&self, exprs: impl IntoIterator<Item = &'a Expr>) -> bool {
        let (mut text, mut other) = (false, false);
        for expr in exprs {
            match self.is_text(expr) {
                true => text = true,
                // The same for every row.
                false if is_text_or_null(expr) => {}
                false => other = true,
            }
        }
        !(text && other)
    }

    /// Whether it is a text that is not written in the query. An unknown column counts as one.
    fn is_text(&self, expr: &Expr) -> bool {
        let data_type = match (number(expr), column_of(expr)) {
            (Some(no), _) => self.types.get(no).copied(),
            (None, Some(name)) => {
                let mut columns = self.table.iter().flat_map(|table| table.columns());
                let column = columns.find(|column| column.name == name);
                column.map(|column| column.data_type)
            }
            (None, None) => return false,
        };
        data_type.is_none_or(|ty| ty == DataType::VarChar)
    }
}

fn is_text_or_null(expr: &Expr) -> bool {
    use ast::Value::{EscapedStringLiteral, Null, SingleQuotedString};
    match without_parentheses(expr) {
        Expr::Value(value) => matches!(
            value.value,
            Null | SingleQuotedString(_) | EscapedStringLiteral(_)
        ),
        _ => false,
    }
}

impl Visitor for Failing<'_> {
    type Break = ();

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        use BinaryOperator::{And, Eq, Gt, GtEq, Lt, LtEq, NotEq, Or};
        let is_safe = match expr {
            Expr::BinaryOp {
                left,
                op: And | Or,
                right,
            } => !self.is_text(left) && !self.is_text(right),
            Expr::BinaryOp {
                left,
                op: Eq | NotEq | Lt | LtEq | Gt | GtEq,
                right,
            }
            | Expr::IsDistinctFrom(left, right)
            | Expr::IsNotDistinctFrom(left, right) => self.are_comparable([&**left, &**right]),
            Expr::In {
                expr,
                target: InTarget::List(list),
                ..
            } => self.are_comparable(list.iter().chain([&**expr])),
            Expr::Between {
                expr, low, high, ..
            } => self.are_comparable([&**expr, &**low, &**high]),
            Expr::UnaryOp {
                op: UnaryOperator::Not,
                expr,
            }
            | Expr::IsTrue(expr)
            | Expr::IsNotTrue(expr)
            | Expr::IsFalse(expr)
            | Expr::IsNotFalse(expr)
            | Expr::IsUnknown(expr)
            | Expr::IsNotUnknown(expr) => !self.is_text(expr),
            Expr::Identifier(_)
            | Expr::CompoundIdentifier(_)
            | Expr::Value(_)
            | Expr::Nested(_)
            | Expr::IsNull(_)
            | Expr::IsNotNull(_) => true,
            _ => false,
        };
        if is_safe {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }
}

/// Gives the parameters that are left new numbers, in the order of the text.
struct Renumbered(Vec<usize>);

impl VisitorMut for Renumbered {
    type Break = ();

    fn pre_visit_value(&mut self, value: &mut ValueWithSpan) -> ControlFlow<()> {
        if let Some(old) = number_of(value) {
            let known = self.0.iter().position(|no| *no == old);
            let new = known.unwrap_or_else(|| {
                self.0.push(old);
                self.0.len() - 1
            });
            value.value = ast::Value::Placeholder(format!("${}", new + 1));
        }
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
#[path = "split_tests.rs"]
mod tests;
