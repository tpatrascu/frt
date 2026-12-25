//! SQL statements of an app that change rows, and the query that each of them becomes.
//!
//! fdb never runs the statement itself. The store computes with a query which rows it would leave,
//! and turns the difference into steps by key. So nothing has to be undone if it takes too long,
//! and other devices get what has changed instead of a text that could mean something else there.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::ops::ControlFlow;

use frt_sync::change::{MAX_STEPS, Op};
use frt_sync::schema::{ColumnNo, ColumnType, Table, TableNo};
use frt_sync::value::{Row, Value};
use sqlparser::ast::{
    self, AssignmentTarget, BinaryOperator, Expr, FromTable, Ident, ObjectName, SetExpr,
    TableFactor, TableObject, TableWithJoins, UnaryOperator, Visit, Visitor,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

use crate::app::Query;
use crate::batch::{RowStep, column_name};
use crate::deep::with_deep_stack;
use crate::grant::{Rights, TableRights, quoted};
use crate::schema::StoreSchema;

/// The longest statement. Large lists of values belong into parameters.
const MAX_BYTES: usize = 16 << 10;

/// What a registered statement means with the rights that the app has now.
#[derive(Debug)]
pub(crate) struct Statement {
    /// Its rows are for [`Self::step`]. Returns one more than a batch can have if there are too
    /// many.
    pub(crate) query: String,
    /// A query that can be prepared exactly if the source of an `INSERT` has the right number of
    /// columns.
    pub(crate) counts_columns: Option<String>,
    /// Whether the result depends on rows that no other device checks.
    pub(crate) reads_others: bool,
    table: String,
    columns: Columns,
}

/// What the columns of the query are.
#[derive(Debug)]
enum Columns {
    /// The columns of the new row. `Err` has the position in the key.
    Insert(Vec<Result<String, usize>>, usize),
    /// The key, then `old`, then for each of `assigned` the new value, and for a sum also the
    /// amount.
    Change {
        op: Op,
        key: usize,
        old: Vec<Old>,
        assigned: Vec<Assigned>,
    },
}

#[derive(Debug)]
struct Old {
    column: String,
    /// The statement does something else if the column has another value.
    used: bool,
}

#[derive(Debug)]
struct Assigned {
    /// Its position in the old values.
    old: usize,
    sum: Option<Sign>,
}

#[derive(Debug, Clone, Copy)]
enum Sign {
    Plus,
    Minus,
}

type Refused<T> = Result<T, String>;

fn refuse<T>(reason: impl Into<String>) -> Refused<T> {
    Err(reason.into())
}

impl Statement {
    /// Fails with a reason for the developer of the app. It names nothing that is hidden.
    pub(crate) fn new(from: &Query, schema: &StoreSchema, rights: &Rights) -> Refused<Self> {
        if from.sql.len() > MAX_BYTES {
            return refuse(format!("it is longer than {MAX_BYTES} bytes"));
        }
        with_deep_stack(|| Self::compile(from, schema, rights))
    }

    fn compile(from: &Query, schema: &StoreSchema, rights: &Rights) -> Refused<Self> {
        from.check()?;
        let compiler = Compiler {
            schema,
            rights,
            params: &from.params,
        };
        match parse(&from.sql)? {
            ast::Statement::Update(update) => compiler.update(&update),
            ast::Statement::Delete(delete) => compiler.delete(&delete),
            ast::Statement::Insert(insert) => compiler.insert(&insert),
            ast::Statement::Query(query) if query.with.is_some() => {
                refuse("WITH is not supported in a statement that changes rows")
            }
            _ => refuse("only INSERT, UPDATE and DELETE can change rows"),
        }
    }

    /// The step for one row of the query, or `None` if the row stays as it is.
    pub(crate) fn step(&self, row: Row) -> Option<RowStep> {
        let mut values = row.into_iter();
        let mut step = RowStep {
            table: self.table.clone(),
            op: Op::Insert,
            key: Vec::new(),
            set: Vec::new(),
            add: Vec::new(),
            expect: Vec::new(),
        };
        let (op, key, old, assigned) = match &self.columns {
            Columns::Insert(columns, key) => {
                step.key = vec![Value::Null; *key];
                for (column, value) in columns.iter().zip(values) {
                    match column {
                        Ok(name) => step.set.push((name.clone(), value)),
                        Err(position) => step.key[*position] = value,
                    }
                }
                return Some(step);
            }
            Columns::Change {
                op,
                key,
                old,
                assigned,
            } => (*op, *key, old, assigned),
        };
        step.op = op;
        step.key = values.by_ref().take(key).collect();
        let before: Vec<_> = values.by_ref().take(old.len()).collect();
        let mut used: Vec<_> = old.iter().map(|old| old.used).collect();
        for assigned in assigned {
            let (name, was) = (&old[assigned.old].column, &before[assigned.old]);
            let new = values.next()?;
            if let Some(sign) = assigned.sum {
                match (was, values.next()?, &new) {
                    // The sum is `NULL`, whatever the column was.
                    (_, Value::Null, _) => {}
                    (was, Value::Int64(amount), new) => match amount_of(was, sign, amount, new) {
                        Some(0) => continue,
                        Some(amount) => {
                            step.add.push((name.clone(), amount));
                            continue;
                        }
                        None => used[assigned.old] = true,
                    },
                    _ => used[assigned.old] = true,
                }
            }
            if new != *was {
                step.set.push((name.clone(), new));
            }
        }
        if op == Op::Update && step.set.is_empty() && step.add.is_empty() {
            return None;
        }
        for ((old, value), used) in old.iter().zip(before).zip(used) {
            if used {
                step.expect.push((old.column.clone(), value));
            }
        }
        Some(step)
    }
}

/// What must be added to get from the old value to the new one, if it is what the statement says.
fn amount_of(old: &Value, sign: Sign, amount: i64, new: &Value) -> Option<i64> {
    let number = |value: &Value| match value {
        Value::Int32(number) => Some(i128::from(*number)),
        Value::Int64(number) => Some(i128::from(*number)),
        Value::UInt64(number) => Some(i128::from(*number)),
        _ => None,
    };
    let amount = match sign {
        Sign::Plus => amount,
        Sign::Minus => amount.checked_neg()?,
    };
    (number(old)? + i128::from(amount) == number(new)?).then_some(amount)
}

fn parse(sql: &str) -> Refused<ast::Statement> {
    let mut statements =
        Parser::parse_sql(&PostgreSqlDialect {}, sql).map_err(|err| err.to_string())?;
    match (statements.pop(), statements.is_empty()) {
        (Some(statement), true) => Ok(statement),
        _ => refuse("it must be exactly one statement"),
    }
}

/// `text` has been put together from all parts that were understood. If it means the same as the
/// statement, nothing was overlooked. It also means that each part can be printed safely.
fn check_complete(text: &str, statement: ast::Statement) -> Refused<()> {
    if parse(text).is_ok_and(|parsed| parsed == statement) {
        Ok(())
    } else {
        refuse(format!("only this part of it is supported: {text}"))
    }
}

/// The name of a column or table, as fdb reads it.
fn name_of(ident: &Ident) -> String {
    match ident.quote_style {
        Some(_) => ident.value.clone(),
        None => ident.value.to_ascii_lowercase(),
    }
}

fn single_name(name: &ObjectName) -> Refused<String> {
    match &name.0[..] {
        [part] if part.as_ident().is_some() => Ok(part.as_ident().map(name_of).unwrap_or_default()),
        _ => refuse(format!("'{name}' is not a simple name")),
    }
}

/// The table that a statement changes, as the app sees it.
struct Target<'a> {
    no: TableNo,
    table: &'a Table,
    rights: &'a TableRights,
    /// As in the statement, with its alias.
    text: String,
    names: Vec<String>,
}

impl<'a> Target<'a> {
    fn column(&self, no: ColumnNo) -> &'a str {
        column_name(self.table, no)
    }

    /// A column that the app can read.
    fn find(&self, name: &str) -> Option<ColumnNo> {
        let mut read = self.rights.read.iter().copied();
        read.find(|no| self.column(*no) == name)
    }

    fn writable(&self, name: &str, allowed: &[ColumnNo], what: &str) -> Refused<ColumnNo> {
        let Some(no) = self.find(name) else {
            return refuse(format!("'{}' has no column '{name}'", self.table.name));
        };
        if !allowed.contains(&no) {
            return refuse(format!("the app has no right to {what} '{name}'"));
        }
        Ok(no)
    }

    fn type_of(&self, no: ColumnNo) -> ColumnType {
        self.table.columns[usize::from(no.0)].ty
    }

    /// The value as it would be stored in the column.
    fn converted(&self, no: ColumnNo, value: &str) -> String {
        let ty = match self.type_of(no) {
            ColumnType::Bool => "BOOLEAN",
            ColumnType::Int32 => "INT",
            ColumnType::Int64 => "BIGINT",
            ColumnType::UInt64 => "BIGINT UNSIGNED",
            ColumnType::Float32 => "REAL",
            ColumnType::Float64 => "DOUBLE PRECISION",
            ColumnType::Timestamp => "TIMESTAMP",
            ColumnType::Text { .. } => "VARCHAR",
            ColumnType::Bytes { .. } => "BYTEA",
        };
        format!("CAST({value} AS {ty})")
    }
}

struct Compiler<'a> {
    schema: &'a StoreSchema,
    rights: &'a Rights,
    params: &'a [ColumnType],
}

impl<'a> Compiler<'a> {
    fn table(&self, name: &ObjectName) -> Refused<Target<'a>> {
        let found = single_name(name)?;
        let mut tables = self.schema.tables().tables();
        let target = tables
            .find(|(_, table)| table.name == found)
            .and_then(|(no, table)| Some((no, table, self.rights.table(no)?)));
        let Some((no, table, rights)) = target else {
            return refuse(format!("there is no shared table '{found}'"));
        };
        Ok(Target {
            no,
            table,
            rights,
            text: name.to_string(),
            names: vec![found],
        })
    }

    /// The target of an `UPDATE` or `DELETE`.
    fn target(&self, from: &TableWithJoins) -> Refused<Target<'a>> {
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

    fn update(&self, update: &ast::Update) -> Refused<Statement> {
        if update.from.is_some() {
            return refuse("UPDATE ... FROM is not supported");
        }
        if update.returning.is_some() {
            return refuse("RETURNING is not supported");
        }
        let target = self.target(&update.table)?;
        if target.rights.update.is_empty() {
            return refuse(format!("no right to update '{}'", target.table.name));
        }
        let mut found = Found::default();
        let condition = found.condition(update.selection.as_ref())?;
        let mut assignments: Vec<(ColumnNo, &Expr, Option<Sum>)> = Vec::new();
        for assignment in &update.assignments {
            let name = assigned_name(&target, &assignment.target)?;
            let no = match target.find(&name) {
                Some(no) if target.table.key.contains(&no) => {
                    return refuse(format!("the key '{name}' never changes"));
                }
                _ => target.writable(&name, &target.rights.update, "update")?,
            };
            if assignments.iter().any(|(other, ..)| *other == no) {
                return refuse(format!("'{name}' is there twice"));
            }
            let sum = self.sum(&target, no, &assignment.value);
            // The column itself only counts if it is used in another way too.
            let looked_at = sum.as_ref().map_or(&assignment.value, |sum| sum.amount);
            found.look(looked_at)?;
            assignments.push((no, &assignment.value, sum));
        }
        let list: Vec<_> = update.assignments.iter().map(ToString::to_string).collect();
        let text = format!("UPDATE {} SET {}{condition}", target.text, list.join(", "));
        check_complete(&text, ast::Statement::Update(update.clone()))?;

        let used = found.columns(&target);
        let mut old = used.clone();
        old.extend(assignments.iter().map(|(no, ..)| *no));
        let old: Vec<_> = old.into_iter().collect();
        let mut select = Vec::new();
        let mut assigned = Vec::new();
        for (no, value, sum) in assignments {
            select.push(target.converted(no, &value.to_string()));
            let sum = sum.filter(|_| !used.contains(&no));
            if let Some(sum) = &sum {
                select.push(format!("CAST({} AS BIGINT)", sum.amount));
            }
            assigned.push(Assigned {
                old: old.iter().position(|other| *other == no).unwrap_or(0),
                sum: sum.map(|sum| sum.sign),
            });
        }
        let changes = Changes {
            op: Op::Update,
            old,
            used,
            assigned,
            select,
            reads_others: found.reads_others,
        };
        Ok(changes.statement(&target, &condition))
    }

    fn delete(&self, delete: &ast::Delete) -> Refused<Statement> {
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
        if !target.rights.delete {
            return refuse(format!("no right to delete from '{}'", target.table.name));
        }
        let mut found = Found::default();
        let condition = found.condition(delete.selection.as_ref())?;
        let text = format!("DELETE FROM {}{condition}", target.text);
        check_complete(&text, ast::Statement::Delete(delete.clone()))?;
        let used = found.columns(&target);
        let changes = Changes {
            op: Op::Delete,
            old: used.iter().copied().collect(),
            used,
            assigned: Vec::new(),
            select: Vec::new(),
            reads_others: found.reads_others,
        };
        Ok(changes.statement(&target, &condition))
    }

    fn insert(&self, insert: &ast::Insert) -> Refused<Statement> {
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
        if target.rights.insert.is_empty() {
            return refuse(format!("no right to insert into '{}'", target.table.name));
        }
        let columns = self.inserted(&target, &insert.columns)?;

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
        check_complete(&text, ast::Statement::Insert(insert.clone()))?;

        let mut found = Found::default();
        found.look(&**source)?;
        let (query, counts_columns) = match plain_values(source) {
            Some(rows) => (self.values(&target, &columns, rows)?, None),
            None => {
                let names: Vec<_> = (0..columns.len()).map(|no| format!("c{no}")).collect();
                let select: Vec<_> = (columns.iter().zip(&names))
                    .map(|(no, name)| target.converted(*no, name))
                    .collect();
                let query = format!(
                    "SELECT {} FROM ({source}) AS new ({}) LIMIT {}",
                    select.join(", "),
                    names.join(", "),
                    MAX_STEPS + 1
                );
                let nulls = vec!["NULL"; columns.len()].join(", ");
                let count = format!("SELECT * FROM ({source}) AS new UNION ALL SELECT {nulls}");
                (query, Some(count))
            }
        };
        let position = |no: &ColumnNo| target.table.key.iter().position(|key| key == no);
        let columns = (columns.iter())
            .map(|no| position(no).map_or(Ok(target.column(*no).to_owned()), Err))
            .collect();
        Ok(Statement {
            query,
            counts_columns,
            reads_others: found.reads_others,
            table: target.table.name.clone(),
            columns: Columns::Insert(columns, target.table.key.len()),
        })
    }

    /// The columns that an `INSERT` gives. Without a list, all that the app sees.
    fn inserted(&self, target: &Target<'a>, names: &[ObjectName]) -> Refused<Vec<ColumnNo>> {
        let allowed = &target.rights.insert;
        let mut columns = Vec::new();
        if names.is_empty() {
            for no in &target.rights.read {
                columns.push(target.writable(target.column(*no), allowed, "insert")?);
            }
        }
        for name in names {
            let name = single_name(name)?;
            let no = target.writable(&name, allowed, "insert")?;
            if columns.contains(&no) {
                return refuse(format!("'{name}' is there twice"));
            }
            columns.push(no);
        }
        for no in (0..).map(ColumnNo).take(target.table.columns.len()) {
            let is_key = target.table.key.contains(&no);
            let filled = !is_key && self.schema.default_of(target.no, no).is_some();
            if !columns.contains(&no) && !filled {
                // The app may read it, because a grant for inserting rows needs that.
                return refuse(format!("'{}' needs a value", target.column(no)));
            }
        }
        Ok(columns)
    }

    fn values(
        &self,
        target: &Target<'a>,
        columns: &[ColumnNo],
        rows: &[ast::Parens<Vec<Expr>>],
    ) -> Refused<String> {
        let mut list = Vec::new();
        for row in rows {
            if row.content.len() != columns.len() {
                return refuse(format!(
                    "a row has {} values instead of {}",
                    row.content.len(),
                    columns.len()
                ));
            }
            // Converted one by one. Otherwise fdb would first look for a type that fits to the
            // values of all rows, and convert twice.
            let values: Vec<_> = (columns.iter().zip(&row.content))
                .map(|(no, value)| target.converted(*no, &value.to_string()))
                .collect();
            list.push(format!("({})", values.join(", ")));
        }
        Ok(format!("VALUES {}", list.join(", ")))
    }

    /// Whether the value is the column itself, plus or minus a whole number.
    fn sum<'e>(&self, target: &Target<'a>, no: ColumnNo, value: &'e Expr) -> Option<Sum<'e>> {
        let whole = |ty| {
            matches!(
                ty,
                ColumnType::Int32 | ColumnType::Int64 | ColumnType::UInt64
            )
        };
        if !whole(target.type_of(no)) {
            return None;
        }
        let Expr::BinaryOp { left, op, right } = without_parentheses(value) else {
            return None;
        };
        let is_it = |expr| column_of(target, without_parentheses(expr)) == Some(no);
        let (sign, amount) = match op {
            BinaryOperator::Plus if is_it(left) => (Sign::Plus, right),
            BinaryOperator::Plus if is_it(right) => (Sign::Plus, left),
            BinaryOperator::Minus if is_it(left) => (Sign::Minus, right),
            _ => return None,
        };
        (self.is_whole(target, amount)).then_some(Sum { sign, amount })
    }

    /// Whether the value certainly is a whole number that fits into 64 bits with a sign.
    fn is_whole(&self, target: &Target<'a>, expr: &Expr) -> bool {
        let small = |ty| matches!(ty, ColumnType::Int32 | ColumnType::Int64);
        match expr {
            Expr::Nested(expr) => self.is_whole(target, expr),
            Expr::UnaryOp {
                op: UnaryOperator::Plus | UnaryOperator::Minus,
                expr,
            } => self.is_whole(target, expr),
            Expr::BinaryOp {
                left,
                op: BinaryOperator::Plus | BinaryOperator::Minus | BinaryOperator::Multiply,
                right,
            } => self.is_whole(target, left) && self.is_whole(target, right),
            Expr::Value(value) => match &value.value {
                ast::Value::Number(text, _) => text.parse::<i64>().is_ok(),
                ast::Value::Placeholder(name) => {
                    let position = name.strip_prefix('$').and_then(|no| no.parse().ok());
                    let position = position.and_then(|no: usize| no.checked_sub(1));
                    let ty = position.and_then(|position| self.params.get(position));
                    ty.is_some_and(|ty| small(*ty))
                }
                _ => false,
            },
            _ => column_of(target, expr).is_some_and(|no| small(target.type_of(no))),
        }
    }
}

struct Sum<'e> {
    sign: Sign,
    amount: &'e Expr,
}

fn without_parentheses(mut expr: &Expr) -> &Expr {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    expr
}

fn column_of(target: &Target<'_>, expr: &Expr) -> Option<ColumnNo> {
    match expr {
        Expr::Identifier(name) => target.find(&name_of(name)),
        Expr::CompoundIdentifier(parts) => match &parts[..] {
            [table, name] if target.names.contains(&name_of(table)) => target.find(&name_of(name)),
            _ => None,
        },
        _ => None,
    }
}

/// The column that an assignment names. fdb accepts the table or its alias before it.
fn assigned_name(target: &Target<'_>, assigned: &AssignmentTarget) -> Refused<String> {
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

/// What the expressions of a statement use.
#[derive(Default)]
struct Found {
    names: BTreeSet<String>,
    reads_others: bool,
    /// How many queries are around the current expression.
    depth: usize,
}

impl Found {
    fn look(&mut self, expr: &impl Visit) -> Refused<()> {
        match expr.visit(self) {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(reason) => Err(reason),
        }
    }

    fn condition(&mut self, condition: Option<&Expr>) -> Refused<String> {
        let Some(condition) = condition else {
            return Ok(String::new());
        };
        self.look(condition)?;
        Ok(format!(" WHERE {condition}"))
    }

    /// The columns that must be the same on another device. The key always is.
    fn columns(&self, target: &Target<'_>) -> BTreeSet<ColumnNo> {
        let found = self.names.iter().filter_map(|name| target.find(name));
        found.filter(|no| !target.table.key.contains(no)).collect()
    }
}

impl Visitor for Found {
    type Break = String;

    fn pre_visit_query(&mut self, _: &ast::Query) -> ControlFlow<String> {
        self.depth += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &ast::Query) -> ControlFlow<String> {
        self.depth -= 1;
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, _: &TableFactor) -> ControlFlow<String> {
        self.reads_others = true;
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<String> {
        match expr {
            // In a subquery, it can also be a column of another table. Then a device is only
            // stricter than necessary.
            Expr::Identifier(name) => {
                self.names.insert(name_of(name));
            }
            Expr::CompoundIdentifier(parts) => self.names.extend(parts.last().map(name_of)),
            // The query would accept it, although a statement cannot use it.
            Expr::Function(function) if function.over.is_some() && self.depth == 0 => {
                return ControlFlow::Break("OVER is only possible in a subquery".into());
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

/// The parts of the query for an `UPDATE` or `DELETE`.
struct Changes {
    op: Op,
    old: Vec<ColumnNo>,
    used: BTreeSet<ColumnNo>,
    assigned: Vec<Assigned>,
    select: Vec<String>,
    reads_others: bool,
}

impl Changes {
    fn statement(self, target: &Target<'_>, condition: &str) -> Statement {
        let before = target.table.key.iter().chain(&self.old);
        let mut select: Vec<_> = before.map(|no| quoted(target.column(*no))).collect();
        select.extend(self.select);
        let query = format!(
            "SELECT {} FROM {}{condition} LIMIT {}",
            select.join(", "),
            target.text,
            MAX_STEPS + 1
        );
        let old = |no: ColumnNo| Old {
            column: target.column(no).into(),
            used: self.used.contains(&no),
        };
        Statement {
            query,
            counts_columns: None,
            reads_others: self.reads_others,
            table: target.table.name.clone(),
            columns: Columns::Change {
                op: self.op,
                key: target.table.key.len(),
                old: self.old.iter().copied().map(old).collect(),
                assigned: self.assigned,
            },
        }
    }
}
