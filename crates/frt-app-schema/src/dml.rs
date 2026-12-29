//! Checks the statements of `tx.sql(...)` like the store does at installation, in
//! `frt-store/src/statement.rs`. `tests/same_as_store.rs` compares both.
//!
//! Rights are not known yet when an app is compiled, so the store can still refuse a statement
//! because of them.

use std::cell::RefCell;
use std::fmt::Write;
use std::ops::ControlFlow;

use fdb_query::error::Error as FdbError;
use fdb_query::local::LocalQuery;
use fdb_query::types::DataType;
use sqlparser::ast::{
    self, AssignmentTarget, Expr, FromTable, ObjectName, SetExpr, TableFactor, TableObject,
    TableWithJoins, Visit, Visitor,
};

use crate::error::{Error, Result};
use crate::params::Translated;
use crate::schema::{AppSchema, ColumnDef, TableDef};
use crate::sql::{check_complete, name_of, parse_one, quoted, single_ident, with_deep_stack};
use crate::used::{Meaning, Plan};

/// The longest statement. Large lists of values belong into parameters.
const MAX_BYTES: usize = 16 << 10;
/// One more than the rows that a statement may change.
const LIMIT: usize = 2_001;

/// A statement that the store will accept if the app has the rights for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dml {
    pub kind: DmlKind,
    /// The table that it changes.
    pub table: String,
    /// The columns that it sets. Empty for a `DELETE`.
    pub columns: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmlKind {
    Insert,
    Update,
    Delete,
}

/// Check one `INSERT`, `UPDATE` or `DELETE`.
pub fn check(schema: &AppSchema, statement: &Translated) -> Result<Dml> {
    Ok(check_with_plans(schema, statement)?.0)
}

/// The plans of all queries that the store runs for the statement.
pub(crate) fn meaning(schema: &AppSchema, statement: &Translated) -> Result<Meaning> {
    Ok(check_with_plans(schema, statement)?.1)
}

fn check_with_plans(schema: &AppSchema, statement: &Translated) -> Result<(Dml, Meaning)> {
    if statement.sql.len() > MAX_BYTES {
        return refuse(format!("it is longer than {MAX_BYTES} bytes"));
    }
    with_deep_stack(|| {
        let checker = Checker {
            schema,
            statement,
            plans: RefCell::default(),
        };
        let dml = match &parse_one(&statement.sql)? {
            parsed @ ast::Statement::Update(update) => checker.update(update, parsed),
            parsed @ ast::Statement::Delete(delete) => checker.delete(delete, parsed),
            parsed @ ast::Statement::Insert(insert) => checker.insert(insert, parsed),
            ast::Statement::Query(query) if query.with.is_some() => {
                refuse("WITH is not supported in a statement that changes rows")
            }
            _ => refuse("only INSERT, UPDATE and DELETE can change rows"),
        }?;
        Ok((dml, checker.plans.into_inner()))
    })
    .map_err(|err| statement.original(err))
}

fn refuse<T>(reason: impl Into<String>) -> Result<T> {
    Err(Error::new(reason))
}

/// The table that a statement changes.
struct Target<'a> {
    table: &'a TableDef,
    /// As in the statement, with its alias.
    text: String,
    names: Vec<String>,
}

impl<'a> Target<'a> {
    fn find(&self, name: &str) -> Result<usize> {
        let position = |column: &ColumnDef| column.name == name;
        let found = self.table.columns.iter().position(position);
        found.ok_or_else(|| Error::new(format!("'{}' has no column '{name}'", self.table.name)))
    }

    /// The value as it would be stored in the column.
    fn converted(&self, no: usize, value: impl std::fmt::Display) -> String {
        let ty = match self.table.columns[no].data_type {
            DataType::Bool => "BOOLEAN",
            DataType::Int32 => "INT",
            DataType::Int64 => "BIGINT",
            DataType::UInt64 => "BIGINT UNSIGNED",
            DataType::Float32 => "REAL",
            DataType::Float64 => "DOUBLE PRECISION",
            DataType::Timestamp => "TIMESTAMP",
            DataType::VarBytes => "BYTEA",
            // No column of a schema is an array.
            DataType::VarChar | DataType::List { .. } => "VARCHAR",
        };
        format!("CAST({value} AS {ty})")
    }

    fn checked(&self, kind: DmlKind, columns: &[usize]) -> Dml {
        let names = columns
            .iter()
            .map(|&no| self.table.columns[no].name.clone());
        Dml {
            kind,
            table: self.table.name.clone(),
            columns: names.collect(),
        }
    }
}

struct Checker<'a> {
    schema: &'a AppSchema,
    statement: &'a Translated,
    plans: RefCell<Meaning>,
}

impl<'a> Checker<'a> {
    fn table(&self, name: &ObjectName) -> Result<Target<'a>> {
        let ident = single_ident(name)?;
        let found = name_of(ident);
        let Some(table) = self.schema.table(&found) else {
            let text = format!("there is no table '{found}'");
            return Err(Error::at(ident.span, text));
        };
        Ok(Target {
            table,
            text: name.to_string(),
            names: vec![found],
        })
    }

    /// The target of an `UPDATE` or `DELETE`.
    fn target(&self, from: &TableWithJoins) -> Result<Target<'a>> {
        let TableFactor::Table { name, alias, .. } = &from.relation else {
            return refuse("it must change a table");
        };
        let mut target = self.table(name)?;
        if let Some(alias) = alias {
            let explicit = if alias.explicit { "AS " } else { "" };
            let _ = write!(target.text, " {explicit}{}", alias.name);
            target.names.push(name_of(&alias.name));
        }
        Ok(target)
    }

    /// Check all names and types of the query that the store will run.
    fn bind(&self, query: &str) -> Result<()> {
        let tables = self.schema.local_tables();
        let plan = match LocalQuery::new(&tables, &self.statement.types(), query, None) {
            Ok(query) => Plan::Known(format!("{query:?}")),
            // The store runs it once, so it need not work as a view. fdb only finds that out after
            // it has checked all names and types.
            Err(FdbError::ViewNotIncremental(_)) => Plan::Unknown,
            Err(err) => return Err(err.into()),
        };
        self.plans.borrow_mut().push(plan);
        Ok(())
    }

    fn update(&self, update: &ast::Update, parsed: &ast::Statement) -> Result<Dml> {
        if update.from.is_some() {
            return refuse("UPDATE ... FROM is not supported");
        }
        if update.returning.is_some() {
            return refuse("RETURNING is not supported");
        }
        let target = self.target(&update.table)?;
        let condition = condition(update.selection.as_ref())?;
        let mut assigned = Vec::new();
        let mut select = Vec::new();
        for assignment in &update.assignments {
            let name = assigned_name(&target, &assignment.target)?;
            let no = target.find(&name)?;
            if target.table.key.contains(&no) {
                return refuse(format!("the key '{name}' never changes"));
            }
            if assigned.contains(&no) {
                return refuse(format!("'{name}' is there twice"));
            }
            no_window(&assignment.value)?;
            assigned.push(no);
            select.push(target.converted(no, &assignment.value));
        }
        let list: Vec<_> = update.assignments.iter().map(ToString::to_string).collect();
        let text = format!("UPDATE {} SET {}{condition}", target.text, list.join(", "));
        check_complete(&text, parsed)?;
        self.changed_rows(&target, select, &condition)?;
        Ok(target.checked(DmlKind::Update, &assigned))
    }

    fn delete(&self, delete: &ast::Delete, parsed: &ast::Statement) -> Result<Dml> {
        if delete.using.is_some() {
            return refuse("DELETE ... USING is not supported");
        }
        if delete.returning.is_some() {
            return refuse("RETURNING is not supported");
        }
        let FromTable::WithFromKeyword(from) = &delete.from else {
            return refuse("FROM is missing");
        };
        let [from] = &from[..] else {
            return refuse("it must change one table");
        };
        let target = self.target(from)?;
        let condition = condition(delete.selection.as_ref())?;
        let text = format!("DELETE FROM {}{condition}", target.text);
        check_complete(&text, parsed)?;
        self.changed_rows(&target, Vec::new(), &condition)?;
        Ok(target.checked(DmlKind::Delete, &[]))
    }

    /// Check the query for the key and the new values of all rows that a statement changes.
    fn changed_rows(&self, target: &Target<'_>, new: Vec<String>, condition: &str) -> Result<()> {
        let key = target.table.key_columns();
        let mut select: Vec<_> = key.map(|column| quoted(&column.name)).collect();
        select.extend(new);
        let (select, from) = (select.join(", "), &target.text);
        self.bind(&format!(
            "SELECT {select} FROM {from}{condition} LIMIT {LIMIT}"
        ))
    }

    fn insert(&self, insert: &ast::Insert, parsed: &ast::Statement) -> Result<Dml> {
        if insert.on.is_some() {
            return refuse("ON CONFLICT is not supported");
        }
        if insert.returning.is_some() {
            return refuse("RETURNING is not supported");
        }
        let TableObject::TableName(name) = &insert.table else {
            return refuse("it must change a table");
        };
        let Some(source) = &insert.source else {
            return refuse("it needs VALUES or a query");
        };
        if source.with.is_some() {
            return refuse("WITH is not supported in a statement that changes rows");
        }
        let target = self.table(name)?;
        let columns = inserted(&target, &insert.columns)?;

        let mut text = format!("INSERT INTO {}", target.text);
        if let Some(alias) = &insert.table_alias {
            let explicit = if alias.explicit { "AS " } else { "" };
            let _ = write!(text, " {explicit}{}", alias.alias);
        }
        if !insert.columns.is_empty() {
            let list: Vec<_> = insert.columns.iter().map(ToString::to_string).collect();
            let _ = write!(text, " ({})", list.join(", "));
        }
        let _ = write!(text, " {source}");
        check_complete(&text, parsed)?;

        no_window(&**source)?;
        match plain_values(source) {
            Some(rows) => self.bind(&values(&target, &columns, rows)?)?,
            None => {
                // First alone, so that its own errors come first.
                self.bind(&format!("SELECT * FROM ({source}) AS new"))?;
                let nulls = vec!["NULL"; columns.len()].join(", ");
                self.bind(&format!(
                    "SELECT * FROM ({source}) AS new UNION ALL SELECT {nulls}"
                ))
                .map_err(|_| {
                    let count = columns.len();
                    Error::new(format!("its query must have {count} columns"))
                })?;
                let names: Vec<_> = (0..columns.len()).map(|no| format!("c{no}")).collect();
                let select: Vec<_> = (columns.iter().zip(&names))
                    .map(|(no, name)| target.converted(*no, name))
                    .collect();
                self.bind(&format!(
                    "SELECT {} FROM ({source}) AS new ({}) LIMIT {LIMIT}",
                    select.join(", "),
                    names.join(", "),
                ))?;
            }
        }
        Ok(target.checked(DmlKind::Insert, &columns))
    }
}

/// The columns that an `INSERT` gives. Without a list, all of them.
fn inserted(target: &Target<'_>, names: &[ObjectName]) -> Result<Vec<usize>> {
    let all = 0..target.table.columns.len();
    if names.is_empty() {
        return Ok(all.collect());
    }
    let mut columns = Vec::new();
    for name in names {
        let ident = single_ident(name)?;
        let name = name_of(ident);
        let no = target.find(&name).map_err(|err| err.or_at(ident.span))?;
        if columns.contains(&no) {
            return Err(Error::at(ident.span, format!("'{name}' is there twice")));
        }
        columns.push(no);
    }
    for no in all {
        let column = &target.table.columns[no];
        let is_key = target.table.key.contains(&no);
        let filled = !is_key && (column.nullable || column.default.is_some());
        if !columns.contains(&no) && !filled {
            return refuse(format!("'{}' needs a value", column.name));
        }
    }
    Ok(columns)
}

fn values(
    target: &Target<'_>,
    columns: &[usize],
    rows: &[ast::Parens<Vec<Expr>>],
) -> Result<String> {
    let mut list = Vec::new();
    for row in rows {
        if row.content.len() != columns.len() {
            return refuse(format!(
                "a row has {} values instead of {}",
                row.content.len(),
                columns.len()
            ));
        }
        let values: Vec<_> = (columns.iter().zip(&row.content))
            .map(|(no, value)| target.converted(*no, value))
            .collect();
        list.push(format!("({})", values.join(", ")));
    }
    Ok(format!("VALUES {}", list.join(", ")))
}

/// The column that an assignment names. fdb accepts the table or its alias before it.
fn assigned_name(target: &Target<'_>, assigned: &AssignmentTarget) -> Result<String> {
    let AssignmentTarget::ColumnName(name) = assigned else {
        return refuse("assigning several columns at once is not supported");
    };
    let parts: Option<Vec<_>> = name.0.iter().map(|part| part.as_ident()).collect();
    match parts.as_deref() {
        Some([name]) => Ok(name_of(name)),
        Some([table, name]) if target.names.contains(&name_of(table)) => Ok(name_of(name)),
        _ => refuse(format!("cannot assign to '{name}'")),
    }
}

/// The rows if the source of an `INSERT` is a list of values and nothing else.
fn plain_values(source: &ast::Query) -> Option<&[ast::Parens<Vec<Expr>>]> {
    let only_values = source.order_by.is_none()
        && source.limit_clause.is_none()
        && source.fetch.is_none()
        && source.locks.is_empty();
    match &*source.body {
        SetExpr::Values(values) if only_values => Some(&values.rows),
        _ => None,
    }
}

fn condition(condition: Option<&Expr>) -> Result<String> {
    let Some(condition) = condition else {
        return Ok(String::new());
    };
    no_window(condition)?;
    Ok(format!(" WHERE {condition}"))
}

/// The query of the store would accept `OVER`, although a statement cannot use it.
fn no_window(part: &impl Visit) -> Result<()> {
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
                Expr::Function(function) if function.over.is_some() && self.0 == 0 => {
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            }
        }
    }
    match part.visit(&mut Look(0)) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(()) => refuse("OVER is only possible in a subquery"),
    }
}

#[cfg(test)]
#[path = "dml_tests.rs"]
mod tests;
