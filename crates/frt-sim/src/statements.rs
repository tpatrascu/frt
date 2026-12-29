//! Random SQL statements, compared with fdb itself.
//!
//! The store computes what a statement would do. In a copy of the database, fdb runs the original
//! statement as the same user. Afterwards both must have the same rows, or both must have failed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use fdb::{Database, DbConfig, SqlResult, SqlSession};
use frt_store::answer::Answer;
use frt_store::app::{Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, ConflictKind, Previewed, Reject, Submitted};
use frt_store::errors::Error;
use frt_store::own::{Role, TestSpace};
use frt_sync::apply::{Problem, Reason};
use frt_sync::change::{Change, Op};
use frt_sync::schema::{ColumnNo, ColumnType, Schema, Table, TableNo};
use frt_sync::tx::{OutboxState, Records, RowChange, Tx};
use frt_sync::tx_fdb::{FdbStore, row_from_fdb, to_fdb};
use frt_sync::value::{Key, Row, Value};

use crate::apps::{
    ByteLimits, ME, OBSERVER, OTHER, RIGHTS, Rights, SPACES, TableRights, defaults, id, observe,
    observer_queries, open,
};
use crate::device::expect;
use crate::reference::{Reference, Tables};
use crate::rng::Rng;
use crate::run::difference;
use crate::script::{random_change, random_value};
use crate::store::TempDir;

type Result<T = ()> = std::result::Result<T, String>;

fn text(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// What kind of value an expression has.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Bool,
    Whole,
    Float,
    Time,
    Text,
    Bytes,
}

const KINDS: [Kind; 6] = [
    Kind::Bool,
    Kind::Whole,
    Kind::Float,
    Kind::Time,
    Kind::Text,
    Kind::Bytes,
];

fn kind(ty: ColumnType) -> Kind {
    match ty {
        ColumnType::Bool => Kind::Bool,
        ColumnType::Int32 | ColumnType::Int64 | ColumnType::UInt64 => Kind::Whole,
        ColumnType::Float32 | ColumnType::Float64 => Kind::Float,
        ColumnType::Timestamp => Kind::Time,
        ColumnType::Text { .. } => Kind::Text,
        ColumnType::Bytes { .. } => Kind::Bytes,
    }
}

fn is_signed(ty: ColumnType) -> bool {
    matches!(ty, ColumnType::Int32 | ColumnType::Int64)
}

/// An expression, and what the store has to find out about it.
#[derive(Debug, Clone)]
struct Expr {
    sql: String,
    columns: BTreeSet<ColumnNo>,
    /// It is nothing but this column.
    column: Option<ColumnNo>,
    /// Made only of signed whole numbers with `+`, `-` and `*`.
    is_signed: bool,
    /// The two sides of a `+`, or of a `-`.
    sum: Option<(char, Box<(Expr, Expr)>)>,
}

/// Writes the parts of one statement.
struct Generator<'a> {
    rng: &'a mut Rng,
    table: &'a Table,
    /// Columns that the app reads.
    read: Vec<ColumnNo>,
    params: Vec<(ColumnType, Value)>,
    /// Before a column, if at all.
    alias: Option<&'static str>,
}

impl Generator<'_> {
    fn name(&mut self, no: ColumnNo) -> String {
        let name = &self.table.columns[usize::from(no.0)].name;
        let plain = ["space", "id", "title", "done", "votes", "note", "flag"];
        if plain.contains(&name.as_str()) && self.rng.percent(50) {
            // Without quotes, capital letters do not matter.
            if self.rng.percent(20) {
                name.to_uppercase()
            } else {
                name.clone()
            }
        } else {
            format!("\"{name}\"")
        }
    }

    fn plain(sql: String) -> Expr {
        Expr {
            sql,
            columns: BTreeSet::new(),
            column: None,
            is_signed: false,
            sum: None,
        }
    }

    /// `parts` are used in `sql`.
    fn from(sql: String, parts: &[&Expr]) -> Expr {
        Expr {
            columns: (parts.iter())
                .flat_map(|part| part.columns.iter().copied())
                .collect(),
            ..Self::plain(sql)
        }
    }

    fn column(&mut self, wanted: Kind) -> Option<Expr> {
        let fits = |no: &ColumnNo| kind(self.table.columns[usize::from(no.0)].ty) == wanted;
        let columns: Vec<_> = self.read.iter().copied().filter(fits).collect();
        if columns.is_empty() {
            return None;
        }
        let no = *self.rng.pick(&columns);
        Some(self.this_column(no))
    }

    fn this_column(&mut self, no: ColumnNo) -> Expr {
        let mut sql = self.name(no);
        if let Some(alias) = self.alias
            && self.rng.percent(50)
        {
            sql = format!("{alias}.{sql}");
        }
        Expr {
            columns: BTreeSet::from([no]),
            column: Some(no),
            is_signed: is_signed(self.table.columns[usize::from(no.0)].ty),
            ..Self::plain(sql)
        }
    }

    fn param(&mut self, wanted: Kind) -> Expr {
        let ty = match wanted {
            Kind::Bool => ColumnType::Bool,
            Kind::Whole => *self.rng.pick(&[
                ColumnType::Int32,
                ColumnType::Int64,
                ColumnType::Int64,
                ColumnType::UInt64,
            ]),
            Kind::Float => *self.rng.pick(&[ColumnType::Float32, ColumnType::Float64]),
            Kind::Time => ColumnType::Timestamp,
            Kind::Text => ColumnType::Text { max_bytes: 300 },
            Kind::Bytes => ColumnType::Bytes { max_bytes: 300 },
        };
        let mut value = self.value(ty, 5);
        if let (Value::Text(text), ColumnType::Text { .. }) = (&mut value, ty) {
            text.truncate(100);
        }
        self.params.push((ty, value));
        Expr {
            is_signed: is_signed(ty),
            ..Self::plain(format!("${}", self.params.len()))
        }
    }

    /// Always of this type.
    fn value(&mut self, ty: ColumnType, null: usize) -> Value {
        if self.rng.percent(null) {
            return Value::Null;
        }
        value_of(self.rng, ty)
    }

    fn literal(&mut self, wanted: Kind) -> Expr {
        let options: &[&str] = match wanted {
            Kind::Bool => &["TRUE", "FALSE"],
            Kind::Whole => &[
                "0",
                "1",
                "1",
                "2",
                "3",
                "-1",
                "2147483647",
                "9223372036854775807",
            ],
            Kind::Float => &[
                "0.0",
                "-0.0",
                "1.5",
                "0.5",
                "1e300",
                "CAST('NaN' AS DOUBLE)",
                "CAST('-Infinity' AS REAL)",
            ],
            Kind::Time => &[
                "TIMESTAMP '1970-01-01 00:00:00.000001'",
                "CAST(0 AS TIMESTAMP)",
                "TIMESTAMP '2026-12-25 07:00:00'",
            ],
            Kind::Text => &["''", "'a'", "'b'", "'1'", "'c''d'", "'true'", "'ä'"],
            Kind::Bytes => &["X''", "X'00'", "X'61'", "X'ff'"],
        };
        let sql = *self.rng.pick(options);
        Expr {
            is_signed: wanted == Kind::Whole,
            ..Self::plain(sql.into())
        }
    }

    fn leaf(&mut self, wanted: Kind) -> Expr {
        match self.rng.below(100) {
            0..2 => Self::plain("NULL".into()),
            2..25 => self.param(wanted),
            25..75 => match self.column(wanted) {
                Some(column) => column,
                None => self.literal(wanted),
            },
            _ => self.literal(wanted),
        }
    }

    fn sum(&mut self, sign: char, left: Expr, right: Expr) -> Expr {
        Expr {
            is_signed: left.is_signed && right.is_signed,
            sum: Some((sign, Box::new((left.clone(), right.clone())))),
            ..Self::from(
                format!("{} {sign} {}", left.sql, right.sql),
                &[&left, &right],
            )
        }
    }

    fn parentheses(expr: Expr) -> Expr {
        Expr {
            sql: format!("({})", expr.sql),
            ..expr
        }
    }

    fn expr(&mut self, wanted: Kind, depth: usize) -> Expr {
        if depth == 0 || self.rng.percent(35) {
            return self.leaf(wanted);
        }
        let depth = depth - 1;
        let other = *self.rng.pick(&KINDS);
        match (wanted, self.rng.below(100)) {
            // For all kinds.
            (_, 0..8) => {
                let when = self.expr(Kind::Bool, depth);
                let (yes, no) = (self.expr(wanted, depth), self.expr(wanted, depth));
                Self::from(
                    format!(
                        "CASE WHEN {} THEN {} ELSE {} END",
                        when.sql, yes.sql, no.sql
                    ),
                    &[&when, &yes, &no],
                )
            }
            (_, 8..15) => {
                let (a, b) = (self.expr(wanted, depth), self.expr(wanted, depth));
                Self::from(format!("COALESCE({}, {})", a.sql, b.sql), &[&a, &b])
            }
            (Kind::Bool, 15..50) => {
                let (a, b) = (self.expr(other, depth), self.expr(other, depth));
                let op = *self.rng.pick(&["=", "=", "<>", "<", "<=", ">", ">="]);
                Self::from(format!("({} {op} {})", a.sql, b.sql), &[&a, &b])
            }
            (Kind::Bool, 50..70) => {
                let (a, b) = (self.expr(wanted, depth), self.expr(wanted, depth));
                let op = *self.rng.pick(&["AND", "OR"]);
                Self::from(format!("({} {op} {})", a.sql, b.sql), &[&a, &b])
            }
            (Kind::Bool, 70..78) => {
                let a = self.expr(wanted, depth);
                Self::from(format!("(NOT {})", a.sql), &[&a])
            }
            (Kind::Bool, 78..88) => {
                let a = self.expr(other, depth);
                let not = *self.rng.pick(&["", "NOT "]);
                Self::from(format!("({} IS {not}NULL)", a.sql), &[&a])
            }
            (Kind::Bool, 88..94) => {
                let a = self.expr(other, depth);
                let (b, c) = (self.leaf(other), self.leaf(other));
                let sql = if self.rng.percent(50) {
                    format!("({} BETWEEN {} AND {})", a.sql, b.sql, c.sql)
                } else {
                    format!("({} IN ({}, {}))", a.sql, b.sql, c.sql)
                };
                Self::from(sql, &[&a, &b, &c])
            }
            (Kind::Bool, _) => {
                let a = self.expr(Kind::Text, depth);
                Self::from(format!("({} LIKE '%a%')", a.sql), &[&a])
            }
            (Kind::Whole, 15..70) => {
                let (a, b) = (self.expr(wanted, depth), self.expr(wanted, depth));
                let sum = match self.rng.below(10) {
                    0..4 => self.sum('+', a, b),
                    4..7 => self.sum('-', a, b),
                    _ => Expr {
                        is_signed: a.is_signed && b.is_signed,
                        ..Self::from(format!("{} * {}", a.sql, b.sql), &[&a, &b])
                    },
                };
                Self::parentheses(sum)
            }
            (Kind::Whole, 70..80) => {
                let (a, b) = (self.expr(wanted, depth), self.expr(wanted, depth));
                let op = *self.rng.pick(&["/", "%"]);
                Self::from(format!("({} {op} {})", a.sql, b.sql), &[&a, &b])
            }
            (Kind::Whole, 80..85) => {
                let a = self.expr(wanted, depth);
                Expr {
                    is_signed: a.is_signed,
                    ..Self::from(format!("(- {})", a.sql), &[&a])
                }
            }
            (Kind::Whole, 85..90) => {
                let a = self.expr(Kind::Text, depth);
                Self::from(format!("LENGTH({})", a.sql), &[&a])
            }
            (Kind::Float, 15..70) => {
                let kinds = [Kind::Float, Kind::Float, Kind::Whole];
                let (left, right) = (*self.rng.pick(&kinds), *self.rng.pick(&kinds));
                let (a, b) = (self.expr(left, depth), self.expr(right, depth));
                let op = *self.rng.pick(&["+", "-", "*", "/"]);
                Self::from(format!("({} {op} {})", a.sql, b.sql), &[&a, &b])
            }
            (Kind::Text, 15..45) => {
                let (a, b) = (self.expr(wanted, depth), self.expr(wanted, depth));
                Self::from(format!("({} || {})", a.sql, b.sql), &[&a, &b])
            }
            (Kind::Text, 45..60) => {
                let a = self.expr(wanted, depth);
                let function = *self.rng.pick(&["UPPER", "LOWER", "TRIM"]);
                Self::from(format!("{function}({})", a.sql), &[&a])
            }
            _ => {
                // Everything becomes a text, and most of the other conversions fail.
                let from = match wanted {
                    Kind::Text => &KINDS[..],
                    Kind::Whole | Kind::Float => &[Kind::Bool, Kind::Whole, Kind::Float],
                    Kind::Bool | Kind::Time => &[Kind::Whole],
                    Kind::Bytes => &[Kind::Bytes, Kind::Text],
                };
                let from = if self.rng.percent(15) { &KINDS } else { from };
                let from = *self.rng.pick(from);
                let a = self.expr(from, depth);
                let ty = match wanted {
                    Kind::Bool => "BOOLEAN",
                    Kind::Whole => *self.rng.pick(&["INT", "BIGINT", "BIGINT UNSIGNED"]),
                    Kind::Float => *self.rng.pick(&["REAL", "DOUBLE PRECISION"]),
                    Kind::Time => "TIMESTAMP",
                    Kind::Text => "VARCHAR",
                    Kind::Bytes => "BYTEA",
                };
                Self::from(format!("CAST({} AS {ty})", a.sql), &[&a])
            }
        }
    }

    /// A value for a column, mostly of its kind.
    fn assigned(&mut self, no: ColumnNo) -> Expr {
        let of_column = kind(self.table.columns[usize::from(no.0)].ty);
        if of_column == Kind::Whole && self.rng.percent(50) {
            let column = self.this_column(no);
            let signed = ["1", "2", "-1", "3 * 2"];
            let amount = match self.rng.below(10) {
                0..4 => Expr {
                    is_signed: true,
                    ..Self::plain(self.rng.pick(&signed).to_string())
                },
                4..6 => self.param(Kind::Whole),
                // Not a sum that another device could compute from its own value.
                6 => self.this_column(no),
                _ => self.expr(Kind::Whole, 1),
            };
            return match self.rng.below(10) {
                0..5 => self.sum('+', column, amount),
                5..7 => self.sum('+', amount, column),
                _ => self.sum('-', column, amount),
            };
        }
        let wanted = if self.rng.percent(96) {
            of_column
        } else {
            *self.rng.pick(&KINDS)
        };
        let depth = self.rng.below(3);
        self.expr(wanted, depth)
    }

    fn condition(&mut self, is_delete: bool) -> Option<Expr> {
        let mut parts = Vec::new();
        if self.rng.percent(85) {
            let space = self.this_column(ColumnNo(0));
            let number = *self.rng.pick(&SPACES);
            parts.push(Self::from(format!("{} = {number}", space.sql), &[&space]));
        }
        if self.rng.percent(50) {
            let depth = 1 + self.rng.below(3);
            parts.push(self.expr(Kind::Bool, depth));
        }
        // Otherwise the tables would soon be empty.
        if self.rng.percent(if is_delete { 70 } else { 20 }) {
            let key = self.this_column(self.table.key[1]);
            let value = match self.table.columns[usize::from(self.table.key[1].0)].ty {
                ColumnType::UInt64 => self.rng.below(5).to_string(),
                _ => self.rng.pick(&["''", "'a'", "'b'"]).to_string(),
            };
            parts.push(Self::from(format!("{} = {value}", key.sql), &[&key]));
        }
        let sql: Vec<_> = parts.iter().map(|part| part.sql.clone()).collect();
        let parts: Vec<_> = parts.iter().collect();
        (!parts.is_empty()).then(|| Self::from(sql.join(" AND "), &parts))
    }
}

/// A value of exactly this type.
fn value_of(rng: &mut Rng, ty: ColumnType) -> Value {
    let column = frt_sync::schema::Column {
        name: String::new(),
        ty,
        nullable: false,
        indexable: false,
    };
    loop {
        let value = random_value(rng, &column);
        let fits = matches!(
            (ty, &value),
            (ColumnType::Bool, Value::Bool(_))
                | (ColumnType::Int32, Value::Int32(_))
                | (ColumnType::Int64, Value::Int64(_))
                | (ColumnType::UInt64, Value::UInt64(_))
                | (ColumnType::Float32, Value::Float32(_))
                | (ColumnType::Float64, Value::Float64(_))
                | (ColumnType::Timestamp, Value::Timestamp(_))
        ) || match (ty, &value) {
            (ColumnType::Text { max_bytes }, Value::Text(text)) => text.len() <= max_bytes as usize,
            (ColumnType::Bytes { max_bytes }, Value::Bytes(bytes)) => {
                bytes.len() <= max_bytes as usize
            }
            _ => false,
        };
        if fits {
            return value;
        }
    }
}

#[derive(Debug, Clone)]
pub struct Statement {
    pub sql: String,
    /// It ends with this condition, if it has one.
    condition: Option<String>,
    pub params: Vec<(ColumnType, Value)>,
    op: Op,
    pub table: TableNo,
    /// If one of these columns has another value, the statement can do something else. Without the
    /// key.
    used: BTreeSet<ColumnNo>,
    /// Columns that only get a sum. If they were `NULL`, that counts as used. The value says whether
    /// the amount certainly is a number, because the sum is `NULL` otherwise.
    sums: BTreeMap<ColumnNo, bool>,
}

pub fn random_statement(rng: &mut Rng, schema: &Schema, rights: &Rights) -> Statement {
    let any = RIGHTS[0];
    // Mostly what the app may do, and sometimes anything.
    let rights = if rng.percent(3) { &any } else { rights };
    let mut allowed = *rng.pick(rights.tables);
    for _ in 0..10 {
        let writes = allowed.delete || !allowed.insert.is_empty() || !allowed.update.is_empty();
        if writes || rng.percent(5) {
            break;
        }
        allowed = *rng.pick(rights.tables);
    }
    let table = schema.table(allowed.table).unwrap();
    let find = |names: &[&str]| -> Vec<ColumnNo> {
        let all = (0..).map(ColumnNo).zip(&table.columns);
        all.filter(|(_, column)| names.contains(&column.name.as_str()))
            .map(|(no, _)| no)
            .collect()
    };
    let TableRights {
        insert,
        update,
        delete,
        ..
    } = allowed;
    let mut ops = Vec::new();
    ops.extend(
        (!update.is_empty())
            .then_some([Op::Update; 6])
            .into_iter()
            .flatten(),
    );
    ops.extend(
        (!insert.is_empty())
            .then_some([Op::Insert; 3])
            .into_iter()
            .flatten(),
    );
    ops.extend(delete.then_some(Op::Delete));
    let op = if ops.is_empty() {
        *rng.pick(&[Op::Update, Op::Insert, Op::Delete])
    } else {
        *rng.pick(&ops)
    };
    let aliased = op != Op::Insert && rng.percent(30);
    let mut make = Generator {
        rng,
        table,
        read: find(allowed.read),
        params: Vec::new(),
        alias: if aliased { Some("x") } else { None },
    };
    let alias = make
        .alias
        .map_or(String::new(), |alias| format!(" AS {alias}"));
    let name = &table.name;
    let mut used = BTreeSet::new();
    let mut sums = BTreeMap::new();
    let mut last = None;
    let mut filter = |condition: &Option<Expr>| {
        last = condition.as_ref().map(|expr| expr.sql.clone());
        (condition.as_ref()).map_or(String::new(), |expr| format!(" WHERE {}", expr.sql))
    };
    let sql = match op {
        Op::Delete => {
            let condition = make.condition(op == Op::Delete);
            used.extend(condition.iter().flat_map(|expr| expr.columns.clone()));
            format!("DELETE FROM {name}{alias}{}", filter(&condition))
        }
        Op::Update => {
            let mut columns = find(update);
            if columns.is_empty() {
                columns = find(allowed.read);
            }
            let mut assigned = BTreeMap::new();
            for _ in 0..1 + make.rng.below(3) {
                let no = *make.rng.pick(&columns);
                // A value that is replaced would leave its parameters behind.
                assigned.entry(no).or_insert_with(|| make.assigned(no));
            }
            let condition = make.condition(op == Op::Delete);
            used.extend(condition.iter().flat_map(|expr| expr.columns.clone()));
            for (&no, value) in &assigned {
                let whole = kind(table.columns[usize::from(no.0)].ty) == Kind::Whole;
                let amount = value
                    .sum
                    .as_ref()
                    .filter(|_| whole)
                    .and_then(|(sign, sides)| {
                        let (left, right) = &**sides;
                        if left.column == Some(no) {
                            Some(right)
                        } else if *sign == '+' && right.column == Some(no) {
                            Some(left)
                        } else {
                            None
                        }
                    });
                match amount.filter(|amount| amount.is_signed) {
                    Some(amount) => {
                        used.extend(amount.columns.iter().copied());
                        let is_number = amount.sql.chars().all(|c| "0123456789 -*".contains(c));
                        sums.insert(no, is_number);
                    }
                    None => used.extend(value.columns.iter().copied()),
                }
            }
            let mut set = Vec::new();
            for (no, value) in assigned {
                set.push(format!("{} = {}", make.name(no), value.sql));
            }
            format!(
                "UPDATE {name}{alias} SET {}{}",
                set.join(", "),
                filter(&condition)
            )
        }
        Op::Insert => {
            let mut columns = find(insert);
            if columns.is_empty() {
                columns = find(allowed.read);
            }
            // Only sometimes without something that is necessary.
            columns.retain(|no| {
                let column = &table.columns[usize::from(no.0)];
                let needed = !column.nullable && !defaults().contains_key(&(allowed.table, *no));
                !make.rng.percent(if needed { 1 } else { 30 })
            });
            if columns.is_empty() {
                columns = table.key.clone();
            }
            if make.rng.percent(30) {
                columns.reverse();
            }
            let list: Vec<_> = columns.iter().map(|no| make.name(*no)).collect();
            let list = if make.rng.percent(5) {
                String::new()
            } else {
                format!(" ({})", list.join(", "))
            };
            if make.rng.percent(60) {
                let none = Vec::new();
                let read = std::mem::replace(&mut make.read, none);
                let space = make.rng.pick(&SPACES).to_string();
                let rows: Vec<_> = (0..1 + make.rng.below(3))
                    .map(|_| {
                        let row = columns.iter().map(|&no| make.inserted(no, &space));
                        format!("({})", row.collect::<Vec<_>>().join(", "))
                    })
                    .collect();
                make.read = read;
                format!("INSERT INTO {name}{list} VALUES {}", rows.join(", "))
            } else {
                let space = make.rng.pick(&SPACES).to_string();
                let row: Vec<_> = (columns.iter())
                    .map(|&no| make.selected(no, &space))
                    .collect();
                let condition = make.condition(op == Op::Delete);
                let mut sql = format!(
                    "INSERT INTO {name}{list} SELECT {} FROM {name}{}",
                    row.join(", "),
                    filter(&condition)
                );
                if make.rng.percent(20) {
                    let key: Vec<_> = table.key.iter().map(|no| make.name(*no)).collect();
                    sql += &format!(" ORDER BY {} DESC LIMIT 2", key.join(" DESC, "));
                }
                sql
            }
        }
    };
    let params = make.params;
    used.retain(|no| !table.key.contains(no));
    sums.retain(|no, _| !used.contains(no));
    Statement {
        sql,
        condition: last,
        params,
        op,
        table: allowed.table,
        used,
        sums,
    }
}

/// A query with random expressions about what an app reads. Its rows can come in any order.
///
/// It has no sums, because whether one of them is too large can depend on the order.
pub fn random_query(
    rng: &mut Rng,
    schema: &Schema,
    rights: &Rights,
) -> (String, Vec<(ColumnType, Value)>, TableNo) {
    let allowed = *rng.pick(rights.tables);
    let table = schema.table(allowed.table).unwrap();
    let all = (0..).map(ColumnNo).zip(&table.columns);
    let read = all.filter(|(_, column)| allowed.read.contains(&column.name.as_str()));
    let mut make = Generator {
        rng,
        table,
        read: read.map(|(no, _)| no).collect(),
        params: Vec::new(),
        alias: Some("x"),
    };
    let kinds = [(); 2].map(|()| *make.rng.pick(&KINDS));
    let [a, b] = kinds.map(|kind| make.expr(kind, 2).sql);
    let name = &table.name;
    let filter = |make: &mut Generator| {
        let condition = make.condition(false);
        condition.map_or(String::new(), |expr| format!(" WHERE {}", expr.sql))
    };
    let key: Vec<_> = (table.key.iter())
        .map(|no| format!("x.\"{}\"", table.columns[usize::from(no.0)].name))
        .collect();
    let key = key.join(", ");
    let sql = match make.rng.below(6) {
        0 => {
            let filter = filter(&mut make);
            format!("SELECT {key}, {a}, {b} FROM {name} AS x{filter}")
        }
        1 => {
            let filter = filter(&mut make);
            format!("SELECT {a}, count(*), count({b}) FROM {name} AS x{filter} GROUP BY {a}")
        }
        2 => {
            let filter = filter(&mut make);
            format!("SELECT count(*), min({a}), max({b}) FROM {name} AS x{filter}")
        }
        3 => {
            let (filter, limit) = (filter(&mut make), 1 + make.rng.below(3));
            format!("SELECT {key}, {a}, {b} FROM {name} AS x{filter} ORDER BY {key} LIMIT {limit}")
        }
        4 => {
            let (filter, on) = (filter(&mut make), make.expr(Kind::Bool, 1).sql);
            format!(
                "SELECT {key}, {a}, y.space, {b} FROM {name} AS x LEFT JOIN {name} AS y ON x.space = y.space AND {on}{filter}"
            )
        }
        _ => {
            let filter = filter(&mut make);
            format!("SELECT DISTINCT {a}, {b} FROM {name} AS x{filter}")
        }
    };
    (sql, make.params, allowed.table)
}

impl Generator<'_> {
    /// One value of a new row in `VALUES`.
    fn inserted(&mut self, no: ColumnNo, space: &str) -> String {
        if no == ColumnNo(0) && self.rng.percent(97) {
            return space.into();
        }
        let ty = self.table.columns[usize::from(no.0)].ty;
        if self.table.key.contains(&no) && self.rng.percent(95) {
            return match ty {
                ColumnType::Text { .. } => self.rng.pick(&["'a'", "'c'", "'d'", "'e'"]).to_string(),
                _ => self.rng.below(12).to_string(),
            };
        }
        self.expr(kind(ty), 1).sql
    }

    /// One column of the query of an `INSERT`.
    fn selected(&mut self, no: ColumnNo, space: &str) -> String {
        if no == ColumnNo(0) && self.rng.percent(80) {
            return space.into();
        }
        let ty = self.table.columns[usize::from(no.0)].ty;
        if self.table.key.contains(&no) && self.rng.percent(95) {
            let name = self.name(no);
            return match ty {
                ColumnType::Text { .. } => format!("{name} || 'n'"),
                _ => format!("{name} + {}", 1 + self.rng.below(9)),
            };
        }
        if self.read.contains(&no) && self.rng.percent(50) {
            return self.name(no);
        }
        // fdb guesses a type for a value that a query only returns, such as a text for `$1`, and
        // converts the value to it. The query of the store converts it to the type of the column
        // at once, so that the exact value arrives.
        let name = match ty {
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
        format!("CAST({} AS {name})", self.expr(kind(ty), 2).sql)
    }
}

/// What happened in all runs.
#[derive(Debug, Default)]
pub struct Counts {
    pub statements: u64,
    happened: BTreeMap<&'static str, u64>,
}

const NAMES: [&str; 27] = [
    "UPDATE saved",
    "DELETE saved",
    "INSERT saved",
    "nothing to change",
    "several statements at once",
    "with a sum",
    "refused at installation",
    "conflict",
    "rejected: for the value of a column",
    "computing failed",
    "only the store refused: no role",
    "only the store refused: several spaces",
    "only the store refused: too long",
    "only the store refused: deletes own row",
    "only the store refused: hidden columns",
    "only fdb refused: unique for a moment",
    "only fdb refused: for a row that does not match",
    "only fdb refused: several statements",
    "another NaN than in fdb",
    "files compared around a preview",
    "other device: column used, refused",
    "other device: column not used, applied",
    "other device: column not used, other problem",
    "other device: column of a sum, applied",
    "other device: column of a sum was NULL, refused",
    "other device: amount of a sum too large, refused",
    "errors of both",
];

/// These happen about once in 100,000 statements, so a run without them says nothing.
const VERY_RARE: [&str; 5] = [
    "only the store refused: hidden columns",
    "only fdb refused: for a row that does not match",
    "only fdb refused: several statements",
    "another NaN than in fdb",
    "other device: amount of a sum too large, refused",
];

impl Counts {
    fn add(&mut self, name: &'static str) {
        assert!(NAMES.contains(&name), "{name}");
        *self.happened.entry(name).or_default() += 1;
    }

    pub fn all(&self) -> Vec<(&'static str, u64)> {
        let count = |name| (name, self.happened.get(name).copied().unwrap_or(0));
        NAMES.into_iter().map(count).collect()
    }

    pub fn too_rare(&self) -> Vec<&'static str> {
        (self.all().into_iter())
            .filter(|(name, _)| !VERY_RARE.contains(name))
            .filter(|(_, count)| *count < self.statements / 50_000)
            .map(|(name, _)| name)
            .collect()
    }
}

/// A database in which fdb runs the original statements.
struct Original {
    app: SqlSession,
    host: SqlSession,
    /// Writes rows without a user.
    store: FdbStore,
}

impl Original {
    fn open(path: &std::path::Path, schema: &Schema) -> Result<Self> {
        let store = raw(path, schema)?;
        let db = Arc::clone(store.db());
        let mut app = SqlSession::new(Arc::clone(&db));
        app.set_user(Some("app_1")).map_err(text)?;
        Ok(Self {
            app,
            host: SqlSession::new(db),
            store,
        })
    }

    fn write(&self, changes: &[RowChange]) -> Result {
        let mut tx = self.store.space(1);
        tx.write(changes, &Records::default()).map_err(text)
    }

    /// Run all statements in one transaction, and keep the result only if `keep`.
    fn run(&mut self, statements: &[Statement], keep: bool) -> fdb::Result<()> {
        self.app.execute("BEGIN")?;
        let mut result = Ok(());
        for statement in statements {
            let params: Vec<_> = statement
                .params
                .iter()
                .map(|(_, value)| to_fdb(value))
                .collect();
            result = (self.app.execute_params(&statement.sql, &params)).map(|_| ());
            if result.is_err() {
                break;
            }
        }
        let end = if keep && result.is_ok() {
            "COMMIT"
        } else {
            "ROLLBACK"
        };
        self.app.execute(end)?;
        result
    }

    fn rows(&mut self, schema: &Schema) -> Result<Tables> {
        let mut tables = Tables::new();
        for (no, table) in schema.tables() {
            let sql = format!("SELECT * FROM {}", table.name);
            let SqlResult::Query { rows, .. } = self.host.execute(&sql).map_err(text)? else {
                return Err("not a query".into());
            };
            let mut found = BTreeMap::new();
            for row in rows {
                let row = row_from_fdb(row).map_err(text)?;
                found.insert(table.key_of(&row), row);
            }
            tables.insert(no, found);
        }
        Ok(tables)
    }
}

fn raw(path: &std::path::Path, schema: &Schema) -> Result<FdbStore> {
    let config = DbConfig {
        sync_on_commit: false,
        ..DbConfig::default()
    };
    let db = Arc::new(Database::open(path, config).map_err(text)?);
    FdbStore::open_with_defaults(db, schema.clone(), &defaults()).map_err(text)
}

fn copy_files(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_files(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn files(path: &std::path::Path) -> std::io::Result<Vec<(std::path::PathBuf, Vec<u8>)>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else {
            found.push((path.clone(), std::fs::read(path)?));
        }
    }
    found.sort();
    Ok(found)
}

/// Rows to begin with, as other devices could have left them.
fn first_rows(rng: &mut Rng, schema: &Schema) -> Tables {
    let mut rows = Reference::new(schema);
    for _ in 0..2_000 {
        if rows.tables().values().all(|rows| rows.len() >= 9) {
            break;
        }
        let change = random_change(rng, schema, &rows.tables().clone());
        let _ = rows.apply(&change);
    }
    rows.tables().clone()
}

/// A statement that was saved alone, with the rows before it and what it did.
struct Saved {
    statement: Statement,
    before: Tables,
    effect: Vec<RowChange>,
}

/// 40 batches of one app, each with one to three statements.
pub fn run(schema: &Schema, seed: u64, counts: &mut Counts) -> Result {
    let mut rng = Rng::new(seed);
    let rng = &mut rng;
    let rights = if rng.percent(50) {
        RIGHTS[0]
    } else {
        *rng.pick(&RIGHTS)
    };
    let (dir, copy) = (TempDir::new(), TempDir::new());
    {
        let store = open(dir.path(), schema, ByteLimits::LARGE)?;
        for space in SPACES {
            store
                .create_test_space(space, TestSpace::at(&OTHER, &ME))
                .map_err(text)?;
            let role = Some(Role::Writer);
            store.pretend_role(space, ME.person(), role).map_err(text)?;
        }
        store
            .install(id(0), &rights.grant(schema), &[])
            .map_err(text)?;
        let queries = observer_queries(schema);
        let all = RIGHTS[0].grant(schema);
        store.install(OBSERVER, &all, &queries).map_err(text)?;
    }
    let mut rows = first_rows(rng, schema);
    {
        let store = raw(dir.path(), schema)?;
        let nothing = Reference::new(schema);
        let new = difference(nothing.tables(), &rows);
        let mut tx = store.space(1);
        tx.write(&new, &Records::default()).map_err(text)?;
    }
    copy_files(dir.path(), copy.path()).map_err(text)?;

    let store = open(dir.path(), schema, ByteLimits::LARGE)?;
    let mut original = Original::open(copy.path(), schema)?;
    let observer = store
        .open_app(OBSERVER, &observer_queries(schema))
        .map_err(text)?;
    let mut saved = Vec::new();
    for number in 1..=40 {
        let count = *rng.pick(&[1, 1, 1, 1, 2, 3]);
        let statements: Vec<_> = (0..count)
            .map(|_| random_statement(rng, schema, &rights))
            .collect();
        counts.statements += count;
        let step = Step {
            schema,
            rights: &rights,
            statements: &statements,
            rows: &rows,
        };
        let context = |err| {
            let list = statements
                .iter()
                .map(|statement| format!("{}\n    {:?}", statement.sql, statement.params));
            let list = list.collect::<Vec<_>>().join("\n");
            format!("{err}\nafter batch {number}:\n{list}\nwith {rights:?}")
        };
        let after = step
            .run(rng, &store, dir.path(), &mut original, number, counts)
            .map_err(context)?;
        let Some(after) = after else {
            // The two databases are different from now on.
            break;
        };
        let found = observe(schema, &observer)?;
        expect("rows", &found, &after).map_err(context)?;
        let effect = difference(&rows, &after);
        if let ([statement], false) = (&statements[..], effect.is_empty()) {
            saved.push(Saved {
                statement: statement.clone(),
                before: rows,
                effect,
            });
        }
        rows = after;
    }
    drop((observer, store));

    let store = raw(dir.path(), schema)?;
    let mut outbox = Vec::new();
    for space in SPACES {
        outbox.push(store.space(space).outbox().map_err(text)?);
    }
    let mut next = [0, 0];
    for saved in saved {
        let space = &saved.effect[0].key.0[0];
        let position = SPACES
            .iter()
            .position(|other| *space == Value::UInt64(*other));
        let position = position.ok_or("a space that does not exist")?;
        let entries = &outbox[position][next[position]..];
        let is_it = |state: &OutboxState| *state == OutboxState::Applied(saved.effect.clone());
        let found = entries.iter().position(|entry| is_it(&entry.state));
        let found = found.ok_or("a change is not in the outbox")?;
        next[position] += found + 1;
        let change = entries[found]
            .payload
            .as_change()
            .expect("statement outbox entry is a data change");
        other_device(rng, schema, &saved, change, counts)
            .map_err(|err| format!("{err}\n{}", saved.statement.sql))?;
    }
    Ok(())
}

/// Apply the change where one column of one row is different.
fn other_device(
    rng: &mut Rng,
    schema: &Schema,
    saved: &Saved,
    change: &Change,
    counts: &mut Counts,
) -> Result {
    let statement = &saved.statement;
    if statement.op == Op::Insert {
        return Ok(());
    }
    let table = schema.table(statement.table).unwrap();
    for _ in 0..3 {
        let number = rng.below(change.steps().len());
        let step = &change.steps()[number];
        let sums: Vec<_> = statement.sums.keys().copied().collect();
        let no = if !sums.is_empty() && rng.percent(60) {
            *rng.pick(&sums)
        } else {
            ColumnNo(rng.below(table.columns.len()) as u16)
        };
        if table.key.contains(&no) {
            continue;
        }
        let mut before = saved.before.clone();
        let row = before.get_mut(&statement.table).unwrap().get_mut(&step.key);
        let value = &mut row.ok_or("a step for a row that did not exist")?[usize::from(no.0)];
        let column = &table.columns[usize::from(no.0)];
        let other = if column.nullable && rng.percent(20) {
            Value::Null
        } else {
            value_of(rng, column.ty)
        };
        let sum = statement.sums.get(&no);
        // The sum of `NULL` and a number is `NULL`. The device then expects the `NULL`.
        let was_null = sum.is_some() && *value == Value::Null;
        if other == *value || (was_null && sum == Some(&false)) {
            continue;
        }
        let too_far = sum.is_some() && is_too_far(saved, &step.key, no);
        let used = was_null || too_far || statement.used.contains(&no);
        *value = other;
        let result = Reference::with_rows(schema, before).apply(change);
        let refused = result
            == Err(Reason::Step {
                step: number,
                problem: Problem::NotExpected(no),
            });
        if refused != used {
            return Err(format!(
                "'{}' of step {number} is different: {result:?}, used: {:?}\n{change:#?}",
                column.name, statement.used
            ));
        }
        counts.add(match result {
            _ if was_null => "other device: column of a sum was NULL, refused",
            _ if too_far => "other device: amount of a sum too large, refused",
            _ if refused => "other device: column used, refused",
            Ok(()) if sum.is_some() => "other device: column of a sum, applied",
            Ok(()) => "other device: column not used, applied",
            Err(_) => "other device: column not used, other problem",
        });
    }
    Ok(())
}

/// Whether a number grew by more than an amount to add can be. Only subtracting the smallest number
/// does that. The change then contains the result, which is right only for this old value.
fn is_too_far(saved: &Saved, key: &Key, no: ColumnNo) -> bool {
    let table = saved.statement.table;
    let mut effect = saved.effect.iter();
    let Some(change) = effect.find(|change| change.table == table && change.key == *key) else {
        return false;
    };
    let number = |row: &Option<Row>| match row.as_ref()?[usize::from(no.0)] {
        Value::Int32(number) => Some(i128::from(number)),
        Value::Int64(number) => Some(i128::from(number)),
        Value::UInt64(number) => Some(i128::from(number)),
        _ => None,
    };
    let (old, new) = (number(&change.old), number(&change.new));
    old.zip(new)
        .is_some_and(|(old, new)| i64::try_from(new - old).is_err())
}

struct Step<'a> {
    schema: &'a Schema,
    rights: &'a Rights,
    statements: &'a [Statement],
    rows: &'a Tables,
}

/// How the store has answered.
enum Outcome {
    Saved,
    /// fdb must fail too.
    Refused(&'static str),
    /// The store is stricter here.
    Stricter(&'static str),
}

impl Step<'_> {
    /// Returns the rows afterwards, or `None` if fdb has not done what the store did.
    fn run(
        &self,
        rng: &mut Rng,
        store: &frt_store::store::Store,
        path: &std::path::Path,
        original: &mut Original,
        number: u64,
        counts: &mut Counts,
    ) -> Result<Option<Tables>> {
        let registered: Vec<_> = (self.statements.iter())
            .map(|statement| Query {
                sql: statement.sql.clone(),
                params: statement.params.iter().map(|(ty, _)| *ty).collect(),
            })
            .collect();
        let package = Package {
            queries: &[],
            statements: &registered,
            ..Package::default()
        };
        let (outcome, reason) = match store.open_app(id(0), package) {
            Err(Error::Statement { reason, .. }) => {
                (Outcome::Refused("refused at installation"), reason)
            }
            Err(err) => return Err(text(err)),
            Ok(app) => {
                let steps = self.statements.iter().enumerate().map(|(position, from)| {
                    let params = from.params.iter().map(|(_, value)| value.clone());
                    BatchStep::Sql {
                        statement: position,
                        params: params.collect(),
                    }
                });
                let batch = ChangeBatch {
                    steps: steps.collect(),
                };
                let compare = rng.percent(5);
                let before = compare.then(|| files(path)).transpose().map_err(text)?;
                let preview = app.preview(batch.clone()).and_then(|answer| answer.wait());
                if let Some(before) = before {
                    counts.add("files compared around a preview");
                    if files(path).map_err(text)? != before {
                        return Err("a preview has changed the files".into());
                    }
                }
                let answer = app
                    .submit(5, number, batch)
                    .and_then(|answer| answer.wait());
                self.check_preview(&preview, &answer)?;
                let reason = format!("{answer:?}");
                let outcome = outcome(answer)?;
                if let (Outcome::Saved, Ok(Previewed::Changes(changes))) = (&outcome, preview) {
                    // Compared again with what fdb has done.
                    let effect = self.expected_preview(&changes, original, counts)?;
                    return Ok(effect);
                }
                (outcome, reason)
            }
        };
        let fdb = original.run(self.statements, true);
        let effect = if fdb.is_ok() {
            let after = original.rows(self.schema)?;
            // Only one of them has done it.
            original.write(&difference(&after, self.rows))?;
            difference(self.rows, &after)
        } else {
            Vec::new()
        };
        match (outcome, fdb) {
            (Outcome::Saved, _) => return Err("saved, but the preview was no list".into()),
            (Outcome::Refused(name), Err(_)) => {
                counts.add(name);
                counts.add("errors of both");
            }
            (Outcome::Stricter(_), Err(_)) => counts.add("errors of both"),
            (Outcome::Stricter(name), Ok(())) => {
                if !self.is_stricter(name, &effect) {
                    return Err(format!("no reason for '{name}': {reason}"));
                }
                counts.add(name);
            }
            (Outcome::Refused(name), Ok(())) => {
                return Err(format!("only the store refused, {name}: {reason}"));
            }
        }
        Ok(Some(self.rows.clone()))
    }

    /// Whether the store had to refuse what fdb has done.
    fn is_stricter(&self, name: &str, effect: &[RowChange]) -> bool {
        let is_alone = self.statements.len() == 1;
        let spaces: BTreeSet<_> = (effect.iter())
            .map(|change| match change.key.0[0] {
                Value::UInt64(space) => space,
                _ => 0,
            })
            .collect();
        let is_too_long = |change: &RowChange| {
            let columns = &self.schema.table(change.table).unwrap().columns;
            let row = change.new.iter().flatten();
            columns
                .iter()
                .zip(row)
                .any(|(column, value)| match (column.ty, value) {
                    (ColumnType::Text { max_bytes }, Value::Text(text)) => {
                        text.len() > max_bytes as usize
                    }
                    (ColumnType::Bytes { max_bytes }, Value::Bytes(bytes)) => {
                        bytes.len() > max_bytes as usize
                    }
                    _ => false,
                })
        };
        // Of several statements, a later one can undo what an earlier one has done.
        match name {
            "only the store refused: no role" => {
                !is_alone || spaces.iter().any(|space| !SPACES.contains(space))
            }
            "only the store refused: several spaces" => !is_alone || spaces.len() > 1,
            "only the store refused: too long" => !is_alone || effect.iter().any(is_too_long),
            "only the store refused: deletes own row" => !is_alone,
            "only the store refused: hidden columns" => {
                !is_alone
                    && self.rights.tables.iter().any(|rights| {
                        let table = self.schema.table(rights.table).unwrap();
                        rights.read.len() < table.columns.len()
                    })
            }
            _ => false,
        }
    }

    /// The same for these rows only. fdb looks at every part of the condition of an `UPDATE`, also
    /// if another part has already ruled out the row. A query can leave them out, and then does not
    /// fail because of them.
    fn for_rows(
        &self,
        statement: &Statement,
        changes: &[frt_store::batch::ChangedRow],
    ) -> Option<Statement> {
        let condition = statement.condition.as_ref()?;
        let start = statement.sql.strip_suffix(condition.as_str())?;
        let table = self.schema.table(statement.table).unwrap();
        let mut params = statement.params.clone();
        let mut rows = vec!["FALSE".to_string()];
        for change in changes {
            let mut parts = Vec::new();
            for (no, value) in table.key.iter().zip(&change.key.0) {
                let column = &table.columns[usize::from(no.0)];
                params.push((column.ty, value.clone()));
                parts.push(format!("\"{}\" = ${}", column.name, params.len()));
            }
            rows.push(format!("({})", parts.join(" AND ")));
        }
        Some(Statement {
            sql: format!("{start}{}", rows.join(" OR ")),
            params,
            ..statement.clone()
        })
    }

    fn expected_preview(
        &self,
        changes: &[frt_store::batch::ChangedRow],
        original: &mut Original,
        counts: &mut Counts,
    ) -> Result<Option<Tables>> {
        match original.run(self.statements, true) {
            Ok(()) => {}
            // fdb looks at unique values after each row, and the store only at the end.
            Err(fdb::Error::UniqueViolation { .. }) => {
                counts.add("only fdb refused: unique for a moment");
                return Ok(None);
            }
            Err(err) => {
                let [statement] = self.statements else {
                    let mut filters = self.statements.iter().map(|from| &from.condition);
                    if filters.all(|condition| condition.is_none()) {
                        return Err(format!("only fdb refused: {err}"));
                    }
                    counts.add("only fdb refused: several statements");
                    return Ok(None);
                };
                let statement = match self.for_rows(statement, changes) {
                    Some(for_rows) if statement.op != Op::Insert => for_rows,
                    _ => return Err(format!("only fdb refused: {err}")),
                };
                if let Err(err) = original.run(&[statement], true) {
                    return Err(format!("fdb also refused it for these rows: {err}"));
                }
                counts.add("only fdb refused: for a row that does not match");
            }
        }
        let after = original.rows(self.schema)?;
        let expected: Vec<_> = (difference(self.rows, &after).into_iter())
            .map(|change| {
                let table = self.schema.table(change.table).unwrap();
                let read = self
                    .rights
                    .tables
                    .iter()
                    .find(|rights| rights.table == change.table);
                let read = read.map_or(&[][..], |rights| rights.read);
                let visible = |row: Option<Vec<Value>>| {
                    row.map(|row| {
                        (table.columns.iter().zip(row))
                            .filter(|(column, _)| read.contains(&column.name.as_str()))
                            .map(|(_, value)| value)
                            .collect()
                    })
                };
                frt_store::batch::ChangedRow {
                    table: table.name.clone(),
                    key: change.key,
                    old: visible(change.old),
                    new: visible(change.new),
                }
            })
            .collect();
        if *changes != expected[..] && same_but_nan(changes) == same_but_nan(&expected) {
            counts.add("another NaN than in fdb");
            return Ok(None);
        }
        expect("preview", &changes.to_vec(), &expected)?;
        if expected.is_empty() {
            counts.add("nothing to change");
        } else if let [statement] = self.statements {
            counts.add(match statement.op {
                Op::Insert => "INSERT saved",
                Op::Update => "UPDATE saved",
                Op::Delete => "DELETE saved",
            });
            if !statement.sums.is_empty() {
                counts.add("with a sum");
            }
        } else {
            counts.add("several statements at once");
        }
        Ok(Some(after))
    }

    /// The same batch must do what its preview says.
    fn check_preview(
        &self,
        preview: &std::result::Result<Previewed, Answer>,
        answer: &std::result::Result<Submitted, Answer>,
    ) -> Result {
        let same = match (preview, answer) {
            (Ok(Previewed::Changes(_)), Ok(Submitted::Committed { .. })) => true,
            (Ok(Previewed::Conflict(a)), Ok(Submitted::Conflict(b))) => a == b,
            (Ok(Previewed::Rejected(a)), Ok(Submitted::Rejected(b))) => a == b,
            (Err(a), Err(b)) => a == b,
            _ => false,
        };
        if !same {
            return Err(format!("preview {preview:#?}\nbut then {answer:#?}"));
        }
        Ok(())
    }
}

/// If a calculation gets several NaN, any of them can be the result. An `UPDATE` and a query in fdb
/// do not always agree on it. Other devices get the value itself, and not the calculation.
fn same_but_nan(changes: &[frt_store::batch::ChangedRow]) -> Vec<frt_store::batch::ChangedRow> {
    let mut changes = changes.to_vec();
    for change in &mut changes {
        for value in change.old.iter_mut().chain(&mut change.new).flatten() {
            match value {
                Value::Float32(number) if number.is_nan() => *number = f32::NAN,
                Value::Float64(number) if number.is_nan() => *number = f64::NAN,
                _ => {}
            }
        }
    }
    changes.retain(|change| change.old != change.new);
    changes
}

fn outcome(answer: std::result::Result<Submitted, Answer>) -> Result<Outcome> {
    Ok(match answer {
        Ok(Submitted::Committed { .. }) => Outcome::Saved,
        Ok(Submitted::Conflict(conflict)) => match conflict.kind {
            ConflictKind::Exists { .. } | ConflictKind::Taken { .. } => {
                Outcome::Refused("conflict")
            }
            // The store has just read these rows.
            other => return Err(format!("a conflict with itself: {other:?}")),
        },
        Ok(Submitted::Rejected(reject)) => match reject {
            Reject::Denied => Outcome::Stricter("only the store refused: no role"),
            Reject::NullNotAllowed { .. } => {
                Outcome::Refused("rejected: for the value of a column")
            }
            Reject::TooLong { .. } => Outcome::Stricter("only the store refused: too long"),
            Reject::OtherSpace { .. } => {
                Outcome::Stricter("only the store refused: several spaces")
            }
            Reject::DeletesOwnRow { .. } => {
                Outcome::Stricter("only the store refused: deletes own row")
            }
            Reject::HiddenColumns { .. } => {
                Outcome::Stricter("only the store refused: hidden columns")
            }
            other => return Err(format!("rejected: {other:?}")),
        },
        Err(Answer::Invalid) => Outcome::Refused("computing failed"),
        Err(other) => return Err(format!("no answer: {other:?}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables;

    /// Only a few, because each run creates two databases. The program does the rest.
    #[test]
    fn statements_do_the_same_as_in_fdb() {
        let schema = tables::schema().with_row_limit(1 << 20);
        let mut counts = Counts::default();
        for seed in 0..6 {
            run(&schema, seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert!(counts.happened["UPDATE saved"] > 10, "{counts:?}");
    }
}
