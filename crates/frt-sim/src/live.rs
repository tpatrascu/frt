//! Random live queries of an app, compared with new queries.
//!
//! The app keeps its rows only with what the bundles contain. After each bundle, a new query with
//! its rights must find the same rows. While the store reads the rows of one query, this program
//! already writes the next changes, so both happen in any order.
//!
//! Each run happens three times: with lists that share sources without contents, with a view for each
//! list, and with the store in another process. The app must get the same whenever it has everything.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use frt_store::answer::Answer;
use frt_store::bundle::{Bundle, Change, LiveId};
use frt_sync::schema::{ColumnType, Schema};
use frt_sync::value::Value;

use crate::apps::RIGHTS;
use crate::live_link::{
    Here, Link, PATIENCE, QUERIES, Result, Rows, Setup, There, Write, add, wait_for_views,
};
use crate::rng::Rng;

const STEPS: usize = 40;

#[derive(Default)]
pub struct Counts {
    pub steps: u64,
    commits: u64,
    submissions: u64,
    races: u64,
    retries: u64,
    bundles: u64,
    snapshots: u64,
    deltas: u64,
    changed: u64,
    /// The app has asked for other values before it had the rows for the last ones.
    changed_early: u64,
    removed: u64,
    equal: u64,
    undone: u64,
    told: u64,
    not_told: u64,
    kinds: BTreeMap<&'static str, u64>,
    twice: u64,
    nan: u64,
    minus_zero: u64,
    null: u64,
}

impl Counts {
    pub fn all(&self) -> Vec<(&'static str, u64)> {
        let mut all = vec![
            ("commits", self.commits),
            ("bundles", self.bundles),
            ("snapshots", self.snapshots),
            ("deltas", self.deltas),
            ("queries with other values", self.changed),
            (
                "queries with other values before the first rows",
                self.changed_early,
            ),
            ("queries removed", self.removed),
            ("queries like another one", self.equal),
            ("changes undone before a bundle", self.undone),
            ("commits that the app was told of", self.told),
            ("commits that do not concern the app", self.not_told),
            ("rows that are there several times", self.twice),
            ("rows with NaN", self.nan),
            ("rows with -0.0", self.minus_zero),
            ("rows with NULL", self.null),
        ];
        let names = QUERIES.iter().map(|(kind, ..)| *kind);
        for name in names {
            if all.iter().all(|(known, _)| *known != name) {
                all.push((name, self.kinds.get(name).copied().unwrap_or(0)));
            }
        }
        all.push(("app submissions", self.submissions));
        all
    }

    pub fn writer_counts(&self) -> [(&'static str, u64); 2] {
        [
            ("writer races", self.races),
            ("writer retries", self.retries),
        ]
    }

    pub fn too_rare(&self) -> Vec<&'static str> {
        let rare = self.all().into_iter().filter(|(_, count)| *count < 100);
        rare.map(|(name, _)| name).collect()
    }

    fn look_at(&mut self, rows: &Rows) {
        for (row, count) in rows {
            self.twice += u64::from(*count > 1);
            let has = |test: fn(&Value) -> bool| u64::from(row.iter().any(test));
            self.nan += has(|value| {
                matches!(value, Value::Float64(n) if n.is_nan())
                    || matches!(value, Value::Float32(n) if n.is_nan())
            });
            self.minus_zero +=
                has(|value| *value == Value::Float64(-0.0) || *value == Value::Float32(-0.0));
            self.null += has(|value| *value == Value::Null);
        }
    }
}

fn random_value(rng: &mut Rng, ty: &ColumnType) -> Value {
    if rng.percent(12) {
        return Value::Null;
    }
    let number = rng.below(5) as i64 - 1;
    match ty {
        ColumnType::Bool => Value::Bool(number > 1),
        ColumnType::Int32 => Value::Int32(number as i32),
        ColumnType::Int64 => Value::Int64(number),
        ColumnType::UInt64 => Value::UInt64(number.unsigned_abs()),
        ColumnType::Float32 => {
            Value::Float32(*rng.pick(&[0.0, -0.0, f32::NAN, 1.5, f32::NEG_INFINITY]))
        }
        ColumnType::Float64 => {
            Value::Float64(*rng.pick(&[0.0, -0.0, f64::NAN, -f64::NAN, 1.5, f64::INFINITY]))
        }
        ColumnType::Timestamp => Value::Timestamp(number * 1_000_001),
        ColumnType::Text { .. } => Value::Text((*rng.pick(&["", "a", "b'", "\\'"])).into()),
        ColumnType::Bytes { .. } => Value::Bytes(rng.pick(&[&b""[..], b"\0", b"'x"]).to_vec()),
    }
}

/// One change of a row. The database must not know the others, so no index is unique.
fn random_write(rng: &mut Rng, schema: &Schema) -> Write {
    let tables: Vec<_> = schema.tables().collect();
    let (_, table) = tables[*rng.pick(&[0, 1, 1, 1, 2, 2])];
    let key = table.key.iter().map(|no| table.column(*no).unwrap());
    let key: Vec<_> = (key.enumerate())
        .map(|(position, column)| match (&column.ty, position) {
            (_, 0) => Value::UInt64(1 + rng.below(2) as u64),
            (ColumnType::UInt64, _) => Value::UInt64(rng.below(6) as u64),
            _ => Value::Text((*rng.pick(&["a", "b", "c", "d", "e"])).into()),
        })
        .collect();
    let rest = &table.columns[key.len()..];
    let mut values = key.clone();
    let test = |from: usize| {
        let names = table.columns[..key.len()].iter().enumerate();
        let tests = names.map(|(no, column)| format!("{} = ${}", column.name, no + from));
        tests.collect::<Vec<_>>().join(" AND ")
    };
    match rng.below(5) {
        0 => (
            format!("DELETE FROM {} WHERE {}", table.name, test(1)),
            values,
        ),
        1 => {
            let column = rng.pick(rest);
            let mut value = random_value(rng, &column.ty);
            while value == Value::Null && !column.nullable {
                value = random_value(rng, &column.ty);
            }
            values.push(value);
            let (name, no) = (&column.name, values.len());
            let sql = format!("UPDATE {} SET {name} = ${no} WHERE {}", table.name, test(1));
            (sql, values)
        }
        _ => {
            for column in rest {
                let mut value = random_value(rng, &column.ty);
                while value == Value::Null && !column.nullable {
                    value = random_value(rng, &column.ty);
                }
                values.push(value);
            }
            let names: Vec<_> = table.columns.iter().map(|c| c.name.as_str()).collect();
            let places: Vec<_> = (1..=names.len()).map(|no| format!("${no}")).collect();
            let set: Vec<_> = (rest.iter())
                .map(|column| format!("{0} = excluded.{0}", column.name))
                .collect();
            let keys = &names[..key.len()];
            let sql = format!(
                "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT ({}) DO UPDATE SET {}",
                table.name,
                names.join(", "),
                places.join(", "),
                keys.join(", "),
                set.join(", ")
            );
            (sql, values)
        }
    }
}

/// A live query, as the app knows it.
struct Live {
    number: usize,
    /// The values that the rows belong to.
    shown: Vec<Value>,
    /// Other values that the app has asked for. The next snapshot has them.
    wanted: Option<Vec<Value>>,
    rows: Option<Rows>,
}

struct World<'a> {
    link: &'a mut dyn Link,
    schema: &'a Schema,
    /// What `told` was after the last bundle.
    told_before: usize,
    /// The positions in [`QUERIES`] of the queries of the app.
    known: Vec<usize>,
    lives: BTreeMap<LiveId, Live>,
    version: u64,
    lists_as_views: bool,
    /// What the app had each time when nothing was missing, and the bundles after single commits.
    record: Vec<Recorded>,
    /// The changes in the last bundle.
    last: Vec<(LiveId, Rows)>,
}

#[derive(Debug, PartialEq)]
enum Recorded {
    Rows(Vec<(LiveId, Rows)>),
    /// The changes of each query.
    Bundle(Vec<(LiveId, Rows)>),
}

impl World<'_> {
    fn random_values(&self, rng: &mut Rng, number: usize) -> Vec<Value> {
        let (kind, _, types) = QUERIES[self.known[number]];
        let values = types.iter().map(|ty| match random_value(rng, ty) {
            Value::Null | Value::Int64(-1) if kind == "LIMIT" => Value::Int64(2),
            value => value,
        });
        values.collect()
    }

    fn take(&mut self, counts: &mut Counts) -> Result<usize> {
        let told = self.link.told();
        if told > self.told_before + 1 {
            return Err("the app was told twice before a bundle".into());
        }
        let bundle = self.link.take();
        // The store can tell of the next change already, but not of one that is in the bundle.
        self.told_before = self.link.told();
        let bundle = bundle?;
        self.last.clear();
        for part in &bundle.parts {
            if let Change::Delta(batch) = &part.change {
                let mut rows = Rows::new();
                add(&mut rows, batch)?;
                self.last.push((part.live, rows));
            }
        }
        self.apply(bundle, counts)
    }

    /// Returns the number of parts.
    fn apply(&mut self, bundle: Bundle, counts: &mut Counts) -> Result<usize> {
        counts.bundles += 1;
        if bundle.version < self.version {
            return Err(format!("version {} after {}", bundle.version, self.version));
        }
        self.version = bundle.version;
        let count = bundle.parts.len();
        let mut last = None;
        for part in bundle.parts {
            if last.replace(part.live) > Some(part.live) {
                return Err("the parts are not sorted".into());
            }
            let unknown = || format!("a part for {:?}, which is gone", part.live);
            let live = self.lives.get_mut(&part.live).ok_or_else(unknown)?;
            match part.change {
                Change::Snapshot(batches) => {
                    counts.snapshots += 1;
                    if let Some(values) = live.wanted.take() {
                        live.shown = values;
                    } else if live.rows.is_some() {
                        return Err(format!("a snapshot for no reason of {:?}", part.live));
                    }
                    let rows = live.rows.insert(Rows::new());
                    batches.iter().try_for_each(|batch| add(rows, batch))?;
                }
                Change::Delta(batch) => {
                    counts.deltas += 1;
                    let rows = live.rows.as_mut().ok_or("changes before the rows")?;
                    if batch.num_rows() == 0 {
                        return Err("changes without rows".into());
                    }
                    add(rows, &batch)?;
                }
                Change::Ended(answer) => {
                    let sql = QUERIES[self.known[live.number]].1;
                    return Err(format!("{sql} {:?} has ended: {answer:?}", live.shown));
                }
            }
        }
        // Nobody else writes, so a new query reads the same version.
        for live in self.lives.values() {
            let Some(rows) = &live.rows else {
                continue;
            };
            let expected = self.link.ask(live.number, &live.shown)?;
            if *rows != expected {
                let sql = QUERIES[self.known[live.number]].1;
                return Err(format!(
                    "{sql} {:?} has the rows {rows:#?}\ninstead of {expected:#?}",
                    live.shown
                ));
            }
            counts.look_at(rows);
        }
        Ok(count)
    }

    fn is_settled(&self) -> bool {
        (self.lives.values()).all(|live| live.rows.is_some() && live.wanted.is_none())
    }

    /// Take bundles until all rows are there and up to date.
    fn settle(&mut self, counts: &mut Counts) -> Result {
        let begin = Instant::now();
        loop {
            // At least once, for the commits before.
            self.take(counts)?;
            if self.is_settled() {
                let rows = self.lives.iter();
                let rows = rows.filter_map(|(id, live)| Some((*id, live.rows.clone()?)));
                self.record.push(Recorded::Rows(rows.collect()));
                return Ok(());
            }
            if begin.elapsed() > PATIENCE {
                return Err("the rows of a query do not come".into());
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Whether the app is told of a commit, exactly if it changes something for it.
    fn watch(&mut self, rng: &mut Rng, counts: &mut Counts) -> Result {
        self.settle(counts)?;
        if self.take(counts)? != 0 {
            return Err("there is something new without a commit".into());
        }
        // Only those that somebody uses.
        let used: BTreeSet<_> = (self.lives.values())
            .map(|live| {
                let in_source = |no: &usize| {
                    self.lists_as_views || !taken_out(self.known[live.number]).contains(no)
                };
                let values = live.shown.iter().enumerate();
                let values = values.filter(|(no, _)| in_source(no));
                (
                    live.number,
                    values.map(|(_, value)| value).collect::<Vec<_>>(),
                )
            })
            .collect();
        wait_for_views(self.link, used.len())?;
        let before = self.link.told();
        self.link.write(vec![random_write(rng, self.schema)])?;
        counts.commits += 1;
        let mut changed = false;
        for live in self.lives.values() {
            changed |= live.rows.as_ref() != Some(&self.link.ask(live.number, &live.shown)?);
        }
        if changed {
            counts.told += 1;
            let begin = Instant::now();
            while self.link.told() == before {
                if begin.elapsed() > PATIENCE {
                    return Err("the app was not told of a change".into());
                }
                std::thread::yield_now();
            }
            if self.take(counts)? == 0 {
                return Err("the app was told, but there is nothing".into());
            }
            self.record.push(Recorded::Bundle(self.last.clone()));
        } else {
            counts.not_told += 1;
            let parts = self.take(counts)?;
            let told = self.link.told();
            if parts != 0 || told != before {
                return Err("the app has noticed a commit that does not concern it".into());
            }
        }
        Ok(())
    }

    /// Change rows and make it undone, without a bundle in between.
    fn undo(&mut self, rng: &mut Rng, counts: &mut Counts) -> Result {
        self.settle(counts)?;
        let first = [("tasks", "votes"), ("samples", "small")];
        let (table, column) = first[rng.below(2)];
        let by = 1 + rng.below(3) as i64;
        for sign in ['+', '-'] {
            // `NULL` stays, and the key does not change.
            let sql = format!("UPDATE {table} SET {column} = {column} {sign} {by}");
            self.link.write(vec![(sql, Vec::new())])?;
            counts.commits += 1;
        }
        if self.take(counts)? != 0 {
            return Err("a change that was undone is in a bundle".into());
        }
        counts.undone += 1;
        Ok(())
    }

    fn step(&mut self, step: usize, rng: &mut Rng, counts: &mut Counts) -> Result {
        counts.steps += 1;
        let ids: Vec<_> = self.lives.keys().copied().collect();
        let refused = |answer: Answer| format!("a call was refused: {answer:?}");
        match rng.below(100) {
            0..=39 => {
                let writes = 1 + rng.below(4);
                self.link.write(
                    (0..writes)
                        .map(|_| random_write(rng, self.schema))
                        .collect(),
                )?;
                counts.commits += 1;
            }
            40..=59 if ids.len() < 8 => {
                // An equal query shares the view, and has to begin in the middle of its changes.
                let (number, shown) = match ids.is_empty() || rng.percent(50) {
                    true => {
                        let number = rng.below(self.known.len());
                        (number, self.random_values(rng, number))
                    }
                    false => {
                        counts.equal += 1;
                        let other = &self.lives[rng.pick(&ids)];
                        let values = other.wanted.as_ref().unwrap_or(&other.shown);
                        (other.number, values.clone())
                    }
                };
                let live = self.link.add(number, &shown).map_err(refused)?;
                *counts
                    .kinds
                    .entry(QUERIES[self.known[number]].0)
                    .or_default() += 1;
                let live = self.lives.insert(
                    live,
                    Live {
                        number,
                        shown,
                        wanted: None,
                        rows: None,
                    },
                );
                if live.is_some() {
                    return Err("two queries have the same number".into());
                }
                self.link.submit(step as u64)?;
                counts.submissions += 1;
                counts.commits += 1;
                // While its rows are read.
                for _ in 0..rng.below(6) {
                    self.link.write(vec![random_write(rng, self.schema)])?;
                    counts.commits += 1;
                }
            }
            60..=69 if !ids.is_empty() => {
                let id = *rng.pick(&ids);
                let number = self.lives[&id].number;
                let values = self.random_values(rng, number);
                self.link.change(id, &values).map_err(refused)?;
                let live = self.lives.get_mut(&id).unwrap();
                counts.changed += 1;
                if live.rows.is_none() {
                    counts.changed_early += 1;
                }
                live.wanted = Some(values);
            }
            70..=75 if !ids.is_empty() => {
                let id = *rng.pick(&ids);
                self.link.remove(id);
                self.lives.remove(&id);
                counts.removed += 1;
                if self.link.change(id, &[]) != Err(Answer::NotFound) {
                    return Err("a removed query can be changed".into());
                }
            }
            76..=81 => self.watch(rng, counts)?,
            82..=84 => self.undo(rng, counts)?,
            _ => {
                self.take(counts)?;
            }
        }
        Ok(())
    }
}

/// The parameters of a query that the store compares itself, so that lists with other values share
/// a source.
fn taken_out(query: usize) -> &'static [usize] {
    match query {
        0 | 4 => &[0],
        1 | 3 => &[0, 1],
        _ => &[],
    }
}

pub fn run(schema: &Schema, seed: u64, counts: &mut Counts) -> Result {
    let expected = run_with(schema, seed, Form::Shared, counts)?;
    for form in [Form::Views, Form::Process] {
        let found =
            run_with(schema, seed, form, counts).map_err(|err| format!("{form:?}: {err}"))?;
        match expected
            .iter()
            .zip(&found)
            .find(|(one, other)| one != other)
        {
            Some((one, other)) => {
                return Err(format!(
                    "{:?}: {one:#?}\n{form:?}: {other:#?}",
                    Form::Shared
                ));
            }
            None if expected.len() != found.len() => {
                return Err(format!("{form:?}: the run is different"));
            }
            None => {}
        }
    }
    Ok(())
}

/// How the app reaches the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// Lists share sources without contents.
    Shared,
    /// Each list has a view.
    Views,
    /// Like `Shared`, but the store is in another process.
    Process,
}

fn run_with(schema: &Schema, seed: u64, form: Form, counts: &mut Counts) -> Result<Vec<Recorded>> {
    let mut rng = Rng::new(seed);
    let setup = Setup {
        query_threads: 1 + rng.below(4),
        housekeeping_pause: Duration::from_millis(rng.below(20) as u64),
        lists_as_views: form == Form::Views,
        rights: match rng.percent(50) {
            true => 0,
            false => rng.below(RIGHTS.len()),
        },
    };
    let (mut link, known): (Box<dyn Link>, _) = match form {
        Form::Shared | Form::Views => {
            let (link, known) = Here::open(schema, &setup)?;
            (Box::new(link), known)
        }
        Form::Process => {
            let (link, known) = There::open(&setup, seed)?;
            (Box::new(link), known)
        }
    };
    let mut world = World {
        link: &mut *link,
        schema,
        told_before: 0,
        known,
        lives: BTreeMap::new(),
        version: 0,
        lists_as_views: setup.lists_as_views,
        record: Vec::new(),
        last: Vec::new(),
    };
    let result = (1..=STEPS)
        .try_for_each(|step| world.step(step, &mut rng, counts))
        .and_then(|()| world.settle(counts));
    let record = std::mem::take(&mut world.record);
    let (races, retries) = link.close()?;
    counts.races += races;
    counts.retries += retries;
    if races != 0 || retries != 0 {
        return Err(format!("{races} writer races, {retries} retries"));
    }
    result?;
    Ok(record)
}
