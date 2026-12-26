//! Which conditions of a live query the store can take out, so that it can follow the rows for many
//! values of the parameters at once ([store, section 4.2](../../../specs/frt_store.md)).

use std::ops::ControlFlow;

use sqlparser::ast::{
    self, BinaryOperator, Distinct, Expr, GroupByExpr, InTarget, Select, SetExpr, Statement,
    ValueWithSpan, Visit, Visitor,
};
use sqlparser::tokenizer::Span;

use crate::error::{Error, Result};
use crate::params::Translated;
use crate::sql::{name_of, parse_one, with_deep_stack, without_parentheses};

/// The functions of fdb that compute one value from several rows.
const TOTALS: [&str; 24] = [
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

/// The conditions with parameters. All of them must hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub conditions: Vec<Condition>,
    pub extraction: Extraction,
}

/// A condition of `WHERE` that compares a column with parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    /// The table or alias in front of the column.
    pub table: Option<String>,
    pub column: String,
    pub test: Test,
}

/// Numbers are positions in [`Translated::params`], so 0 stands for `$1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    Equals(usize),
    In(Vec<usize>),
    Between(usize, usize),
}

/// What the store can do with the conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extraction {
    /// Follow the query without them, and check each changed row.
    Filter,
    /// The query is a total. Group it by their columns too, and choose the group. If there are no
    /// rows for it, the group does not exist, but a total without `GROUP BY` still has one row.
    Group,
    /// Nothing. `LIMIT`, `DISTINCT`, `OVER` or a total over several values gives another result if
    /// it comes before the conditions, so each set of values needs a view of its own.
    Values,
}

/// Find the conditions of a live query. A parameter anywhere else is an error.
pub fn split(query: &Translated) -> Result<Split> {
    with_deep_stack(|| {
        let Statement::Query(parsed) = parse_one(&query.sql)? else {
            return Err(Error::new("a live query must be a SELECT"));
        };
        split_query(query, *parsed)
    })
    .map_err(|err| query.original(err))
}

fn split_query(text: &Translated, mut query: ast::Query) -> Result<Split> {
    let refuse = |(no, span): (usize, Span), place: &str| {
        let name = &text.params[no];
        Err(Error::at(
            span,
            format!(
                "{name} is in {place}. In a live query, a parameter must be in WHERE as \
                 `column = {name}`, `column IN ({name}, ...)` or `column BETWEEN {name} AND ...`, \
                 connected by AND. With query!, it can be anywhere"
            ),
        ))
    };
    let limited = query.limit_clause.is_some() || query.fetch.is_some();
    if let Some(found) = query.with.as_ref().and_then(parameter) {
        return refuse(found, "a WITH query");
    }
    let select = match &mut *query.body {
        SetExpr::Select(select) => select,
        other => {
            let place = match other {
                SetExpr::SetOperation { op, .. } => format!("a part of {op}"),
                _ => "a query without WHERE".into(),
            };
            return match parameter(&query) {
                Some(found) => refuse(found, &place),
                None => Ok(Split {
                    conditions: Vec::new(),
                    extraction: Extraction::Values,
                }),
            };
        }
    };
    let mut conditions = Vec::new();
    if let Some(selection) = select.selection.take() {
        for part in connected_by_and(&selection) {
            match (condition(part), parameter(part)) {
                (Some(condition), _) => conditions.push(condition),
                (None, None) => {}
                (None, Some(found)) => {
                    return refuse(found, &format!("`{}`", text.with_names(part)));
                }
            }
        }
    }
    // All others are in a wrong place.
    let joins = select.from.iter().flat_map(|from| &from.joins);
    for join in joins {
        if let Some(found) = parameter(&join.join_operator) {
            return refuse(found, "the condition of a JOIN");
        }
    }
    let places = [
        (parameter(&select.from), "a subquery or function in FROM"),
        (parameter(&select.projection), "the list of columns"),
        (parameter(&select.group_by), "GROUP BY"),
        (parameter(&select.having), "HAVING"),
    ];
    for (found, place) in places {
        if let Some(found) = found {
            return refuse(found, place);
        }
    }
    let extraction = extraction(select, &conditions, limited);
    if let Some(found) = parameter(&query.limit_clause) {
        return refuse(found, "LIMIT or OFFSET");
    }
    match parameter(&query) {
        Some(found) => refuse(found, "a place outside of WHERE"),
        None => Ok(Split {
            conditions,
            extraction,
        }),
    }
}

/// The parts of a condition that must all be true.
fn connected_by_and(condition: &Expr) -> Vec<&Expr> {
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
        Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } => match (number(left), number(right)) {
            (None, Some(no)) => (left, Test::Equals(no)),
            (Some(no), None) => (right, Test::Equals(no)),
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
    let (table, column) = column_of(column)?;
    Some(Condition {
        table,
        column,
        test,
    })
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

/// The table, if it is named, and the column.
fn column_of(expr: &Expr) -> Option<(Option<String>, String)> {
    match without_parentheses(expr) {
        Expr::Identifier(name) => Some((None, name_of(name))),
        Expr::CompoundIdentifier(parts) => match &parts[..] {
            [table, name] => Some((Some(name_of(table)), name_of(name))),
            _ => None,
        },
        _ => None,
    }
}

/// The first parameter in a part of the query.
fn parameter(part: &impl Visit) -> Option<(usize, Span)> {
    struct Find;
    impl Visitor for Find {
        type Break = (usize, Span);

        fn pre_visit_value(&mut self, value: &ValueWithSpan) -> ControlFlow<Self::Break> {
            match number_of(value) {
                Some(no) => ControlFlow::Break((no, value.span)),
                None => ControlFlow::Continue(()),
            }
        }
    }
    part.visit(&mut Find).break_value()
}

fn extraction(select: &Select, conditions: &[Condition], limited: bool) -> Extraction {
    let mut functions = Functions::default();
    let _ = select.projection.visit(&mut functions);
    let _ = select.having.visit(&mut functions);
    let distinct = matches!(select.distinct, Some(Distinct::Distinct | Distinct::On(_)));
    if limited || distinct || functions.over || select.qualify.is_some() {
        return Extraction::Values;
    }
    let groups = match &select.group_by {
        GroupByExpr::Expressions(groups, modifiers) if modifiers.is_empty() => groups,
        // fdb does not support these.
        _ => return Extraction::Values,
    };
    if groups.is_empty() && !functions.total && select.having.is_none() {
        return Extraction::Filter;
    }
    // With one value, there is one more column that is the same in the whole group. With several, the
    // groups of the store would be parts of the group that the app wants, unless it wants them too.
    let is_group = |condition: &Condition| {
        groups.iter().filter_map(column_of).any(|(table, column)| {
            let same_table = match (&table, &condition.table) {
                (Some(one), Some(other)) => one == other,
                _ => true,
            };
            same_table && column == condition.column
        })
    };
    let fits =
        |condition: &Condition| matches!(condition.test, Test::Equals(_)) || is_group(condition);
    match conditions.iter().all(fits) {
        true => Extraction::Group,
        false => Extraction::Values,
    }
}

/// Functions of the query itself, not of its subqueries.
#[derive(Default)]
struct Functions {
    depth: usize,
    total: bool,
    over: bool,
}

impl Visitor for Functions {
    type Break = ();

    fn pre_visit_query(&mut self, _: &ast::Query) -> ControlFlow<()> {
        self.depth += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &ast::Query) -> ControlFlow<()> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let Expr::Function(function) = expr
            && self.depth == 0
        {
            let name = function.name.to_string().to_ascii_lowercase();
            let over = function.over.is_some();
            self.over |= over;
            self.total |= !over && TOTALS.contains(&name.trim_matches('"'));
        }
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
#[path = "split_tests.rs"]
mod tests;
