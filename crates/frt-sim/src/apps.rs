//! Random calls of several apps, compared with a simple version of rights, roles and limits.
//!
//! The simple version works on copies of all rows. It decides everything with loops over them, and
//! shares only the types with `frt-store`.
//!
//! Meanwhile, the apps also ask for indexes, and the store cleans its files after pauses that are
//! hardly longer than a batch. None of this may change an answer or a row.
//!
//! Each app also [follows](crate::followed) live queries. It must always have the rows that the
//! simple version finds, and may only notice what concerns it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use fdb::{Database, DbConfig, SqlSession};
use frt_store::answer::Answer;
use frt_store::app::{App, Package, Query};
use frt_store::batch::{
    BatchStep, ChangeBatch, ChangedRow, Conflict, ConflictKind, CurrentRow, Previewed, Reject,
    RowStep, Submitted,
};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::index::Index;
use frt_store::limits::Rate;
use frt_store::own::{Identity, Role, TestSpace};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::apply::{Problem, Reason};
use frt_sync::change::{Change, Op, Step};
use frt_sync::errors::Error;
use frt_sync::governance::DeviceRecord;
use frt_sync::ordered::{Member, OrderSigRecord, decode_order_sig};
use frt_sync::schema::{ColumnNo, IndexNo, Schema, Table, TableNo};
use frt_sync::tx::{Records, RowChange, Tx};
use frt_sync::tx_fdb::{Defaults, FdbStore, Point, row_from_fdb};
use frt_sync::tx_mem::MemTx;
use frt_sync::value::{Key, Row, Value};

use crate::crash_copy::crash_copy;
use crate::device::{Content, content, expect};
use crate::followed::{self, Follower};
use crate::live_link::PATIENCE;
use crate::reference::{Reference, Tables};
use crate::rng::Rng;
use crate::run::difference;
use crate::script::random_change;
use crate::shorten::Seeded;
use crate::store::TempDir;
use crate::tables::{LISTS, SAMPLES, TASKS};

type Result<T = ()> = std::result::Result<T, String>;

pub static ME: LazyLock<Identity> = LazyLock::new(|| Identity::for_tests(1));
pub static OTHER: LazyLock<Identity> = LazyLock::new(|| Identity::for_tests(3));
pub const SPACES: [u64; 2] = [1, 2];
/// Sees all rows and never writes.
pub const OBSERVER: AppId = AppId(1_000);

pub fn defaults() -> Defaults {
    Defaults::from([
        ((TASKS, ColumnNo(4)), Value::Bool(false)),
        ((TASKS, ColumnNo(5)), Value::Int64(1)),
        ((SAMPLES, ColumnNo(3)), Value::Int32(1)),
        ((SAMPLES, ColumnNo(4)), Value::Int64(0)),
    ])
}

/// The same condition as SQL and as a function.
pub type Condition = (&'static str, fn(&Row) -> bool);

/// Rights to one table, for fdb and for the simple version.
#[derive(Debug, Clone, Copy)]
pub struct TableRights {
    pub table: TableNo,
    pub read: &'static [&'static str],
    pub insert: &'static [&'static str],
    pub update: &'static [&'static str],
    pub delete: bool,
    pub condition: Option<Condition>,
}

#[derive(Debug, Clone, Copy)]
pub struct Rights {
    pub space: Option<u64>,
    pub tables: &'static [TableRights],
}

const LIST: &[&str] = &["space", "id", "name"];
const TASK: &[&str] = &["space", "id", "list", "title", "done", "votes", "note"];
const SAMPLE: &[&str] = &[
    "space", "code", "flag", "small", "large", "positive", "single", "double", "time", "text",
    "bytes",
];

/// The kinds of rights that an app can have.
pub const RIGHTS: [Rights; 6] = [
    // Everything.
    Rights {
        space: None,
        tables: &[
            TableRights {
                table: LISTS,
                read: LIST,
                insert: LIST,
                update: &["name"],
                delete: true,
                condition: None,
            },
            TableRights {
                table: TASKS,
                read: TASK,
                insert: TASK,
                update: &["list", "title", "done", "votes", "note"],
                delete: true,
                condition: None,
            },
            TableRights {
                table: SAMPLES,
                read: SAMPLE,
                insert: SAMPLE,
                update: &[
                    "flag", "small", "large", "positive", "single", "double", "time", "text",
                    "bytes",
                ],
                delete: true,
                condition: None,
            },
        ],
    },
    // Some columns and rows of one space. The condition uses a column that the app can read but not
    // write.
    Rights {
        space: Some(1),
        tables: &[TableRights {
            table: TASKS,
            read: &["space", "id", "title", "votes", "done"],
            insert: &["space", "id", "title", "votes"],
            update: &["title", "votes"],
            delete: true,
            condition: Some(("NOT done", |row| row[4] == Value::Bool(false))),
        }],
    },
    // The condition uses a hidden column, which also belongs to a unique index with visible ones.
    Rights {
        space: None,
        tables: &[
            TableRights {
                table: SAMPLES,
                read: &["space", "code", "flag", "small", "text"],
                insert: &["space", "code", "flag", "small"],
                update: &["flag", "small", "text"],
                delete: true,
                condition: Some(("large IS NULL OR large <= 1", |row| {
                    !matches!(row[4], Value::Int64(2..))
                })),
            },
            TableRights {
                table: LISTS,
                read: LIST,
                insert: &[],
                update: &[],
                delete: false,
                condition: None,
            },
        ],
    },
    // All columns of some rows, so that the app can also replace rows.
    Rights {
        space: None,
        tables: &[TableRights {
            table: TASKS,
            read: TASK,
            insert: TASK,
            update: &["title", "done", "votes"],
            delete: true,
            condition: Some(("votes >= 0 AND title IS NOT NULL", |row| {
                matches!(row[5], Value::Int64(0..)) && row[3] != Value::Null
            })),
        }],
    },
    // New rows would not meet the condition, so the app can never insert.
    Rights {
        space: Some(2),
        tables: &[TableRights {
            table: TASKS,
            read: &["space", "id", "title"],
            insert: &["space", "id", "title"],
            update: &["title"],
            delete: false,
            condition: Some(("votes > 1", |row| matches!(row[5], Value::Int64(2..)))),
        }],
    },
    // Only reading, and only deleting.
    Rights {
        space: None,
        tables: &[
            TableRights {
                table: TASKS,
                read: TASK,
                insert: &[],
                update: &[],
                delete: false,
                condition: None,
            },
            TableRights {
                table: SAMPLES,
                read: &["space", "code"],
                insert: &[],
                update: &[],
                delete: true,
                condition: None,
            },
        ],
    },
];

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).into()).collect()
}

fn column_no(table: &Table, name: &str) -> Option<ColumnNo> {
    for (position, column) in table.columns.iter().enumerate() {
        if column.name == name {
            return Some(ColumnNo(position as u16));
        }
    }
    None
}

impl Rights {
    pub fn grant(&self, schema: &Schema) -> Grant {
        let table = |rights: &TableRights| TableGrant {
            table: schema.table(rights.table).unwrap().name.clone(),
            read: strings(rights.read),
            insert: strings(rights.insert),
            update: strings(rights.update),
            delete: rights.delete,
            condition: rights.condition.map(|(text, _)| text.into()),
        };
        Grant {
            spaces: self.space.map(|space| vec![space]),
            tables: self.tables.iter().map(table).collect(),
            limits: Limits::default(),
        }
    }

    pub fn table(&self, no: TableNo) -> Option<&TableRights> {
        self.tables.iter().find(|rights| rights.table == no)
    }

    /// The columns of a row that the app reads.
    pub fn visible(&self, schema: &Schema, no: TableNo, row: &Row) -> Row {
        let read = self.table(no).map_or(&[][..], |rights| rights.read);
        let columns = &schema.table(no).unwrap().columns;
        (columns.iter().zip(row))
            .filter(|(column, _)| read.contains(&column.name.as_str()))
            .map(|(_, value)| value.clone())
            .collect()
    }

    pub fn sees(&self, no: TableNo, row: &Row) -> bool {
        let Some(rights) = self.table(no) else {
            return false;
        };
        let in_space = match self.space {
            Some(space) => row[0] == Value::UInt64(space),
            None => true,
        };
        in_space && rights.condition.is_none_or(|(_, holds)| holds(row))
    }
}

/// An app in the simple version.
#[derive(Debug, Clone)]
struct ModelApp {
    rights: Rights,
    used: usize,
    /// The numbers that were saved.
    saved: BTreeSet<u64>,
    last: u64,
    indexes: Vec<Index>,
    /// The tables and columns of its queries, which it could read when it was opened.
    queries: Vec<TableRights>,
}

/// Everything that the store must remember.
struct Model<'a> {
    schema: &'a Schema,
    rows: Reference<'a>,
    /// For each space, a device that has made only the changes that were saved.
    spaces: Vec<MemTx<'a>>,
    roles: [Option<Role>; 2],
    apps: Vec<ModelApp>,
    limits: ByteLimits,
    /// An app that leaves something unread loses its views almost at once.
    rests: bool,
}

fn member(schema: &Schema, space: u64) -> Member<'_> {
    Member {
        schema,
        space,
        device: ME.device(),
    }
}

/// What must happen to a batch.
#[derive(Debug, PartialEq)]
enum Fate {
    /// Exactly this change is saved.
    Saved(Change),
    Refused(Submitted),
}

fn rejected(reject: Reject) -> Fate {
    Fate::Refused(Submitted::Rejected(reject))
}

impl Clone for Model<'_> {
    fn clone(&self) -> Self {
        Self {
            schema: self.schema,
            rows: self.rows.clone(),
            spaces: self.spaces.clone(),
            roles: self.roles,
            apps: self.apps.clone(),
            limits: self.limits,
            rests: self.rests,
        }
    }
}

impl Model<'_> {
    fn grant(&self, rights: &Rights) -> Grant {
        let mut grant = rights.grant(self.schema);
        if self.rests {
            grant.limits.unread_ms = 1;
        }
        grant
    }

    /// The names of all indexes that some app wants.
    fn indexes(&self) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for index in self.apps.iter().flat_map(|app| &app.indexes) {
            let mut tables = self.schema.tables();
            let (_, table) = tables.find(|(_, table)| table.name == index.table).unwrap();
            let numbers = index
                .columns
                .iter()
                .map(|name| column_no(table, name).unwrap());
            let numbers: Vec<_> = numbers.map(|no| no.0.to_string()).collect();
            names.insert(format!(
                "frt_index_{}_on_{}",
                numbers.join("_"),
                index.table
            ));
        }
        names
    }

    /// Replace names, and check what does not depend on rows.
    fn translate(&self, rights: &Rights, batch: &[RowStep]) -> std::result::Result<Change, Reject> {
        let mut steps: Vec<Step> = Vec::new();
        for (number, from) in batch.iter().enumerate() {
            steps.push(self.translate_step(rights, &steps, number, from)?);
        }
        let Some(first) = steps.first() else {
            return Err(Reject::Empty);
        };
        for (number, step) in steps.iter().enumerate() {
            if step.key.0[0] != first.key.0[0] {
                return Err(Reject::OtherSpace { step: number });
            }
        }
        if rights
            .space
            .is_some_and(|space| first.key.0[0] != Value::UInt64(space))
        {
            return Err(Reject::Denied);
        }
        Ok(Change::new(self.schema, steps).expect("has the right form"))
    }

    fn translate_step(
        &self,
        rights: &Rights,
        before: &[Step],
        number: usize,
        from: &RowStep,
    ) -> std::result::Result<Step, Reject> {
        let mut found = None;
        for (no, table) in self.schema.tables() {
            if table.name == from.table
                && let Some(rights) = rights.table(no)
            {
                found = Some((no, table, rights));
            }
        }
        let Some((no, table, rights)) = found else {
            return Err(Reject::UnknownTable { step: number });
        };
        let set = from.set.iter().map(|(name, _)| name);
        let add = from.add.iter().map(|(name, _)| name);
        let expect = from.expect.iter().map(|(name, _)| name);
        for name in set.chain(add).chain(expect) {
            if !rights.read.contains(&name.as_str()) {
                let column = name.clone();
                return Err(Reject::UnknownColumn {
                    step: number,
                    column,
                });
            }
        }
        for (position, key) in table.key.iter().enumerate() {
            let column = &table.columns[key.0 as usize];
            let reject = match (&from.key[position], column.name.as_str()) {
                (Value::Null, _) => Reject::NullNotAllowed {
                    step: number,
                    column: column.name.clone(),
                },
                (Value::UInt64(_), "space" | "id") => continue,
                (Value::Text(text), "code") if text.len() <= 4 => continue,
                (Value::Text(_), "code") => Reject::TooLong {
                    step: number,
                    column: column.name.clone(),
                },
                _ => Reject::WrongType {
                    step: number,
                    column: column.name.clone(),
                },
            };
            return Err(reject);
        }
        let may = |names: &[&str], used: Vec<&String>| {
            !names.is_empty() && used.iter().all(|name| names.contains(&name.as_str()))
        };
        let changed = from.set.iter().map(|(name, _)| name);
        let allowed = match from.op {
            Op::Insert => may(rights.insert, changed.collect()),
            Op::Update => {
                let added = from.add.iter().map(|(name, _)| name);
                may(rights.update, changed.chain(added).collect())
            }
            Op::Delete => rights.delete,
        };
        if !allowed {
            return Err(Reject::Denied);
        }
        let key = Key(from.key.clone());
        let deleted = |step: &Step| step.op == Op::Delete && step.table == no && step.key == key;
        if from.op == Op::Insert
            && before.iter().any(deleted)
            && rights.read.len() < table.columns.len()
        {
            return Err(Reject::HiddenColumns { step: number });
        }
        let inserted = |step: &Step| step.op == Op::Insert && step.table == no && step.key == key;
        if from.op == Op::Delete && before.iter().any(inserted) {
            return Err(Reject::DeletesOwnRow { step: number });
        }
        let mut set = Vec::new();
        for (position, column) in table.columns.iter().enumerate() {
            let column_no = ColumnNo(position as u16);
            let given = from.set.iter().find(|(name, _)| *name == column.name);
            let default = defaults().get(&(no, column_no)).cloned();
            match (given, default) {
                (Some((_, value)), _) => set.push((column_no, value.clone())),
                (None, Some(default)) if from.op == Op::Insert => set.push((column_no, default)),
                _ => {}
            }
        }
        let numbered = |name: &String| column_no(table, name).unwrap();
        let mut add: Vec<_> = from
            .add
            .iter()
            .map(|(name, n)| (numbered(name), *n))
            .collect();
        add.sort();
        let mut expect: Vec<_> = (from.expect.iter())
            .map(|(name, value)| (numbered(name), value.clone()))
            .collect();
        expect.sort();
        Ok(Step {
            table: no,
            key,
            op: from.op,
            set,
            add,
            expect,
        })
    }

    fn current(&self, rights: &Rights, no: TableNo, key: &Key) -> CurrentRow {
        let table = self.schema.table(no).unwrap();
        let row = self.rows.tables()[&no].get(key);
        CurrentRow {
            table: table.name.clone(),
            key: key.clone(),
            row: (row.filter(|row| rights.sees(no, row)))
                .map(|row| rights.visible(self.schema, no, row)),
        }
    }

    /// Whether fdb must allow what is different after a change.
    fn may(&self, rights: &Rights, effect: &[RowChange]) -> bool {
        effect.iter().all(|change| {
            let table = self.schema.table(change.table).unwrap();
            let rights_here = rights.table(change.table).unwrap();
            let columns = || (0..).map(ColumnNo).zip(&table.columns);
            match (&change.old, &change.new) {
                (Some(_), None) => rights_here.delete,
                (None, Some(new)) => {
                    rights.sees(change.table, new)
                        && !rights_here.insert.is_empty()
                        && columns().all(|(no, column)| {
                            let default = defaults().get(&(change.table, no)).cloned();
                            rights_here.insert.contains(&column.name.as_str())
                                || new[no.0 as usize] == default.unwrap_or(Value::Null)
                        })
                }
                (Some(old), Some(new)) => {
                    rights.sees(change.table, new)
                        && columns().all(|(no, column)| {
                            rights_here.update.contains(&column.name.as_str())
                                || new[no.0 as usize] == old[no.0 as usize]
                        })
                }
                (None, None) => false,
            }
        })
    }

    /// The row that is not in `effect` and has the values of one that is.
    fn owner(&self, effect: &[RowChange], no: IndexNo) -> Option<(TableNo, Key)> {
        let index = self.schema.index(no).unwrap();
        let values = |row: &Row| -> Vec<Value> {
            index
                .columns
                .iter()
                .map(|no| row[no.0 as usize].clone())
                .collect()
        };
        for change in effect.iter().filter(|change| change.table == index.table) {
            let Some(new) = &change.new else { continue };
            if values(new).contains(&Value::Null) {
                continue;
            }
            for (key, row) in &self.rows.tables()[&index.table] {
                let changed = |other: &RowChange| other.table == index.table && other.key == *key;
                if values(row) == values(new) && !effect.iter().any(changed) {
                    return Some((index.table, key.clone()));
                }
            }
        }
        None
    }

    fn taken(&self, rights: &Rights, no: IndexNo, owner: Option<(TableNo, Key)>) -> Fate {
        let index = self.schema.index(no).unwrap();
        let table = self.schema.table(index.table).unwrap();
        let read = rights.table(index.table).unwrap().read;
        let columns = (index.columns.iter())
            .map(|no| table.columns[no.0 as usize].name.clone())
            .filter(|name| read.contains(&name.as_str()))
            .collect();
        let owner = owner.map(|(table, key)| self.current(rights, table, &key));
        Fate::Refused(Submitted::Conflict(Conflict {
            kind: ConflictKind::Taken { columns },
            rows: owner
                .into_iter()
                .filter(|owner| owner.row.is_some())
                .collect(),
        }))
    }

    fn fate(&self, app: usize, batch: &[RowStep]) -> Fate {
        let app = &self.apps[app];
        let rights = &app.rights;
        let change = match self.translate(rights, batch) {
            Ok(change) => change,
            Err(reject) => return rejected(reject),
        };
        let space = SPACES
            .iter()
            .position(|space| batch[0].key[0] == Value::UInt64(*space));
        let role = space.and_then(|space| self.roles[space]);
        if !matches!(role, Some(Role::Writer | Role::Owner)) {
            return rejected(Reject::Denied);
        }

        // The world as the app sees it, but with complete rows.
        let mut visible = self.rows.tables().clone();
        for (no, rows) in &mut visible {
            rows.retain(|_, row| rights.sees(*no, row));
        }
        let mut after = Reference::with_rows(self.schema, visible.clone());
        match after.apply(&change) {
            Ok(()) => {}
            Err(Reason::UniqueTaken(index)) => {
                let tables = self
                    .schema
                    .tables()
                    .map(|(_, table)| table.clone())
                    .collect();
                let free = Schema::new(tables, vec![]).unwrap();
                let free = free.with_row_limit(self.schema.row_limit());
                let mut after = Reference::with_rows(&free, visible.clone());
                after.apply(&change).unwrap();
                let effect = difference(&visible, after.tables());
                if !self.may(rights, &effect) {
                    return rejected(Reject::Denied);
                }
                return self.taken(rights, index, self.owner(&effect, index));
            }
            Err(Reason::RowsTooLarge { .. }) => return rejected(Reject::TooLarge),
            Err(Reason::OtherSpace { .. }) => unreachable!("checked above"),
            Err(Reason::NotAllowed) => return rejected(Reject::Denied),
            Err(Reason::Step { step, problem }) => {
                let table = self.schema.table(change.steps()[step].table).unwrap();
                let name = |no: ColumnNo| table.columns[no.0 as usize].name.clone();
                let kind = match problem {
                    Problem::RowMissing => ConflictKind::Missing { step },
                    Problem::RowExists => ConflictKind::Exists { step },
                    Problem::NotExpected(no) => ConflictKind::NotExpected {
                        step,
                        column: name(no),
                    },
                    Problem::WrongType(no) => {
                        return rejected(Reject::WrongType {
                            step,
                            column: name(no),
                        });
                    }
                    Problem::TooLong(no) => {
                        return rejected(Reject::TooLong {
                            step,
                            column: name(no),
                        });
                    }
                    Problem::NullNotAllowed(no) => {
                        return rejected(Reject::NullNotAllowed {
                            step,
                            column: name(no),
                        });
                    }
                    Problem::AddToNull(no) => {
                        return rejected(Reject::AddToNull {
                            step,
                            column: name(no),
                        });
                    }
                    Problem::AddOverflow(no) => {
                        return rejected(Reject::AddOverflow {
                            step,
                            column: name(no),
                        });
                    }
                };
                let step = &change.steps()[step];
                let rows = vec![self.current(rights, step.table, &step.key)];
                return Fate::Refused(Submitted::Conflict(Conflict { kind, rows }));
            }
        }
        let effect = difference(&visible, after.tables());
        let (new, old) = self.row_sizes(rights, &effect);
        if effect.len() > 1 && new + old > self.limits.rows {
            return rejected(Reject::TooLarge);
        }
        if !self.may(rights, &effect) {
            return rejected(Reject::Denied);
        }
        for row in &effect {
            if row.old.is_none() && self.rows.tables()[&row.table].contains_key(&row.key) {
                let steps = change.steps();
                let is_it = |step: &Step| step.table == row.table && step.key == row.key;
                let step = steps.iter().position(is_it).unwrap();
                let kind = ConflictKind::Exists { step };
                let rows = vec![self.current(rights, row.table, &row.key)];
                return Fate::Refused(Submitted::Conflict(Conflict { kind, rows }));
            }
        }
        for (no, _) in self.schema.unique() {
            if self.owner(&effect, no).is_some() {
                return self.taken(rights, no, None);
            }
        }
        let (more, less) = self.sizes(rights, &change, &effect);
        let only_deletes = change.steps().iter().all(|step| step.op == Op::Delete);
        if !only_deletes && more > less && app.used + more - less > self.limits.app {
            return rejected(Reject::Full);
        }
        Fate::Saved(change)
    }

    fn previewed(&self, app: usize, batch: &[RowStep]) -> Result<Previewed> {
        let change = match self.fate(app, batch) {
            Fate::Saved(change) => change,
            Fate::Refused(Submitted::Conflict(conflict)) => {
                return Ok(Previewed::Conflict(conflict));
            }
            Fate::Refused(Submitted::Rejected(reject)) => return Ok(Previewed::Rejected(reject)),
            Fate::Refused(Submitted::Committed { .. }) => return Err("no refusal".into()),
        };
        let mut after = self.rows.clone();
        (after.apply(&change)).map_err(|reason| format!("does not apply: {reason:?}"))?;
        let rights = &self.apps[app].rights;
        let effect = difference(self.rows.tables(), after.tables()).into_iter();
        let changes = effect.map(|change| {
            let visible =
                |row: Option<Row>| row.map(|row| rights.visible(self.schema, change.table, &row));
            ChangedRow {
                table: self.schema.table(change.table).unwrap().name.clone(),
                key: change.key,
                old: visible(change.old),
                new: visible(change.new),
            }
        });
        Ok(Previewed::Changes(changes.collect()))
    }

    /// The result of a query of an app, sorted.
    fn found(&self, app: usize, number: usize) -> std::result::Result<Vec<Row>, Answer> {
        let app = &self.apps[app];
        let query = app.queries[number];
        let now = app
            .rights
            .table(query.table)
            .map_or(&[][..], |now| now.read);
        if !query.read.iter().all(|name| now.contains(name)) {
            return Err(Answer::Revoked);
        }
        let table = self.schema.table(query.table).unwrap();
        let columns: Vec<_> = (query.read.iter())
            .map(|name| column_no(table, name).unwrap())
            .collect();
        let rows = self.rows.tables()[&query.table].values();
        let mut found: Vec<Row> = (rows.filter(|row| app.rights.sees(query.table, row)))
            .map(|row| {
                columns
                    .iter()
                    .map(|no| row[no.0 as usize].clone())
                    .collect()
            })
            .collect();
        found.sort();
        Ok(found)
    }

    fn save(&mut self, app: usize, number: u64, change: &Change) -> Result {
        let before = self.rows.tables().clone();
        (self.rows.apply(change)).map_err(|reason| format!("does not apply: {reason:?}"))?;
        let effect = difference(&before, self.rows.tables());
        let (more, less) = self.sizes(&self.apps[app].rights, change, &effect);
        let app = &mut self.apps[app];
        app.used = (app.used + more).saturating_sub(less);
        app.saved.insert(number);
        let Value::UInt64(space) = change.steps()[0].key.0[0] else {
            return Err("the key does not begin with a space".into());
        };
        let position = SPACES.iter().position(|other| *other == space).unwrap();
        let (member, space) = (member(self.schema, space), &mut self.spaces[position]);
        let text = |err: Error| err.to_string();
        let mut computed = (member.compute(space, change).map_err(text)?)
            .map_err(|reason| format!("another device would say {reason:?}"))?;
        // Every change is a signed batch of its own on the home, and stays in the outbox elsewhere.
        (member.sign(space, ME.secret(), &mut computed)).map_err(text)?;
        let saved = space.write(&computed.effect, &computed.records);
        saved.map_err(text)
    }

    /// What a change adds and removes for the limit of an app, which only counts what it sees.
    fn sizes(&self, rights: &Rights, change: &Change, effect: &[RowChange]) -> (usize, usize) {
        let (new, old) = self.row_sizes(rights, effect);
        (change.encode().len() + new, old)
    }

    /// What an app sees of all rows after a change and before it.
    fn row_sizes(&self, rights: &Rights, effect: &[RowChange]) -> (usize, usize) {
        let (mut more, mut less) = (0, 0);
        for row in effect {
            for (values, size) in [(&row.new, &mut more), (&row.old, &mut less)] {
                let Some(values) = values else {
                    continue;
                };
                for value in rights.visible(self.schema, row.table, values) {
                    *size += 8 + match value {
                        Value::Text(text) => text.len(),
                        Value::Bytes(bytes) => bytes.len(),
                        _ => 0,
                    };
                }
            }
        }
        (more, less)
    }
}

/// Up to three indexes that an app may have.
pub fn random_indexes(rng: &mut Rng, schema: &Schema, rights: &Rights) -> Vec<Index> {
    let mut indexes = Vec::new();
    for _ in 0..rng.below(4) {
        let rights = rng.pick(rights.tables);
        let table = schema.table(rights.table).unwrap();
        let mut columns: Vec<&str> = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let name = *rng.pick(rights.read);
            let column = &table.columns[column_no(table, name).unwrap().0 as usize];
            if column.indexable && !columns.contains(&name) {
                columns.push(name);
            }
        }
        if !columns.is_empty() {
            indexes.push(Index::new(&table.name, &columns));
        }
    }
    indexes
}

/// Every table that an app reads, with the columns in the order of its grant.
pub fn queries_of(schema: &Schema, rights: &Rights) -> Vec<Query> {
    let query = |rights: &TableRights| {
        let table = schema.table(rights.table).unwrap();
        let sql = format!("SELECT {} FROM {}", rights.read.join(", "), table.name);
        Query::new(&sql, &[])
    };
    rights.tables.iter().map(query).collect()
}

fn package<'a>(indexes: &'a [Index], queries: &'a [Query], live: &'a [Query]) -> Package<'a> {
    Package {
        indexes,
        queries,
        live,
        ..Package::default()
    }
}

/// A batch that mostly fits to what the app may do.
pub fn random_batch(
    rng: &mut Rng,
    schema: &Schema,
    rows: &Tables,
    rights: &Rights,
) -> Vec<RowStep> {
    // Mostly about rows that the app sees, and sometimes about any.
    let mut rows = rows.clone();
    if rng.percent(60) {
        for (no, rows) in &mut rows {
            rows.retain(|_, row| rights.sees(*no, row));
        }
    }
    let change = loop {
        let change = random_change(rng, schema, &rows);
        let known = |step: &Step| rights.table(step.table).is_some();
        if change.steps().iter().all(known) || rng.percent(5) {
            break change;
        }
    };
    let (hidden, forbidden, spaces) = (rng.percent(5), rng.percent(10), rng.percent(10));
    let space = change.steps()[0].key.0[0].clone();
    let steps = change.steps().iter().map(|step| {
        let table = schema.table(step.table).unwrap();
        let allowed = rights.table(step.table);
        let name = |no: ColumnNo| table.columns[no.0 as usize].name.clone();
        let read = |name: &String| {
            hidden || allowed.is_none_or(|rights| rights.read.contains(&name.as_str()))
        };
        let write = |name: &String| {
            let names = allowed.map(|rights| match step.op {
                Op::Insert => rights.insert,
                _ => rights.update,
            });
            read(name) && (forbidden || names.is_none_or(|names| names.contains(&name.as_str())))
        };
        let mut key = step.key.0.clone();
        if !spaces {
            key[0] = space.clone();
        }
        let set = step
            .set
            .iter()
            .map(|(no, value)| (name(*no), value.clone()));
        let add = step.add.iter().map(|(no, amount)| (name(*no), *amount));
        let expect = step
            .expect
            .iter()
            .map(|(no, value)| (name(*no), value.clone()));
        let mut step = RowStep {
            table: table.name.clone(),
            op: step.op,
            key,
            set: set.filter(|(name, _)| write(name)).collect(),
            add: add.filter(|(name, _)| write(name)).collect(),
            expect: expect.filter(|(name, _)| read(name)).collect(),
        };
        // The order of names does not matter.
        if rng.percent(20) {
            step.set.reverse();
            step.expect.reverse();
        }
        step
    });
    steps.collect()
}

/// What happened in all runs.
#[derive(Debug, Default)]
pub struct Counts {
    pub steps: u64,
    happened: BTreeMap<&'static str, u64>,
}

const NAMES: [&str; 50] = [
    "saved",
    "saved without an effect",
    "conflict: missing",
    "conflict: missing, but hidden",
    "conflict: exists",
    "conflict: exists, but hidden",
    "conflict: not expected",
    "conflict: taken",
    "conflict: taken by a hidden row",
    "rejected: denied",
    "rejected: unknown table",
    "rejected: unknown column",
    "rejected: hidden columns",
    "rejected: deletes own row",
    "rejected: other space",
    "rejected: wrong type",
    "rejected: too long",
    "rejected: NULL",
    "rejected: add to NULL",
    "rejected: overflow",
    "rejected: too large",
    "rejected: full",
    "repeated, saved before",
    "repeated, refused before",
    "previews with changes",
    "previews of a refusal",
    "queries",
    "queries: revoked",
    "rights changed",
    "role changed",
    "indexes changed",
    "indexes created",
    "tables cleaned",
    "checkpoints",
    "failures of the device",
    "crashes before the commit",
    "crashes after the commit",
    "store opened again",
    "bundles",
    "live queries added",
    "live queries removed",
    "live queries revoked",
    "live queries with other values",
    "live queries after a crash",
    "first rows of a live query",
    "new rows of a live query",
    "new rows after a rest",
    "changes of a live query",
    "told of a change",
    "not told of anything",
];

impl Counts {
    pub fn add(&mut self, name: &'static str) {
        self.add_all(name, 1);
    }

    fn add_all(&mut self, name: &'static str, count: u64) {
        assert!(NAMES.contains(&name), "{name}");
        *self.happened.entry(name).or_default() += count;
    }

    fn add_housekeeping(&mut self, store: &Store) {
        let kept = store.housekeeping();
        self.add_all("indexes created", kept.indexes_created);
        self.add_all("tables cleaned", kept.vacuums);
        self.add_all("checkpoints", kept.checkpoints);
    }

    pub fn all(&self) -> Vec<(&'static str, u64)> {
        let count = |name| (name, self.happened.get(name).copied().unwrap_or(0));
        NAMES.into_iter().map(count).collect()
    }

    pub fn too_rare(&self) -> Vec<&'static str> {
        (self.all().into_iter())
            .filter(|(_, count)| *count < self.steps / 5_000)
            .map(|(name, _)| name)
            .collect()
    }

    fn fate(&mut self, model: &Model, fate: &Fate) {
        let hidden = |row: &CurrentRow| {
            let (no, _) = (model.schema.tables())
                .find(|(_, table)| table.name == row.table)
                .unwrap();
            row.row.is_none() && model.rows.tables()[&no].contains_key(&row.key)
        };
        self.add(match fate {
            Fate::Saved(change) => {
                let mut after = model.rows.clone();
                let applied = after.apply(change).is_ok();
                if applied && after.tables() == model.rows.tables() {
                    "saved without an effect"
                } else {
                    "saved"
                }
            }
            Fate::Refused(Submitted::Committed { .. }) => "saved",
            Fate::Refused(Submitted::Conflict(conflict)) => match conflict.kind {
                ConflictKind::Missing { .. } if hidden(&conflict.rows[0]) => {
                    "conflict: missing, but hidden"
                }
                ConflictKind::Missing { .. } => "conflict: missing",
                ConflictKind::Exists { .. } if hidden(&conflict.rows[0]) => {
                    "conflict: exists, but hidden"
                }
                ConflictKind::Exists { .. } => "conflict: exists",
                ConflictKind::NotExpected { .. } => "conflict: not expected",
                ConflictKind::Taken { .. } if conflict.rows.is_empty() => {
                    "conflict: taken by a hidden row"
                }
                ConflictKind::Taken { .. } => "conflict: taken",
            },
            Fate::Refused(Submitted::Rejected(reject)) => match reject {
                Reject::Denied => "rejected: denied",
                Reject::UnknownTable { .. } => "rejected: unknown table",
                Reject::UnknownColumn { .. } => "rejected: unknown column",
                Reject::HiddenColumns { .. } => "rejected: hidden columns",
                Reject::DeletesOwnRow { .. } => "rejected: deletes own row",
                Reject::OtherSpace { .. } => "rejected: other space",
                Reject::WrongType { .. } => "rejected: wrong type",
                Reject::TooLong { .. } => "rejected: too long",
                Reject::NullNotAllowed { .. } => "rejected: NULL",
                Reject::AddToNull { .. } => "rejected: add to NULL",
                Reject::AddOverflow { .. } => "rejected: overflow",
                Reject::TooLarge => "rejected: too large",
                Reject::Full => "rejected: full",
                // The runs never cause these.
                Reject::Empty
                | Reject::WrongForm { .. }
                | Reject::Timeout
                | Reject::SpaceStopped
                | Reject::Forgotten => return,
            },
        });
    }
}

static LAST_LOG: Mutex<String> = Mutex::new(String::new());

/// The limits for bytes that a run can make smaller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteLimits {
    /// What an app can use.
    pub app: usize,
    /// The rows of a batch, before and after.
    pub rows: usize,
}

impl ByteLimits {
    /// Nothing in a run comes near these.
    pub const LARGE: Self = Self {
        app: 1 << 30,
        rows: 1 << 30,
    };

    /// Often some that random batches reach. The rows of a few steps have 500 bytes.
    pub fn random(rng: &mut Rng, app: [usize; 2]) -> Self {
        Self {
            app: *rng.pick(&[app[0], app[1], Self::LARGE.app, Self::LARGE.app]),
            rows: *rng.pick(&[250, 500, Self::LARGE.rows, Self::LARGE.rows]),
        }
    }
}

fn settings(limits: ByteLimits) -> Settings {
    Settings {
        batch_time: Duration::from_secs(60),
        batch_rate: Rate {
            per_second: 1_000_000,
            burst: 1_000_000,
        },
        app_bytes: limits.app as u64,
        batch_row_bytes: limits.rows,
        // Refusals of fdb are expected here. The last one can explain a failure.
        log: Arc::new(|_, text| *LAST_LOG.lock().unwrap() = text.into()),
        ..Settings::default()
    }
}

pub fn open(path: &Path, schema: &Schema, limits: ByteLimits) -> Result<Store> {
    open_with(path, schema, settings(limits))
}

fn open_with(path: &Path, schema: &Schema, settings: Settings) -> Result<Store> {
    let schema = StoreSchema::new(schema.clone(), defaults()).map_err(|err| err.to_string())?;
    let store = Store::open_unsynced(path, schema, ME.clone(), settings);
    store.map_err(|err| err.to_string())
}

/// The store cleans its files whenever nobody has written for so long.
pub fn open_busy(
    path: &Path,
    schema: &Schema,
    limits: ByteLimits,
    pause: Duration,
) -> Result<Store> {
    let settings = Settings {
        housekeeping_pause: pause,
        max_log_bytes: 200_000,
        ..settings(limits)
    };
    open_with(path, schema, settings)
}

/// Wait until housekeeping has nothing left to do.
fn finish(store: &Store) -> Result {
    expect("writer races and retries", &store.writer_races(), &(0, 0))?;
    let begin = Instant::now();
    while !store.is_quiet() {
        if begin.elapsed() > Duration::from_secs(30) {
            return Err(format!(
                "housekeeping never ends: {:?}",
                store.housekeeping()
            ));
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    match store.housekeeping().last_error {
        Some(err) => Err(format!("housekeeping: {err}")),
        None => Ok(()),
    }
}

/// The indexes of a closed store that apps have asked for.
fn check_indexes(path: &Path, model: &Model) -> Result {
    let config = DbConfig {
        sync_on_commit: false,
        ..DbConfig::default()
    };
    let db = Database::open(path, config).map_err(|err| err.to_string())?;
    let names = db.all_indexes().into_iter().map(|index| index.name);
    let found: BTreeSet<_> = names
        .filter(|name| name.starts_with("frt_index_"))
        .collect();
    expect("indexes", &found, &model.indexes())
}

pub fn id(app: usize) -> AppId {
    AppId(app as u64 + 1)
}

pub fn observer_queries(schema: &Schema) -> Vec<Query> {
    let all = |(_, table): (_, &Table)| Query::new(&format!("SELECT * FROM {}", table.name), &[]);
    schema.tables().map(all).collect()
}

pub fn observe(schema: &Schema, observer: &App) -> Result<Tables> {
    let mut tables = Tables::new();
    for (number, (no, table)) in schema.tables().enumerate() {
        let mut rows = BTreeMap::new();
        let mut query =
            (observer.query(number, &[], u64::MAX)).map_err(|err| format!("{err:?}"))?;
        while let Some(batch) = query.next_batch() {
            let mut values = Vec::new();
            let batch = batch.map_err(|err| format!("{err:?}"))?;
            batch
                .append_rows(&mut values)
                .map_err(|err| err.to_string())?;
            for row in values {
                let row = row_from_fdb(row).map_err(|err| err.to_string())?;
                rows.insert(table.key_of(&row), row);
            }
        }
        tables.insert(no, rows);
    }
    Ok(tables)
}

/// Check the signatures of the home, and leave them out. They are different each time, because every
/// change is encrypted with a new random number.
fn take_proofs(space: u64, content: &mut Content) -> Result {
    let key = TestSpace::at(&OTHER, &ME).key;
    for entry in &mut content.log {
        let proof = entry.order_sig.take().ok_or("an entry without a proof")?;
        let OrderSigRecord::Batch(batch) =
            decode_order_sig(&proof).map_err(|err| err.to_string())?
        else {
            return Err("a batch of an app must be signed alone".into());
        };
        (batch.verify_all(ME.device(), space)).map_err(|err| format!("wrong signature: {err}"))?;
        let [item] = &batch.entries[..] else {
            return Err("more than one change was signed".into());
        };
        let signed = item.envelope.open(space, &key);
        let signed = signed.map_err(|err| format!("wrong key: {err}"))?;
        expect("signed change", &signed, &vec![entry.payload.encode()])?;
        let numbers = (batch.first_number, batch.after_hash, item.envelope.number);
        let expected = (entry.number, entry.hash, entry.device_number);
        expect("signed numbers", &numbers, &expected)?;
    }
    Ok(())
}

/// Compare everything that a closed store has left with the simple version.
fn check_files(path: &Path, model: &Model) -> Result {
    let config = DbConfig {
        sync_on_commit: false,
        ..DbConfig::default()
    };
    let text = |err: Error| err.to_string();
    let db = Arc::new(Database::open(path, config).map_err(|err| err.to_string())?);
    let store = FdbStore::open_with_defaults(Arc::clone(&db), model.schema.clone(), &defaults());
    let store = store.map_err(text)?;
    for (space, expected) in SPACES.into_iter().zip(&model.spaces) {
        // The rows are the same for all spaces.
        let mut expected = Content {
            rows: model.rows.tables().clone(),
            ..content(expected).map_err(text)?
        };
        let mut found = content(&store.space(space)).map_err(text)?;
        take_proofs(space, &mut expected)?;
        take_proofs(space, &mut found)?;
        expect("content of the files", &found, &expected)?;
    }
    let mut session = SqlSession::new(db);
    let used = session.execute("SELECT app, bytes FROM frt_usage ORDER BY app");
    let fdb::SqlResult::Query { rows, .. } = used.map_err(|err| err.to_string())? else {
        return Err("not a query".into());
    };
    let expected: Vec<_> = (model.apps.iter().enumerate())
        .filter(|(_, app)| !app.saved.is_empty())
        .map(|(app, model)| {
            [id(app).0, model.used as u64]
                .map(fdb::Value::UInt64)
                .to_vec()
        })
        .collect();
    expect("used bytes", &rows, &expected)
}

fn submit(app: &App, number: u64, batch: &[RowStep]) -> std::result::Result<Submitted, Answer> {
    let steps = batch.iter().cloned().map(BatchStep::Row).collect();
    app.submit(5, number, ChangeBatch { steps })?.wait()
}

/// All rows of a query, sorted.
pub fn ask(app: &App, number: usize, params: &[Value]) -> std::result::Result<Vec<Row>, Answer> {
    let mut query = app.query(number, params, u64::MAX)?;
    let mut rows = Vec::new();
    while let Some(batch) = query.next_batch() {
        // Only fails if a value has another type than any column can have.
        batch?
            .append_rows(&mut rows)
            .map_err(|_| Answer::Internal)?;
    }
    let rows = rows.into_iter().map(row_from_fdb);
    let mut rows = rows
        .collect::<frt_sync::errors::Result<Vec<_>>>()
        .map_err(|_| Answer::Internal)?;
    rows.sort();
    Ok(rows)
}

/// 10 to 40 random steps of up to three apps.
pub fn run(schema: &Schema, seed: u64, counts: &mut Counts) -> Result {
    let mut rng = Rng::new(!seed);
    let count = 10 + rng.below(31);
    let steps = Seeded::some(&mut rng, count);
    Seeded::play(steps, |steps| play(schema, seed, steps, counts, false))
}

/// The live runs always have three apps, each following rows before the first write.
pub fn run_live(schema: &Schema, seed: u64, counts: &mut Counts) -> Result {
    let steps = Seeded::some(&mut Rng::new(!seed), 40);
    Seeded::play(steps, |steps| play(schema, seed, steps, counts, true))
}

fn play(schema: &Schema, seed: u64, steps: &[Seeded], counts: &mut Counts, three: bool) -> Result {
    let mut rng = Rng::new(seed);
    let dir = TempDir::new();
    let limits = ByteLimits::random(&mut rng, [1_500, 3_000]);
    let mut model = Model {
        schema,
        rows: Reference::new(schema),
        spaces: SPACES.map(|_| MemTx::new(schema)).to_vec(),
        roles: [Some(Role::Writer), Some(Role::Owner)],
        apps: Vec::new(),
        limits,
        rests: rng.percent(40),
    };
    let text = |err: frt_store::errors::Error| err.to_string();
    let pause = Duration::from_micros(*rng.pick(&[0, 300, 3_000]));
    let mut store = open_busy(dir.path(), schema, limits, pause)?;
    for (position, space) in SPACES.into_iter().enumerate() {
        let home = if rng.percent(50) { &*ME } else { &*OTHER };
        let new = TestSpace::at(home, &ME);
        store.create_test_space(space, new.clone()).map_err(text)?;
        store
            .pretend_role(space, ME.person(), model.roles[position])
            .map_err(text)?;
        let devices = new
            .devices
            .into_iter()
            .map(DeviceRecord::from_cert)
            .collect();
        member(schema, space)
            .create_with_roster(
                &mut model.spaces[position],
                new.home,
                new.members,
                devices,
                new.key,
            )
            .map_err(|err| err.to_string())?;
        model.spaces[position]
            .write(
                &[],
                &Records {
                    members: BTreeMap::from([(ME.person(), model.roles[position])]),
                    ..Records::default()
                },
            )
            .map_err(|err| err.to_string())?;
    }
    let all = RIGHTS[0].grant(schema);
    let mut observer = store
        .install(OBSERVER, &all, &observer_queries(schema))
        .map_err(text)?;
    let (mut apps, mut followers) = (Vec::new(), Vec::new());
    let how_many = if three { 3 } else { 1 + rng.below(3) };
    for number in 0..how_many {
        // The first one mostly can do everything, so that there are rows.
        let rights = if number == 0 && rng.percent(80) {
            RIGHTS[0]
        } else {
            *rng.pick(&RIGHTS)
        };
        let indexes = random_indexes(&mut rng, schema, &rights);
        let known = followed::known(&rights);
        let (queries, live) = (queries_of(schema, &rights), followed::queries(&known));
        let package = package(&indexes, &queries, &live);
        let app = store.install(id(number), &model.grant(&rights), package);
        let app = app.map_err(text)?;
        followers.push(Follower::new(&app, known, model.rests)?);
        apps.push(app);
        model.apps.push(ModelApp {
            rights,
            used: 0,
            saved: BTreeSet::new(),
            last: 0,
            indexes,
            queries: rights.tables.to_vec(),
        });
    }

    if three {
        for (follower, state) in followers.iter_mut().zip(&model.apps) {
            follower.step(&mut rng, &state.rights, model.rows.tables(), counts)?;
            follower.settle(&state.rights, model.rows.tables(), counts)?;
        }
    }
    let mut done = Vec::new();
    let mut version = 0;
    for step in steps {
        let mut rng = Rng::new(step.seed);
        counts.steps += 1;
        let app = rng.below(apps.len());
        match rng.below(100) {
            0..4 => {
                let rights = *rng.pick(&RIGHTS);
                counts.add("rights changed");
                done.push(format!("change the rights of {app} to {rights:?}"));
                store
                    .change_grant(id(app), &model.grant(&rights))
                    .map_err(text)?;
                let state = &mut model.apps[app];
                state.rights = rights;
                state.indexes.retain(|index| {
                    rights.tables.iter().any(|rights| {
                        let table = schema.table(rights.table).unwrap();
                        let read = |name: &String| rights.read.contains(&name.as_str());
                        table.name == index.table && index.columns.iter().all(read)
                    })
                });
                followers[app].rights_changed(&rights);
                looks(&mut rng, &mut followers, &model, counts)
                    .map_err(|err| format!("{}\nin the last of them: {err}", done.join("\n")))?;
                continue;
            }
            4..8 => {
                let roles = [
                    None,
                    Some(Role::Reader),
                    Some(Role::Writer),
                    Some(Role::Writer),
                ];
                let (space, role) = (rng.below(2), *rng.pick(&roles));
                counts.add("role changed");
                done.push(format!("change the role in {} to {role:?}", SPACES[space]));
                store
                    .pretend_role(SPACES[space], ME.person(), role)
                    .map_err(text)?;
                model.roles[space] = role;
                model.spaces[space]
                    .write(
                        &[],
                        &Records {
                            members: BTreeMap::from([(ME.person(), role)]),
                            ..Records::default()
                        },
                    )
                    .map_err(|err| err.to_string())?;
                looks(&mut rng, &mut followers, &model, counts)?;
                continue;
            }
            8..14 => {
                let indexes = random_indexes(&mut rng, schema, &model.apps[app].rights);
                counts.add("indexes changed");
                done.push(format!("change the indexes of {app} to {indexes:?}"));
                let rights = model.apps[app].rights;
                let known = followed::known(&rights);
                let (queries, live) = (queries_of(schema, &rights), followed::queries(&known));
                // An app has only one group at a time.
                drop(followers.remove(app));
                let opened = store.open_app(id(app), package(&indexes, &queries, &live));
                apps[app] = opened.map_err(text)?;
                followers.insert(app, Follower::new(&apps[app], known, model.rests)?);
                model.apps[app].indexes = indexes;
                model.apps[app].queries = rights.tables.to_vec();
                continue;
            }
            14..16 => {
                counts.add("store opened again");
                done.push("open the store again".into());
                expect("writer races and retries", &store.writer_races(), &(0, 0))?;
                counts.add_housekeeping(&store);
                followers.clear();
                apps.clear();
                drop((observer, store));
                store = open_busy(dir.path(), schema, limits, pause)?;
                observer = (store.open_app(OBSERVER, &observer_queries(schema))).map_err(text)?;
                for (number, state) in model.apps.iter_mut().enumerate() {
                    let known = followed::known(&state.rights);
                    let queries = queries_of(schema, &state.rights);
                    let live = followed::queries(&known);
                    let package = package(&state.indexes, &queries, &live);
                    let app = store.open_app(id(number), package).map_err(text)?;
                    state.queries = state.rights.tables.to_vec();
                    followers.push(Follower::new(&app, known, model.rests)?);
                    apps.push(app);
                }
                version = 0;
                continue;
            }
            16..34 => {
                let rights = model.apps[app].rights;
                let tables = model.rows.tables();
                let what = followers[app].step(&mut rng, &rights, tables, counts);
                let what = what.map_err(|err| format!("{}\nthen {app}: {err}", done.join("\n")))?;
                done.push(format!("{app} {what}"));
                // Mostly, the next batch comes while its rows are read.
                if rng.percent(30) {
                    looks(&mut rng, &mut followers, &model, counts).map_err(|err| {
                        format!("{}\nin the last of them: {err}", done.join("\n"))
                    })?;
                }
                continue;
            }
            34..42 => {
                let number = rng.below(model.apps[app].queries.len());
                done.push(format!("query {number} of {app}"));
                let (found, expected) = (ask(&apps[app], number, &[]), model.found(app, number));
                counts.add(if expected.is_ok() {
                    "queries"
                } else {
                    "queries: revoked"
                });
                expect("result of a query", &found, &expected)
                    .map_err(|err| format!("{}\nin the last of them: {err}", done.join("\n")))?;
                continue;
            }
            _ => {}
        }
        let rights = model.apps[app].rights;
        let batch = random_batch(&mut rng, schema, model.rows.tables(), &rights);
        if rng.percent(15) {
            done.push(format!("preview of {app}: {batch:#?}"));
            let steps = batch.iter().cloned().map(BatchStep::Row).collect();
            let answer =
                (apps[app].preview(ChangeBatch { steps })).and_then(|answer| answer.wait());
            let expected = model.previewed(app, &batch)?;
            counts.add(if matches!(expected, Previewed::Changes(_)) {
                "previews with changes"
            } else {
                "previews of a refusal"
            });
            expect("preview", &answer, &Ok(expected))
                .and_then(|()| expect("rows", &observe(schema, &observer)?, model.rows.tables()))
                .map_err(|err| format!("{}\nin the last of them: {err}", done.join("\n")))?;
            // Mostly, the same batch follows.
            if rng.percent(40) {
                continue;
            }
        }
        let repeats = model.apps[app].last > 0 && rng.percent(10);
        let number = if repeats {
            1 + rng.below(model.apps[app].last as usize) as u64
        } else {
            model.apps[app].last + 1
        };
        done.push(format!("batch {number} of {app}: {batch:#?}"));
        let step = Submission {
            app,
            number,
            batch: &batch,
            calm: step.calm,
        };
        step.run(
            &mut rng,
            &store,
            dir.path(),
            &apps[app],
            &mut model,
            &mut version,
            counts,
        )
        .and_then(|()| {
            let rows = observe(schema, &observer)?;
            expect("rows", &rows, model.rows.tables())
        })
        .and_then(|()| looks(&mut rng, &mut followers, &model, counts))
        .map_err(|err| format!("{}\nin the last of them: {err}", done.join("\n")))?;
    }
    let mut settled = Ok(());
    for (follower, state) in followers.iter_mut().zip(&model.apps) {
        let end = follower.settle(&state.rights, model.rows.tables(), counts);
        settled = settled.and(end);
    }
    drop(followers);
    let left = settled.and_then(|()| wait_for_no_view(&store));
    let finished = left.and_then(|()| finish(&store));
    counts.add_housekeeping(&store);
    drop((apps, observer, store));
    finished
        .and_then(|()| check_files(dir.path(), &model))
        .and_then(|()| check_indexes(dir.path(), &model))
        .map_err(|err| format!("{}\n{err}", done.join("\n")))
}

/// Some of the apps take a bundle. The others do it later.
fn looks(rng: &mut Rng, followers: &mut [Follower], model: &Model, counts: &mut Counts) -> Result {
    let tables = model.rows.tables();
    for (number, (follower, state)) in followers.iter_mut().zip(&model.apps).enumerate() {
        follower.committed(&state.rights, tables);
        if rng.percent(60) {
            let look = follower.look(&state.rights, tables, counts);
            look.map_err(|err| format!("live queries of {number}: {err}"))?;
        }
    }
    Ok(())
}

/// A view goes with its last live query, but only soon after it.
fn wait_for_no_view(store: &Store) -> Result {
    let begin = Instant::now();
    loop {
        let left = store.run_unlimited(Box::new(|db| db.list_views().len()));
        match left.ok_or("the store has closed")? {
            0 => return Ok(()),
            left if begin.elapsed() > PATIENCE => return Err(format!("{left} views are left")),
            _ => std::thread::sleep(Duration::from_micros(200)),
        }
    }
}

struct Submission<'a> {
    app: usize,
    number: u64,
    batch: &'a [RowStep],
    /// Without crashes and failures of the device.
    calm: bool,
}

impl Submission<'_> {
    #[expect(
        clippy::too_many_arguments,
        reason = "all of them are needed only here"
    )]
    fn run(
        &self,
        rng: &mut Rng,
        store: &Store,
        path: &Path,
        app: &App,
        model: &mut Model,
        version: &mut u64,
        counts: &mut Counts,
    ) -> Result {
        let state = &mut model.apps[self.app];
        if self.number <= state.last {
            counts.add(if state.saved.contains(&self.number) {
                "repeated, saved before"
            } else {
                "repeated, refused before"
            });
        }
        state.last = state.last.max(self.number);
        let saved_before = state.saved.contains(&self.number);
        let fate = if saved_before {
            None
        } else {
            Some(model.fate(self.app, self.batch))
        };
        let before = model.clone();
        if let Some(fate) = &fate {
            counts.fate(model, fate);
            if let Fate::Saved(change) = fate {
                model.save(self.app, self.number, change)?;
            }
        }

        let failing = rng.percent(10) && !self.calm;
        if failing {
            let left = AtomicUsize::new(rng.below(25));
            store.set_write_hook(Some(Arc::new(move |point| {
                // Behind the commit, only an unknown result would be possible.
                let fails = point != Point::Committed && left.fetch_sub(1, Ordering::Relaxed) == 0;
                if fails {
                    Err(Error::Device("simulated".into()))
                } else {
                    Ok(())
                }
            })));
            let answer = submit(app, self.number, self.batch);
            store.set_write_hook(None);
            if answer != Err(Answer::Internal) {
                return self.check(answer, fate.as_ref(), version);
            }
            counts.add("failures of the device");
        }

        let copies = Arc::new(Mutex::new(Vec::new()));
        let mut held = None;
        if rng.percent(10) && !self.calm {
            // A copy that is made during a checkpoint is not what a crash would leave.
            held = Some(store.hold_housekeeping());
            let (from, to) = (path.to_owned(), Arc::clone(&copies));
            let left = AtomicUsize::new(rng.below(8));
            store.set_write_hook(Some(Arc::new(move |point| {
                if point != Point::Read && left.fetch_sub(1, Ordering::Relaxed) == 0 {
                    let copy = TempDir::new();
                    crash_copy(&from, copy.path());
                    to.lock().unwrap().push((copy, point == Point::Committed));
                }
                Ok(())
            })));
        }
        let answer = submit(app, self.number, self.batch);
        store.set_write_hook(None);
        drop(held);
        self.check(answer, fate.as_ref(), version)?;
        let copies = std::mem::take(&mut *copies.lock().unwrap());
        for (copy, committed) in copies {
            counts.add(if committed {
                "crashes after the commit"
            } else {
                "crashes before the commit"
            });
            if !committed {
                check_files(copy.path(), &before)?;
            }
            let store = open_busy(copy.path(), model.schema, model.limits, Duration::ZERO)?;
            let rights = model.apps[self.app].rights;
            let known = followed::known(&rights);
            let live = followed::queries(&known);
            let package = package(&model.apps[self.app].indexes, &[], &live);
            let app = (store.open_app(id(self.app), package)).map_err(|err| err.to_string())?;
            // It follows everything before it repeats the batch.
            let mut follower = Follower::new(&app, known, model.rests)?;
            let now = if committed { &*model } else { &before };
            follower.add_all(rng, &rights, now.rows.tables())?;
            counts.add("live queries after a crash");
            let fate = fate.as_ref().filter(|_| !committed);
            for repeat in 0..2 {
                let answer = submit(&app, self.number, self.batch);
                self.check(answer, fate.filter(|_| repeat == 0), &mut 0)
                    .map_err(|err| format!("after a crash, committed: {committed}: {err}"))?;
            }
            let settled = follower.settle(&rights, model.rows.tables(), counts);
            drop(follower);
            let finished = settled.and_then(|()| finish(&store));
            drop((app, store));
            finished
                .and_then(|()| check_files(copy.path(), model))
                .and_then(|()| check_indexes(copy.path(), model))
                .map_err(|err| format!("after a crash, committed: {committed}: {err}"))?;
        }
        Ok(())
    }

    /// Without a fate, the batch was saved before.
    fn check(
        &self,
        answer: std::result::Result<Submitted, Answer>,
        fate: Option<&Fate>,
        last: &mut u64,
    ) -> Result {
        let answer =
            answer.map_err(|err| format!("no answer: {err:?}, {}", LAST_LOG.lock().unwrap()))?;
        match (&answer, fate) {
            (Submitted::Committed { version, .. }, None) if version >= last => Ok(()),
            (Submitted::Committed { version, .. }, Some(Fate::Saved(_))) if version > last => {
                *last = *version;
                Ok(())
            }
            (_, Some(Fate::Refused(expected))) => expect("answer", &answer, expected),
            _ => Err(format!(
                "wrong answer: {answer:#?}\ninstead of {fate:#?} after {last}"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables;

    /// Only a few, because each run creates a database. The program does the rest.
    #[test]
    fn apps_can_do_exactly_what_the_simple_version_allows() {
        let schema = tables::schema();
        let mut counts = Counts::default();
        for seed in 0..12 {
            run(&schema, seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert!(counts.happened["saved"] > 20, "{counts:?}");
    }
}
