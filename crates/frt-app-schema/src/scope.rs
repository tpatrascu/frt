//! Which columns the names in a `SELECT` stand for.

use sqlparser::ast::{
    self, Expr, Ident, Join, JoinConstraint, JoinOperator, Select, SelectItem,
    SelectItemQualifiedWildcardKind, TableFactor,
};

use crate::query::Source;
use crate::sql::name_of;

/// A column by the positions of its relation in `FROM` and of the column in it.
pub(crate) type Column = (usize, usize);

/// The relations of a `SELECT`, if all of them are known sources and their columns stay separate.
pub(crate) struct Scope<'a> {
    pub relations: Vec<Relation<'a>>,
    /// The conditions of its joins.
    pub on: Vec<&'a Expr>,
    /// Whether a join can fill up a row with `NULL`, so that conditions in `ON` do not hold for all.
    pub has_outer: bool,
}

pub(crate) struct Relation<'a> {
    /// The alias if it has one.
    pub name: String,
    pub source: &'a Source,
    /// The names of its columns here. `AS t(a, b)` changes them.
    pub columns: Vec<String>,
}

impl<'a> Scope<'a> {
    pub fn new(select: &'a Select, sources: &'a [Source]) -> Option<Self> {
        let mut scope = Self {
            relations: Vec::new(),
            on: Vec::new(),
            has_outer: false,
        };
        for from in &select.from {
            scope.relations.push(relation(&from.relation, sources)?);
            for join in &from.joins {
                scope.join(join, sources)?;
            }
        }
        Some(scope)
    }

    fn join(&mut self, join: &'a Join, sources: &'a [Source]) -> Option<()> {
        self.relations.push(relation(&join.relation, sources)?);
        let constraint = match &join.join_operator {
            JoinOperator::Join(on) | JoinOperator::Inner(on) | JoinOperator::CrossJoin(on) => on,
            JoinOperator::Left(on)
            | JoinOperator::LeftOuter(on)
            | JoinOperator::Right(on)
            | JoinOperator::RightOuter(on)
            | JoinOperator::FullOuter(on) => {
                self.has_outer = true;
                on
            }
            _ => return None,
        };
        match constraint {
            JoinConstraint::On(condition) => self.on.push(condition),
            JoinConstraint::None => {}
            // They make one column of two.
            _ => return None,
        }
        Some(())
    }

    /// The column that an expression consists of.
    pub fn column(&self, expr: &Expr) -> Option<Column> {
        let (relation, name) = match crate::sql::without_parentheses(expr) {
            Expr::Identifier(name) => (None, name),
            Expr::CompoundIdentifier(parts) => match &parts[..] {
                [.., relation, name] => (Some(name_of(relation)), name),
                _ => return None,
            },
            _ => return None,
        };
        let name = name_of(name);
        let relations = self.relations.iter().enumerate();
        let mut found = relations
            .filter(|(_, known)| relation.as_ref().is_none_or(|name| known.name == *name))
            .filter_map(|(no, known)| {
                let column = known.columns.iter().position(|column| *column == name)?;
                Some((no, column))
            });
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
}

fn relation<'a>(from: &TableFactor, sources: &'a [Source]) -> Option<Relation<'a>> {
    let TableFactor::Table {
        name,
        alias,
        args: None,
        ..
    } = from
    else {
        return None;
    };
    let name = name_of(name.0.last()?.as_ident()?);
    let source = sources.iter().find(|source| source.table.name() == name)?;
    let columns = source.table.columns().iter();
    let mut columns: Vec<_> = columns.map(|column| column.name.clone()).collect();
    let renamed = alias.iter().flat_map(|alias| &alias.columns);
    for (column, new) in columns.iter_mut().zip(renamed) {
        *column = name_of(&new.name);
    }
    Some(Relation {
        name: alias.as_ref().map_or(name, |alias| name_of(&alias.name)),
        source,
        columns,
    })
}

/// What each column of the result is computed from. `None` if they are not as many as expected.
pub(crate) fn outputs(select: &Select, scope: &Scope<'_>, count: usize) -> Option<Vec<Expr>> {
    let mut found = Vec::new();
    let all = |relation: &Relation<'_>| {
        let ident = |name: &String| Ident::with_quote('"', name);
        let columns = relation.columns.iter();
        let columns =
            columns.map(|name| Expr::CompoundIdentifier(vec![ident(&relation.name), ident(name)]));
        columns.collect::<Vec<_>>()
    };
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                found.push(expr.clone());
            }
            SelectItem::Wildcard(_) => found.extend(scope.relations.iter().flat_map(all)),
            SelectItem::QualifiedWildcard(
                SelectItemQualifiedWildcardKind::ObjectName(ast::ObjectName(parts)),
                _,
            ) => {
                let name = name_of(parts.last()?.as_ident()?);
                let relation = scope.relations.iter().find(|known| known.name == name)?;
                found.extend(all(relation));
            }
            _ => return None,
        }
    }
    (found.len() == count).then_some(found)
}
