//! Two stores that differ only in what an app must not see. The same calls must give the same
//! answers in both.
//!
//! Different are hidden rows, the values and the names of hidden columns, names of hidden tables,
//! other apps with their rights and indexes, spaces without a role, the home of each space,
//! the roles of others, and when each store cleans its files.
//!
//! **Not compared** are the numbers of versions. An app may see that something was written, but not
//! what. An app may also learn that a key or a unique value is taken, if it could insert it
//! otherwise. Then whatever is in the way is removed, and the same call must have the same answer.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use frt_store::answer::Answer;
use frt_store::app::{App, Package, Query};
use frt_store::batch::{
    BatchStep, ChangeBatch, Conflict, ConflictKind, Previewed, Reject, RowStep, Submitted,
};
use frt_store::bundle::{Change as News, LiveId};
use frt_store::errors::Error;
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::index::Index;
use frt_store::live::Group;
use frt_store::own::{Role, TestSpace};
use frt_store::store::Store;
use frt_sync::change::{Change, Op, Step};
use frt_sync::crypto::PersonKey;
use frt_sync::schema::{ColumnNo, ColumnType, Schema, TableNo};
use frt_sync::value::{Key, Row, Value};

use crate::apps::{
    ByteLimits, ME, OBSERVER, OTHER, RIGHTS, Rights, SPACES, ask, id, observe, observer_queries,
    open_busy, queries_of, random_batch,
};
use crate::live_link::{PATIENCE, Rows, add};
use crate::reference::{Reference, Tables};
use crate::rng::Rng;
use crate::run::difference;
use crate::script::{random_change, random_value};
use crate::shorten::Seeded;
use crate::statements::{random_query, random_statement};
use crate::store::TempDir;

type Result<T = ()> = std::result::Result<T, String>;
type Opened = std::result::Result<App, Error>;

const APP: AppId = AppId(1);
const SESSION: u64 = 5;
/// Exists only in some of the stores, and the person has no role there.
const OTHER_SPACE: u64 = 3;

fn text(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// What happened in all runs.
#[derive(Debug, Default)]
pub struct Counts {
    pub calls: u64,
    happened: BTreeMap<&'static str, u64>,
}

const NAMES: [&str; 26] = [
    "query: rows",
    "query: no rows",
    "query: computing failed",
    "query: refused at installation",
    "statement: refused at installation",
    "preview: changes",
    "preview: nothing to change",
    "preview: conflict",
    "preview: rejected",
    "preview: computing failed",
    "saved",
    "repeated",
    "filled until nothing more fitted",
    "filled again after deleting a row",
    "taken by something hidden",
    "taken by something hidden, and free without it",
    "rejected: denied",
    "rejected: full",
    "rights changed",
    "role changed",
    "hidden rows changed",
    "other app changed",
    "store opened again",
    "equal snapshots",
    "equal changes",
    "both silent",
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
        self.all()
            .into_iter()
            .filter(|(_, count)| *count < self.calls / 5_000)
            .map(|(name, _)| name)
            .collect()
    }
}

/// The same tables, but whatever none of these rights can read has another name.
fn disguised(schema: &Schema, kinds: &[Rights]) -> Schema {
    let read = |no, name: &str| {
        let mut rights = kinds.iter().filter_map(|rights| rights.table(no));
        rights.any(|rights| rights.read.contains(&name))
    };
    let mut hidden = BTreeSet::new();
    let tables = schema.tables().map(|(no, table)| {
        let mut table = table.clone();
        for (number, column) in (0..).zip(&mut table.columns) {
            // Every table needs a column `space`.
            if number > 0 && !read(no, &column.name) {
                hidden.insert((no, ColumnNo(number)));
                column.name = format!("other_{}", column.name);
            }
        }
        if kinds.iter().all(|rights| rights.table(no).is_none()) {
            table.name = format!("other_{}", table.name);
        }
        table
    });
    let tables = tables.collect();
    let unique = schema.unique().map(|(_, index)| {
        let mut index = index.clone();
        if (index.columns.iter()).any(|no| hidden.contains(&(index.table, *no))) {
            index.name = format!("other_{}", index.name);
        }
        index
    });
    let unique = unique.collect();
    let other = Schema::new(tables, unique).expect("only the names are different");
    other.with_row_limit(schema.row_limit())
}

/// Compare one complete bundle, including the kinds and order of its parts. SQL does not
/// promise any order of the rows within a part.
#[derive(Debug, PartialEq)]
enum Part {
    Snapshot(LiveId, Rows),
    Delta(LiveId, Rows),
    Ended(LiveId, Answer),
}

struct Watch {
    group: Group,
    changed: Receiver<()>,
}

impl Watch {
    fn open(twin: &Twin, rights: &Rights) -> Result<(Self, Vec<Part>)> {
        let mut live = queries_of(&twin.schema, rights);
        for table in rights.tables {
            let name = &twin.schema.table(table.table).unwrap().name;
            let sql = format!("SELECT space, count(*) AS n FROM {name} GROUP BY space");
            live.push(Query::new(&sql, &[]));
        }
        let package = Package {
            live: &live,
            ..Package::default()
        };
        let app = twin.store().open_app(APP, package).map_err(text)?;
        let (send, changed) = channel();
        let group = app
            .open_group(move || {
                let _ = send.send(());
            })
            .map_err(|a| format!("{a:?}"))?;
        let watch = Self { group, changed };
        let mut snapshots = Vec::new();
        // Open one at a time, so that scheduling cannot decide how many come together.
        for number in 0..live.len() {
            let id = watch.group.add(number, &[]).map_err(|a| format!("{a:?}"))?;
            let parts = watch.take(true)?;
            if !matches!(&parts[..], [Part::Snapshot(got, _)] if *got == id) {
                return Err(format!("expected the snapshot of {id:?}, got {parts:?}"));
            }
            snapshots.extend(parts);
        }
        Ok((watch, snapshots))
    }

    fn take(&self, changed: bool) -> Result<Vec<Part>> {
        if changed {
            self.changed
                .recv_timeout(PATIENCE)
                .map_err(|_| "missing Changed")?;
        }
        // Take includes all commits before the call. A notification of any of them must
        // therefore have arrived by the time it returns, even on the slower twin.
        let bundle = self.group.take().map_err(|a| format!("take: {a:?}"))?;
        if self.changed.try_recv().is_ok() {
            return Err("unexpected Changed".into());
        }
        let mut parts = Vec::new();
        for part in bundle.parts {
            let mut rows = Rows::new();
            parts.push(match part.change {
                News::Snapshot(batches) => {
                    batches.iter().try_for_each(|batch| add(&mut rows, batch))?;
                    Part::Snapshot(part.live, rows)
                }
                News::Delta(batch) => {
                    add(&mut rows, &batch)?;
                    Part::Delta(part.live, rows)
                }
                News::Ended(answer) => Part::Ended(part.live, answer),
            });
        }
        Ok(parts)
    }
}

/// One of the two stores.
struct Twin {
    schema: Schema,
    dir: TempDir,
    watch: Option<Watch>,
    store: Option<Store>,
    limits: ByteLimits,
    pause: Duration,
    app: Option<App>,
    /// Can do everything. It makes what the app must not see.
    observer: Option<App>,
    /// The batches of the observer.
    number: u64,
    /// Other apps that exist here.
    others: BTreeSet<AppId>,
    has_other_space: bool,
}

impl Twin {
    fn new(rng: &mut Rng, schema: Schema, rights: &Rights) -> Result<Self> {
        let mut twin = Self {
            schema,
            dir: TempDir::new(),
            watch: None,
            store: None,
            limits: ByteLimits::LARGE,
            pause: Duration::from_micros(*rng.pick(&[0, 300, 3_000, 10_000_000])),
            app: None,
            observer: None,
            number: 0,
            others: BTreeSet::new(),
            has_other_space: false,
        };
        twin.open()?;
        for space in SPACES {
            let home = if rng.percent(50) { &*ME } else { &*OTHER };
            twin.store()
                .create_test_space(space, TestSpace::at(home, &ME))
                .map_err(text)?;
        }
        let queries = observer_queries(&twin.schema);
        let observer = (twin.store()).install(OBSERVER, &everything(&twin.schema), &queries);
        twin.observer = Some(observer.map_err(text)?);
        let app = twin.store().install(APP, &twin.grant(rights), &[]);
        twin.app = Some(app.map_err(text)?);
        Ok(twin)
    }

    fn store(&self) -> &Store {
        self.store.as_ref().expect("is open")
    }

    fn app(&self) -> &App {
        self.app.as_ref().expect("is open")
    }

    fn observer(&self) -> &App {
        self.observer.as_ref().expect("is open")
    }

    fn open(&mut self) -> Result {
        let store = open_busy(self.dir.path(), &self.schema, self.limits, self.pause)?;
        self.store = Some(store);
        Ok(())
    }

    fn open_again(&mut self) -> Result {
        self.watch = None;
        (self.app, self.observer, self.store) = (None, None, None);
        self.open()?;
        let queries = observer_queries(&self.schema);
        let observer = self.store().open_app(OBSERVER, &queries).map_err(text)?;
        let app = self.store().open_app(APP, &[]).map_err(text)?;
        (self.app, self.observer) = (Some(app), Some(observer));
        Ok(())
    }

    /// The names in conditions are those of this store.
    fn grant(&self, rights: &Rights) -> Grant {
        let mut grant = rights.grant(&self.schema);
        for (table, rights) in grant.tables.iter_mut().zip(rights.tables) {
            let Some(condition) = &mut table.condition else {
                continue;
            };
            for column in &self.schema.table(rights.table).unwrap().columns {
                if let Some(old) = column.name.strip_prefix("other_") {
                    *condition = condition.replace(old, &column.name);
                }
            }
        }
        grant
    }

    fn rows(&self) -> Result<Tables> {
        observe(&self.schema, self.observer())
    }

    /// Let the observer do this, whatever the person may do.
    fn write(&mut self, steps: &[Step], roles: &[Option<Role>; 2]) -> Result {
        for (space, role) in SPACES.into_iter().zip(roles) {
            let steps: Vec<_> = (steps.iter())
                .filter(|step| step.key.0[0] == Value::UInt64(space))
                .map(|step| BatchStep::Row(self.named(step)))
                .collect();
            if steps.is_empty() {
                continue;
            }
            let set =
                |store: &Store, role| store.pretend_role(space, ME.person(), role).map_err(text);
            set(self.store(), Some(Role::Owner))?;
            let mut answer = self.submit(&steps);
            if let Ok(Submitted::Rejected(Reject::Full | Reject::TooLarge)) = answer {
                // The limits are meant for the app.
                let limits = std::mem::replace(&mut self.limits, ByteLimits::LARGE);
                self.open_again()?;
                answer = self.submit(&steps);
                self.limits = limits;
                self.open_again()?;
            }
            set(self.store(), *role)?;
            if !matches!(answer, Ok(Submitted::Committed { .. })) {
                return Err(format!("the observer could not write: {answer:?}"));
            }
        }
        Ok(())
    }

    fn submit(&mut self, steps: &[BatchStep]) -> std::result::Result<Submitted, Answer> {
        self.number += 1;
        let steps = steps.to_vec();
        let answer = (self.observer()).submit(SESSION, self.number, ChangeBatch { steps })?;
        answer.wait()
    }

    fn named(&self, step: &Step) -> RowStep {
        let table = self.schema.table(step.table).unwrap();
        let name = |no: &ColumnNo| table.columns[usize::from(no.0)].name.clone();
        let values = |values: &[(ColumnNo, Value)]| {
            (values.iter())
                .map(|(no, value)| (name(no), value.clone()))
                .collect()
        };
        RowStep {
            table: table.name.clone(),
            op: step.op,
            key: step.key.0.clone(),
            set: values(&step.set),
            add: (step.add.iter())
                .map(|(no, amount)| (name(no), *amount))
                .collect(),
            expect: values(&step.expect),
        }
    }
}

fn everything(schema: &Schema) -> Grant {
    let tables = schema.tables().map(|(_, table)| {
        let names: Vec<_> = (table.columns.iter())
            .map(|column| column.name.clone())
            .collect();
        TableGrant {
            table: table.name.clone(),
            read: names.clone(),
            insert: names.clone(),
            update: names[table.key.len()..].to_vec(),
            delete: true,
            condition: None,
        }
    });
    Grant {
        spaces: None,
        tables: tables.collect(),
        limits: Limits::default(),
    }
}

/// What an app with these rights can see of all rows.
fn seen(schema: &Schema, rights: &Rights, tables: &Tables) -> BTreeMap<(TableNo, Key), Row> {
    let rows = (tables.iter()).flat_map(|(no, rows)| rows.iter().map(move |row| (*no, row)));
    rows.filter(|(no, (_, row))| rights.sees(*no, row))
        .map(|(no, (key, row))| ((no, key.clone()), rights.visible(schema, no, row)))
        .collect()
}

/// The answers of one store to one call, without versions.
#[derive(Debug, Clone, PartialEq)]
enum Said {
    NotOpened(String),
    Rows(std::result::Result<Vec<Row>, Answer>),
    Preview(std::result::Result<Previewed, Answer>),
    Submitted(std::result::Result<Submitted, Answer>),
}

impl Said {
    /// A statement can create several rows that are in the way of each other. Which of them comes first
    /// depends on the order of rows, and SQL does not define it.
    fn is_same(&self, other: &Self, has_sql: bool) -> bool {
        let conflict = |said: &Self| match said {
            Said::Preview(Ok(Previewed::Conflict(conflict)))
            | Said::Submitted(Ok(Submitted::Conflict(conflict))) => Some(conflict.clone()),
            _ => None,
        };
        let keys = |conflict: &Conflict| -> Vec<_> {
            (conflict.rows.iter()).map(|row| row.key.clone()).collect()
        };
        self == other
            || matches!((conflict(self), conflict(other)), (Some(a), Some(b))
                if has_sql && a.kind == b.kind && keys(&a) != keys(&b))
    }

    /// Whether something that the app may not see can be the reason.
    fn is_taken(&self) -> bool {
        let Said::Preview(Ok(Previewed::Conflict(Conflict { kind, rows }))) = self else {
            return false;
        };
        match kind {
            ConflictKind::Exists { .. } => rows.iter().all(|row| row.row.is_none()),
            ConflictKind::Taken { .. } => true,
            _ => false,
        }
    }
}

fn not_opened(err: &Error) -> Said {
    Said::NotOpened(format!("{err:?}"))
}

struct Pair {
    twins: [Twin; 2],
    /// The app has one of these rights at any time.
    kinds: Vec<Rights>,
    rights: Rights,
    roles: [Option<Role>; 2],
    /// The numbers of batches that were saved, and what they were.
    saved: Vec<(u64, ChangeBatch, Vec<Query>)>,
    number: u64,
    /// The tables of the SQL that the app is running.
    asked: Vec<TableNo>,
    /// With other rights, the app would now see that the stores are different.
    is_over: bool,
    visible: BTreeMap<(TableNo, Key), Row>,
    changed: bool,
}

impl Pair {
    fn new(rng: &mut Rng, schema: &Schema) -> Result<Self> {
        // An app that sees everything has little to find out, but other apps are still hidden.
        let pick = |rng: &mut Rng| {
            let first = usize::from(rng.percent(90));
            RIGHTS[first + rng.below(RIGHTS.len() - first)]
        };
        let count = if rng.percent(25) { 2 } else { 1 };
        let kinds: Vec<_> = (0..count).map(|_| pick(rng)).collect();
        let rights = kinds[0];
        let mut twin = |schema| Twin::new(rng, schema, &rights);
        let twins = [twin(schema.clone())?, twin(disguised(schema, &kinds))?];
        let mut pair = Self {
            twins,
            kinds,
            rights,
            roles: [None; 2],
            saved: Vec::new(),
            number: 0,
            asked: Vec::new(),
            is_over: false,
            visible: BTreeMap::new(),
            changed: false,
        };
        pair.begin(rng)?;
        Ok(pair)
    }

    /// Start together again when either store has reopened or the package needs other columns.
    fn compare_live(&mut self, counts: &mut Counts) -> Result {
        let [one, other] = &mut self.twins;
        let (a, b) = if let (Some(a), Some(b)) = (&one.watch, &other.watch) {
            let changed = std::mem::take(&mut self.changed);
            let (a, b) = (a.take(changed)?, b.take(changed)?);
            if changed == a.is_empty() || a.iter().any(|part| !matches!(part, Part::Delta(..))) {
                return Err(format!("visible change {changed}, got {a:?}"));
            }
            counts.add(if changed {
                "equal changes"
            } else {
                "both silent"
            });
            (a, b)
        } else {
            one.watch = None;
            other.watch = None;
            self.visible = seen(&one.schema, &self.rights, &one.rows()?);
            self.changed = false;
            let (first, a) = Watch::open(one, &self.rights)?;
            let (second, b) = Watch::open(other, &self.rights)?;
            one.watch = Some(first);
            other.watch = Some(second);
            counts.add("equal snapshots");
            (a, b)
        };
        if a != b {
            return Err(format!("different bundles: {a:#?} and {b:#?}"));
        }
        Ok(())
    }

    /// The same rows for both, which can be hidden or not.
    fn begin(&mut self, rng: &mut Rng) -> Result {
        let schema = self.twins[0].schema.clone();
        let mut rows = Reference::new(&schema);
        for _ in 0..8 + rng.below(30) {
            let change = random_change(rng, &schema, &rows.tables().clone());
            let _ = rows.apply(&change);
        }
        let steps = towards(&schema, Reference::new(&schema).tables(), rows.tables());
        for twin in &mut self.twins {
            twin.write(&steps, &[None; 2])?;
        }
        for space in 0..2 {
            let role = *rng.pick(&[Some(Role::Writer), Some(Role::Owner)]);
            self.set_role(space, role)?;
        }
        for number in 0..2 {
            for _ in 0..3 {
                self.change_hidden(rng, number)?;
            }
        }
        // Only now, because all of this can be too much for a small limit.
        let limits = ByteLimits::random(rng, [100, 400]);
        if limits != ByteLimits::LARGE {
            for twin in &mut self.twins {
                twin.limits = limits;
                twin.open_again()?;
            }
        }
        Ok(())
    }

    fn set_role(&mut self, space: usize, role: Option<Role>) -> Result {
        for twin in &self.twins {
            let set = twin.store().pretend_role(SPACES[space], ME.person(), role);
            set.map_err(text)?;
        }
        self.roles[space] = role;
        Ok(())
    }

    /// Change something in one store that the app never can see. Returns whether something was found.
    fn change_hidden(&mut self, rng: &mut Rng, number: usize) -> Result<bool> {
        let twin = &mut self.twins[number];
        let before = twin.rows()?;
        for _ in 0..30 {
            let change = random_change(rng, &twin.schema, &before);
            let mut after = Reference::with_rows(&twin.schema, before.clone());
            if after.apply(&change).is_err() || *after.tables() == before {
                continue;
            }
            let same = |rights: &Rights| {
                seen(&twin.schema, rights, &before) == seen(&twin.schema, rights, after.tables())
            };
            if self.kinds.iter().all(same) {
                let steps = towards(&twin.schema, &before, after.tables());
                twin.write(&steps, &self.roles)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Give both stores the same rows, without those that the app never can see.
    fn remove_hidden(&mut self) -> Result {
        let schema = self.twins[0].schema.clone();
        let mut wanted = self.twins[0].rows()?;
        for (no, rows) in &mut wanted {
            rows.retain(|_, row| self.kinds.iter().any(|rights| rights.sees(*no, row)));
        }
        for twin in &mut self.twins {
            let before = twin.rows()?;
            for rights in &self.kinds {
                let (now, then) = (
                    seen(&schema, rights, &before),
                    seen(&schema, rights, &wanted),
                );
                if now != then {
                    return Err(format!("the stores differ: {now:?}\ninstead of {then:?}"));
                }
            }
            let steps = towards(&schema, &before, &wanted);
            twin.write(&steps, &self.roles)?;
        }
        Ok(())
    }

    fn ask(&mut self, ask: impl Fn(&mut Twin) -> Result<Said>) -> Result<(Said, Said)> {
        let [one, other] = &mut self.twins;
        Ok((ask(one)?, ask(other)?))
    }

    /// Ask both stores. If something hidden is in the way, remove it and ask again.
    ///
    /// `ask` gets the number of steps of the batch to try. The store checks the steps before each
    /// statement on their own, so `parts` has these numbers, and then the number of all steps.
    fn compare(
        &mut self,
        counts: &mut Counts,
        parts: &[usize],
        ask: impl Fn(&mut Twin, usize) -> Result<Said>,
    ) -> Result<Said> {
        let all = parts[parts.len() - 1];
        let (a, b) = self.ask(|twin| ask(twin, all))?;
        if a.is_same(&b, !self.asked.is_empty()) {
            return Ok(a);
        }
        for &part in parts {
            let (a, b) = self.ask(|twin| ask(twin, part))?;
            if a.is_same(&b, !self.asked.is_empty()) {
                continue;
            }
            if !(a.is_taken() || b.is_taken()) {
                return Err(format!("different answers: {a:#?}\nand {b:#?}"));
            }
            counts.add("taken by something hidden");
            self.remove_hidden()?;
            // It must have been the only thing in the way. Otherwise, the app has learned of it
            // without being able to insert the row.
            match self.ask(|twin| ask(twin, part))?.0 {
                Said::Preview(Ok(Previewed::Changes(_))) => {
                    counts.add("taken by something hidden, and free without it");
                }
                Said::Preview(Ok(Previewed::Conflict(_) | Previewed::Rejected(Reject::Full))) => {}
                other => return Err(format!("taken before it was refused: {other:#?}")),
            }
            break;
        }
        let (a, b) = self.ask(|twin| ask(twin, all))?;
        if a.is_same(&b, !self.asked.is_empty()) {
            return Ok(a);
        }
        Err(format!("nothing is hidden, but still {a:#?}\nand {b:#?}"))
    }

    fn query(&mut self, rng: &mut Rng, counts: &mut Counts) -> Result<String> {
        let (sql, params, table) = if rng.percent(8) {
            let table = rng.pick(self.rights.tables).table;
            (rng.pick(&PROBES).to_string(), Vec::new(), table)
        } else {
            random_query(rng, &self.twins[0].schema, &self.rights)
        };
        self.asked = vec![table];
        let (types, values): (Vec<_>, Vec<_>) = params.into_iter().unzip();
        let done = format!("{sql}\n    {values:?}");
        let queries = [Query::new(&sql, &types)];
        let said = self.compare(counts, &[0], |twin, _| {
            Ok(match twin.store().open_app(APP, &queries) {
                Ok(app) => Said::Rows(ask(&app, 0, &values)),
                Err(err) => not_opened(&err),
            })
        });
        let said = said.map_err(|err| format!("{err}\nafter {done}"))?;
        counts.add(match said {
            Said::Rows(Ok(rows)) if rows.is_empty() => "query: no rows",
            Said::Rows(Ok(_)) => "query: rows",
            Said::Rows(Err(Answer::Invalid)) => "query: computing failed",
            Said::Rows(Err(answer)) => return Err(format!("{answer:?}\nafter {done}")),
            _ => "query: refused at installation",
        });
        Ok(done)
    }

    /// Preview a batch, and mostly save it.
    fn batch(&mut self, rng: &mut Rng, counts: &mut Counts) -> Result<String> {
        let schema = self.twins[0].schema.clone();
        let rows = self.twins[0].rows()?;
        let (mut steps, mut statements) = (Vec::new(), Vec::new());
        self.asked.clear();
        if rng.percent(60) {
            steps = random_batch(rng, &schema, &rows, &self.rights)
                .into_iter()
                .map(BatchStep::Row)
                .collect();
            if rng.percent(4)
                && let BatchStep::Row(step) = &mut steps[0]
            {
                step.key[0] = Value::UInt64(OTHER_SPACE);
            }
            if rng.percent(25) {
                self.collide(rng, &mut steps)?;
            }
        }
        if steps.is_empty() || rng.percent(15) {
            for _ in 0..1 + usize::from(rng.percent(20)) {
                let statement = random_statement(rng, &schema, &self.rights);
                self.asked.push(statement.table);
                let (types, params): (Vec<_>, Vec<_>) = statement.params.into_iter().unzip();
                steps.push(BatchStep::Sql {
                    statement: statements.len(),
                    params,
                });
                statements.push(Query::new(&statement.sql, &types));
            }
        }
        let batch = ChangeBatch { steps };
        let done = format!("{batch:#?}\n    {statements:#?}");
        let context = |err| format!("{err}\nafter {done}");
        let package = Package {
            statements: &statements,
            ..Package::default()
        };
        let open = |twin: &mut Twin| -> Opened {
            if statements.is_empty() {
                // One that was opened with other rights, perhaps.
                return Ok(twin.app.take().expect("is open"));
            }
            twin.store().open_app(APP, package)
        };
        let is_statement = |at: &usize| matches!(batch.steps[*at], BatchStep::Sql { .. });
        let count = batch.steps.len();
        let parts: Vec<_> = (1..count).filter(is_statement).chain([count]).collect();
        let said = self.compare(counts, &parts, |twin, part| {
            let app = match open(twin) {
                Ok(app) => app,
                Err(err) => return Ok(not_opened(&err)),
            };
            let steps = batch.steps[..part].to_vec();
            let said = app.preview(ChangeBatch { steps });
            let said = said.and_then(|answer| answer.wait());
            twin.app = Some(app);
            Ok(Said::Preview(said))
        });
        let said = said.map_err(context)?;
        counts.add(match &said {
            Said::NotOpened(_) => "statement: refused at installation",
            Said::Preview(Ok(Previewed::Changes(changes))) if changes.is_empty() => {
                "preview: nothing to change"
            }
            Said::Preview(Ok(Previewed::Changes(_))) => "preview: changes",
            Said::Preview(Ok(Previewed::Conflict(_))) => "preview: conflict",
            Said::Preview(Ok(Previewed::Rejected(_))) => "preview: rejected",
            _ => "preview: computing failed",
        });
        match &said {
            Said::Preview(Ok(Previewed::Rejected(Reject::Denied))) => {
                counts.add("rejected: denied");
            }
            Said::Preview(Ok(Previewed::Rejected(Reject::Full))) => counts.add("rejected: full"),
            _ => {}
        }
        if matches!(said, Said::NotOpened(_)) || rng.percent(20) {
            return Ok(done);
        }
        self.number += 1;
        let answer = self.submit(self.number, &batch, counts).map_err(context)?;
        let fits = match (&said, &answer) {
            (Said::Preview(Ok(Previewed::Changes(_))), Ok(Submitted::Committed { .. })) => true,
            (Said::Preview(Ok(Previewed::Conflict(a))), Ok(Submitted::Conflict(b))) => a == b,
            (Said::Preview(Ok(Previewed::Rejected(a))), Ok(Submitted::Rejected(b))) => a == b,
            (Said::Preview(Err(a)), Err(b)) => a == b,
            _ => false,
        };
        if !fits {
            return Err(context(format!("preview {said:#?}\nbut then {answer:#?}")));
        }
        if let Ok(Submitted::Committed { .. }) = answer {
            counts.add("saved");
            let changed = !matches!(&said, Said::Preview(Ok(Previewed::Changes(changes))) if changes.is_empty());
            if changed {
                self.saved.push((self.number, batch, statements));
                self.check_rows()
                    .map_err(|err| format!("{err}\nafter {done}"))?;
            }
        }
        Ok(done)
    }

    /// Give a new row the key or a value of a hidden one.
    fn collide(&self, rng: &mut Rng, steps: &mut [BatchStep]) -> Result {
        let twin = &self.twins[rng.below(2)];
        let rows = twin.rows()?;
        for step in steps {
            let BatchStep::Row(step) = step else {
                continue;
            };
            let mut tables = self.rights.tables.iter();
            let schema = &self.twins[0].schema;
            let is_it = |no| schema.table(no).unwrap().name == step.table;
            let Some(rights) = tables.find(|rights| is_it(rights.table)) else {
                continue;
            };
            let hidden = rows[&rights.table].values();
            let hidden = hidden.filter(|row| !self.rights.sees(rights.table, row));
            let hidden: Vec<_> = hidden.collect();
            if step.op == Op::Delete || hidden.is_empty() {
                continue;
            }
            let row = *rng.pick(&hidden);
            if step.op == Op::Insert && rng.percent(60) {
                step.key = row[..2].to_vec();
            } else {
                step.key[0] = row[0].clone();
                let columns = &schema.table(rights.table).unwrap().columns;
                for (name, value) in &mut step.set {
                    let position = columns.iter().position(|column| column.name == *name);
                    let Some(position) = position else {
                        continue;
                    };
                    if row[position] != Value::Null {
                        *value = row[position].clone();
                    }
                }
            }
        }
        Ok(())
    }

    fn submit(
        &mut self,
        number: u64,
        batch: &ChangeBatch,
        counts: &mut Counts,
    ) -> Result<std::result::Result<Submitted, Answer>> {
        let said = self.compare(counts, &[0], |twin, _| {
            let answer = twin.app().submit(SESSION, number, batch.clone());
            let answer = answer.and_then(|answer| answer.wait());
            Ok(Said::Submitted(answer.map(|answer| match answer {
                Submitted::Committed { .. } => Submitted::Committed {
                    version: 0,
                    change: None,
                },
                other => other,
            })))
        })?;
        match said {
            Said::Submitted(answer) => Ok(answer),
            _ => Err("not an answer to a batch".into()),
        }
    }

    /// The app must see the same in both stores, whatever it has written.
    ///
    /// A row that it changes can become visible for other rights that it had or will have. If the row
    /// had hidden columns with different values, this is the end of the run.
    fn check_rows(&mut self) -> Result {
        let [one, other] = [self.twins[0].rows()?, self.twins[1].rows()?];
        let schema = &self.twins[0].schema;
        let same = |rights: &Rights| seen(schema, rights, &one) == seen(schema, rights, &other);
        if !same(&self.rights) {
            return Err("the app sees different rows afterwards".into());
        }
        let now = seen(schema, &self.rights, &one);
        self.changed = self.visible != now;
        self.visible = now;
        self.is_over = !self.kinds.iter().all(same);
        Ok(())
    }

    fn repeat(&mut self, rng: &mut Rng, counts: &mut Counts) -> Result<String> {
        self.asked.clear();
        if self.saved.is_empty() {
            return Ok(String::new());
        }
        let (number, batch, statements) = rng.pick(&self.saved).clone();
        let done = format!("repeat number {number}");
        if statements.is_empty() {
            let answer = self.submit(number, &batch, counts)?;
            if !matches!(answer, Ok(Submitted::Committed { .. })) {
                return Err(format!("{answer:?}\nafter {done}"));
            }
            counts.add("repeated");
        }
        Ok(done)
    }

    /// Give the hidden columns of a row other values in one of the stores.
    fn change_values(&mut self, rng: &mut Rng, no: TableNo, key: &Key) -> Result {
        let twin = &mut self.twins[rng.below(2)];
        let before = twin.rows()?;
        let mut after = before.clone();
        let table = twin.schema.table(no).unwrap();
        let original = self.kinds.iter().filter_map(|rights| rights.table(no));
        let read: Vec<_> = original
            .flat_map(|rights| rights.read.iter().copied())
            .collect();
        let row = after.get_mut(&no).and_then(|rows| rows.get_mut(key));
        let row = row.ok_or("a row that does not exist")?;
        for (column, value) in table.columns.iter().zip(row) {
            let is_hidden = !read.contains(&column.name.as_str()) && column.name != "space";
            let is_text = matches!(
                column.ty,
                ColumnType::Text { .. } | ColumnType::Bytes { .. }
            );
            if is_hidden && is_text {
                *value = random_value(rng, column);
            }
        }
        let steps = towards(&twin.schema, &before, &after);
        let mut rows = Reference::with_rows(&twin.schema, before.clone());
        let change = Change::new(&twin.schema, steps.clone());
        let applies = change.is_ok_and(|change| rows.apply(&change).is_ok());
        let same = (self.kinds.iter()).all(|rights| {
            seen(&twin.schema, rights, &before) == seen(&twin.schema, rights, &after)
        });
        if applies && same && !steps.is_empty() {
            return twin.write(&steps, &self.roles);
        }
        Ok(())
    }

    /// Change a row again and again until the app has used all of its bytes. Then delete another row
    /// and do it once more. How often this works must not depend on what the app does not see.
    fn fill(&mut self, rng: &mut Rng, counts: &mut Counts) -> Result<String> {
        self.asked.clear();
        let schema = self.twins[0].schema.clone();
        let rows = self.twins[0].rows()?;
        let rights = rng.pick(self.rights.tables);
        let visible = rows[&rights.table].iter();
        let mut visible: Vec<_> = visible
            .filter(|(_, row)| self.rights.sees(rights.table, row))
            .map(|(key, _)| key.clone())
            .collect();
        let is_small = self.twins[0].limits.app < ByteLimits::LARGE.app;
        if !is_small || visible.len() < 2 || rights.update.is_empty() {
            return Ok("nothing to fill".into());
        }
        let changed = visible.swap_remove(rng.below(visible.len()));
        let deleted = rng.pick(&visible).clone();
        let table = schema.table(rights.table).unwrap();
        let name = *rng.pick(rights.update);
        let column = table.columns.iter().find(|column| column.name == name);
        let column = column.ok_or("an unknown column")?;
        // `NULL` is never in the way of another row.
        let value = if column.nullable {
            Value::Null
        } else {
            random_value(rng, column)
        };
        let step = |op, key: &Key, set| {
            BatchStep::Row(RowStep {
                table: table.name.clone(),
                op,
                key: key.0.clone(),
                set,
                add: vec![],
                expect: vec![],
            })
        };
        let update = ChangeBatch {
            steps: vec![step(Op::Update, &changed, vec![(name.into(), value)])],
        };
        let delete = ChangeBatch {
            steps: vec![step(Op::Delete, &deleted, vec![])],
        };
        let done = format!("{update:?} again and again, then {delete:?}");
        let context = |err| format!("{err}\nafter {done}");
        self.change_values(rng, rights.table, &deleted)?;
        for name in [
            "filled until nothing more fitted",
            "filled again after deleting a row",
        ] {
            for _ in 0..40 {
                self.number += 1;
                match self.submit(self.number, &update, counts).map_err(context)? {
                    Ok(Submitted::Committed { .. }) => {}
                    Ok(Submitted::Rejected(Reject::Full)) => {
                        counts.add(name);
                        break;
                    }
                    _ => {
                        self.check_rows().map_err(context)?;
                        return Ok(done);
                    }
                }
            }
            self.number += 1;
            let answer = self.submit(self.number, &delete, counts).map_err(context)?;
            if !matches!(answer, Ok(Submitted::Committed { .. })) {
                break;
            }
        }
        self.check_rows().map_err(context)?;
        Ok(done)
    }

    /// Other apps come, change and go in one of the stores.
    fn change_others(&mut self, rng: &mut Rng, number: usize) -> Result {
        let twin = &mut self.twins[number];
        let other = id(10 + rng.below(3));
        if twin.others.contains(&other) && rng.percent(50) {
            twin.others.remove(&other);
            return twin.store().remove(other).map_err(text);
        }
        let grant = everything(&twin.schema);
        let mut indexes = Vec::new();
        for _ in 0..rng.below(4) {
            let (_, table) = *rng.pick(&twin.schema.tables().collect::<Vec<_>>());
            let columns = table.columns.iter().filter(|column| column.indexable);
            let columns: Vec<_> = columns.map(|column| column.name.as_str()).collect();
            let start = rng.below(columns.len());
            let end = columns.len().min(start + 1 + rng.below(3));
            indexes.push(Index::new(&table.name, &columns[start..end]));
        }
        let package = Package {
            indexes: &indexes,
            ..Package::default()
        };
        let store = twin.store();
        if twin.others.contains(&other) {
            store.change_grant(other, &grant).map_err(text)?;
            store.open_app(other, package).map_err(text)?;
        } else {
            store.install(other, &grant, package).map_err(text)?;
            twin.others.insert(other);
        }
        Ok(())
    }

    /// The rows that are only in one of the stores, for a message.
    fn differences(&self) -> String {
        if self.twins.iter().any(|twin| twin.observer.is_none()) {
            return "a store could not reopen".into();
        }
        let [Ok(one), Ok(other)] = [0, 1].map(|number| self.twins[number].rows()) else {
            return "the rows cannot be read".into();
        };
        let mut text = format!("other apps: {:?}", [0, 1].map(|no| &self.twins[no].others));
        for change in difference(&one, &other) {
            text += &format!(
                "\n{:?} {:?}: {:?} and {:?}",
                change.table, change.key.0, change.old, change.new
            );
        }
        text
    }

    fn step(&mut self, rng: &mut Rng, counts: &mut Counts) -> Result<String> {
        counts.calls += 1;
        let number = rng.below(2);
        match rng.below(100) {
            0..30 => self.query(rng, counts),
            30..70 => self.batch(rng, counts),
            70..72 => self.repeat(rng, counts),
            72..77 => self.fill(rng, counts),
            77..79 => {
                let rights = *rng.pick(&self.kinds);
                self.rights = rights;
                for twin in &mut self.twins {
                    twin.watch = None;
                    let grant = twin.grant(&rights);
                    twin.store().change_grant(APP, &grant).map_err(text)?;
                }
                counts.add("rights changed");
                Ok(format!("change the rights to {rights:?}"))
            }
            79..81 => {
                let writer = Some(Role::Writer);
                let roles = [None, Some(Role::Reader), writer, writer, writer];
                let (space, role) = (rng.below(2), *rng.pick(&roles));
                self.set_role(space, role)?;
                counts.add("role changed");
                Ok(format!("change the role in {} to {role:?}", SPACES[space]))
            }
            81..92 => {
                if self.change_hidden(rng, number)? {
                    counts.add("hidden rows changed");
                }
                Ok(format!("change something hidden in store {number}"))
            }
            92..98 => {
                counts.add("other app changed");
                self.change_others(rng, number)?;
                let twin = &mut self.twins[number];
                let (person, role) = (
                    PersonKey::from_u64_id(2 + rng.next() % 3),
                    Some(Role::Reader),
                );
                let set = twin.store().pretend_role(SPACES[0], person, role);
                set.map_err(text)?;
                if !twin.has_other_space {
                    let created = twin
                        .store()
                        .create_test_space(OTHER_SPACE, TestSpace::at(&OTHER, &ME));
                    created.map_err(text)?;
                    twin.has_other_space = true;
                }
                Ok(format!("change another app in store {number}"))
            }
            _ => {
                counts.add("store opened again");
                self.twins[number].open_again()?;
                Ok(format!("open store {number} again"))
            }
        }
    }
}

/// Queries about what no app may see.
const PROBES: [&str; 14] = [
    "SELECT * FROM tasks",
    "SELECT * FROM samples",
    "SELECT * FROM lists",
    "SELECT note FROM tasks",
    "SELECT count(*) FROM tasks WHERE votes > 1",
    "SELECT code FROM samples WHERE large = 1",
    "SELECT 1 FROM lists WHERE name = 'a'",
    "SELECT * FROM frt_apps",
    "SELECT count(*) FROM frt_usage",
    "SELECT space FROM frt_members",
    "SELECT * FROM frt_nothing",
    "SELECT x.title FROM tasks AS x, frt_outbox AS y",
    "SELECT id / (votes - votes) FROM tasks",
    "SELECT CAST(title AS BIGINT) FROM tasks",
];

/// The steps that make one set of rows into another.
fn towards(schema: &Schema, from: &Tables, to: &Tables) -> Vec<Step> {
    let steps = difference(from, to).into_iter().map(|change| {
        let table = schema.table(change.table).unwrap();
        let columns = || (0..table.columns.len() as u16).map(ColumnNo);
        let others = || columns().filter(|no| !table.key.contains(no));
        let value = |row: &Row, no: ColumnNo| row[usize::from(no.0)].clone();
        let (op, set) = match (&change.old, &change.new) {
            (Some(old), Some(new)) => {
                let changed = others().filter(|no| value(old, *no) != value(new, *no));
                (Op::Update, changed.map(|no| (no, value(new, no))).collect())
            }
            (_, Some(new)) => (
                Op::Insert,
                others().map(|no| (no, value(new, no))).collect(),
            ),
            (_, None) => (Op::Delete, Vec::new()),
        };
        Step {
            table: change.table,
            key: change.key,
            op,
            set,
            add: vec![],
            expect: vec![],
        }
    });
    steps.collect()
}

/// The visible rows are identical. Only the host knows how much memory is in
/// use, who owns the other views and where the two global limits are.
fn memory_pressure(schema: &Schema, mib: usize) -> Result {
    use fdb::{Error as Fdb, MemoryLimitScope, SqlSession};
    use frt_store::bundle::Change as LiveChange;
    use frt_store::schema::StoreSchema;
    use frt_store::store::Settings;
    use std::sync::Arc;

    // Needs a view with all rows. A list would not.
    const LIVE: &str = "SELECT DISTINCT id, note FROM tasks";
    const ROWS: usize = 2048;
    let dir = TempDir::new();
    let settings = Settings {
        memory_limit_bytes: mib << 20,
        view_memory_limit_bytes: mib << 20,
        log: Arc::new(|_, _| {}),
        ..Settings::default()
    };
    let tables = StoreSchema::new(schema.clone(), crate::apps::defaults()).map_err(text)?;
    let store = Store::open_unsynced(dir.path(), tables, ME.clone(), settings).map_err(text)?;
    let grant = everything(schema);
    let hidden = [AppId(mib as u64), AppId(mib as u64 + 1)];
    for id in hidden {
        store.install(id, &grant, &[]).map_err(text)?;
    }
    let package = Package {
        queries: &[Query::new(
            "SELECT length(string_agg(note, '')) FROM tasks",
            &[],
        )],
        live: &[Query::new(LIVE, &[])],
        ..Package::default()
    };
    let app = store.install(APP, &grant, package).map_err(text)?;
    let held = store
        .run_unlimited(Box::new(move |db| {
            let sql = format!(
                "INSERT INTO tasks (space, id, title, note)
            SELECT 1, n, CAST(n AS VARCHAR), '{}' FROM generate_series(1, {ROWS}) AS s(n)",
                "x".repeat(1024)
            );
            SqlSession::new(Arc::clone(db)).execute(&sql)?;
            let mut held = db.memory_manager().reserve("another query", None);
            held.try_grow((mib << 20) - (128 << 10))?;
            fdb::Result::Ok(held)
        }))
        .ok_or("closed during setup")?
        .map_err(text)?;
    if ask(&app, 0, &[]) != Err(Answer::Busy) {
        return Err("global query pressure did not give Busy".into());
    }
    drop(held);
    if ask(&app, 0, &[]) != Ok(vec![vec![Value::Int64((ROWS * 1024) as i64)]]) {
        return Err("query failed after releasing memory".into());
    }

    // Fill the global pool with views in two other users, keeping both
    // below their personal limits. The next identical view cannot fit.
    let names = store
        .run_unlimited(Box::new(move |db| {
            let mut names = vec![];
            for i in 0..64 {
                let mut session = SqlSession::new(Arc::clone(db));
                let user = hidden[i % 2].0;
                session.set_user(Some(&format!("app_{user}")))?;
                let name = format!("private_{user}_{i}");
                let sql = format!("CREATE MATERIALIZED VIEW {name} IN MEMORY AS {LIVE}");
                match session.execute(&sql) {
                    Ok(_) => names.push(name),
                    Err(Fdb::MemoryLimitExceeded {
                        scope: MemoryLimitScope::GlobalViewPool,
                        ..
                    }) => break,
                    Err(err) => return Err(err),
                }
            }
            Ok(names)
        }))
        .ok_or("closed while filling view memory")?
        .map_err(text)?;
    let (wake, ready) = std::sync::mpsc::channel();
    let group = app
        .open_group(move || {
            let _ = wake.send(());
        })
        .map_err(|answer| format!("{answer:?}"))?;
    let snapshot = || -> Result<LiveChange> {
        let live = group.add(0, &[]).map_err(|answer| format!("{answer:?}"))?;
        ready.recv_timeout(Duration::from_secs(10)).map_err(text)?;
        let mut bundle = group.take().map_err(|answer| format!("{answer:?}"))?;
        if bundle.parts.len() != 1 || bundle.parts[0].live != live {
            return Err("unexpected live parts under memory pressure".into());
        }
        Ok(bundle.parts.remove(0).change)
    };
    match snapshot()? {
        LiveChange::Ended(Answer::Busy) => {}
        LiveChange::Ended(answer) => {
            return Err(format!("global view pressure gave {answer:?}, not Busy"));
        }
        _ => return Err("the view pool was full, but there are rows".into()),
    }
    store
        .run_unlimited(Box::new(move |db| {
            names
                .iter()
                .try_for_each(|name| db.drop_view(name).map(drop))
        }))
        .ok_or("closed while releasing view memory")?
        .map_err(text)?;
    match snapshot()? {
        LiveChange::Snapshot(rows) if rows.iter().map(|b| b.num_rows()).sum::<usize>() == ROWS => {
            Ok(())
        }
        _ => Err("live query failed after releasing memory".into()),
    }
}

/// 5 to 14 random calls.
pub fn run(schema: &Schema, seed: u64, counts: &mut Counts) -> Result {
    // One deterministic pair per simulation, alongside the random pairs.
    if counts.calls == 0 {
        memory_pressure(schema, 64)?;
        memory_pressure(schema, 80)?;
    }
    let mut rng = Rng::new(!seed);
    let count = 5 + rng.below(10);
    let steps = Seeded::some(&mut rng, count);
    Seeded::play(steps, |steps| {
        let mut pair = Pair::new(&mut Rng::new(seed), schema)?;
        pair.compare_live(counts)?;
        let mut done = vec![format!("with one of {:?}", pair.kinds)];
        for step in steps {
            if pair.is_over {
                break;
            }
            let said = pair.step(&mut Rng::new(step.seed), counts);
            done.push(
                said.map_err(|err| format!("{}\n{err}\n{}", done.join("\n"), pair.differences()))?,
            );
            pair.compare_live(counts)
                .map_err(|err| format!("{}\n{err}", done.join("\n")))?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables;

    /// Only a few, because each run creates two databases. The program does the rest.
    #[test]
    fn an_app_cannot_tell_the_stores_apart() {
        let schema = tables::schema().with_row_limit(1 << 20);
        let mut counts = Counts::default();
        for seed in 0..25 {
            run(&schema, seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert!(counts.happened["saved"] > 5, "{counts:?}");
    }
}
