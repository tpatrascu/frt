//! Random bundles for a [`LiveTable`], compared with a sorted map (`--test app-table`).
//!
//! After every bundle, all rows, their order and positions, the reported changes, the memory in use
//! and the released batches must be as expected. A part of the bundles is prepared by a second
//! thread, and a part is wrong and must change nothing. Then follow [ranges of a long
//! list](crate::app_window).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU8;
use std::sync::OnceLock;

use arrow_array::cast::AsArray;
use arrow_array::types::{
    Float32Type, Float64Type, Int32Type, Int64Type, TimestampMicrosecondType, UInt64Type,
};
use arrow_array::{Array, Int64Array, RecordBatch};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::local::LocalTable;
use fdb_query::types::{ColumnDef, DataType, ScalarType, Value};
use frt_app::{
    Batch, BatchId, Bundle, BundleError, Change, ChangeSummary, ChangedRow, Column, ColumnMask,
    LiveTable, OrdValue, Preparation, Row, Version, Worker,
};

use crate::app_window;
use crate::rng::Rng;
use crate::shorten::Seeded;

macro_rules! counts {
    ($($name:ident: $text:literal),* $(,)?) => {
        /// How often something happened.
        #[derive(Debug, Default)]
        pub struct Counts {
            pub steps: u64,
            $(pub $name: u64,)*
        }

        impl Counts {
            pub fn all(&self) -> Vec<(&'static str, u64)> {
                vec![$(($text, self.$name)),*]
            }

            fn add(&mut self, other: &Self) {
                self.steps += other.steps;
                $(self.$name += other.$name;)*
            }
        }
    };
}

counts! {
    snapshots: "snapshots",
    resets: "resets",
    deltas: "changes",
    inserted: "rows inserted",
    updated: "rows updated",
    moved: "rows moved",
    removed: "rows removed",
    cancelled: "rows whose changes cancel out",
    prepared: "bundles from the second thread",
    outdated: "prepared bundles that were overtaken",
    refused: "wrong bundles",
    kept: "batches that stayed in place",
    emptied: "batches released when mostly unused",
    window_moves: "ranges moved",
    window_jumps: "jumps in a long list",
    window_gaps: "ranges that did not bring enough rows",
}

impl Counts {
    pub fn too_rare(&self) -> Vec<&'static str> {
        let rare = self.all().into_iter().filter(|(_, count)| *count < 100);
        rare.map(|(name, _)| name).collect()
    }
}

/// A row with a column of each type.
enum Item {}

type Key = (u64, i64);

const NAMES: [&str; 10] = [
    "space", "id", "score", "title", "done", "seen", "tags", "ratio", "data", "number",
];
const SCORE: usize = 2;
const TITLE: usize = 3;

const fn column(index: usize, data_type: DataType, nullable: bool) -> Column {
    Column {
        name: NAMES[index],
        data_type,
        nullable,
    }
}

impl Row for Item {
    type Key = Key;
    type OrderKey = OrdValue<Option<f64>>;
    type Borrowed<'a> = Vec<Value>;

    const COLUMNS: &'static [Column] = &[
        column(0, DataType::UInt64, false),
        column(1, DataType::Int64, false),
        column(SCORE, DataType::Float64, true),
        column(TITLE, DataType::VarChar, true),
        column(4, DataType::Bool, false),
        column(5, DataType::Timestamp, false),
        column(
            6,
            DataType::List {
                elem: ScalarType::VarChar,
                depth: NonZeroU8::MIN,
            },
            true,
        ),
        column(7, DataType::Float32, true),
        column(8, DataType::VarBytes, true),
        column(9, DataType::Int32, true),
    ];

    /// Reads every column, so that nothing is compared by the code that is tested.
    fn borrow(batch: &RecordBatch, row: usize) -> Vec<Value> {
        let columns = batch.columns().iter();
        columns.map(|column| value_at(column, row)).collect()
    }

    fn key_at(batch: &RecordBatch, row: usize) -> Key {
        let space = batch.column(0).as_primitive::<UInt64Type>();
        let id = batch.column(1).as_primitive::<Int64Type>();
        (space.value(row), id.value(row))
    }

    fn order_key_at(batch: &RecordBatch, row: usize) -> Self::OrderKey {
        let scores = batch.column(SCORE).as_primitive::<Float64Type>();
        OrdValue(scores.is_valid(row).then(|| scores.value(row)))
    }
}

fn value_at(array: &dyn Array, row: usize) -> Value {
    use arrow_schema::DataType as Arrow;
    if array.is_null(row) {
        return Value::Null;
    }
    match array.data_type() {
        Arrow::Boolean => Value::Bool(array.as_boolean().value(row)),
        Arrow::Int32 => Value::Int32(array.as_primitive::<Int32Type>().value(row)),
        Arrow::Int64 => Value::Int64(array.as_primitive::<Int64Type>().value(row)),
        Arrow::UInt64 => Value::UInt64(array.as_primitive::<UInt64Type>().value(row)),
        Arrow::Float32 => Value::Float32(array.as_primitive::<Float32Type>().value(row)),
        Arrow::Float64 => Value::Float64(array.as_primitive::<Float64Type>().value(row)),
        Arrow::Timestamp(..) => {
            Value::Timestamp(array.as_primitive::<TimestampMicrosecondType>().value(row))
        }
        Arrow::Utf8View => Value::VarChar(array.as_string_view().value(row).into()),
        Arrow::BinaryView => Value::VarBytes(array.as_binary_view().value(row).into()),
        Arrow::List(_) => {
            let items = array.as_list::<i32>().value(row);
            list(
                (0..items.len())
                    .map(|item| value_at(&items, item))
                    .collect(),
            )
        }
        other => unreachable!("no column has the type {other}"),
    }
}

fn list(values: Vec<Value>) -> Value {
    Value::List {
        elem: ScalarType::VarChar,
        depth: NonZeroU8::MIN,
        values,
    }
}

/// `==` of [`Value`] could treat zeros and `NaN` in its own way.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Float32(a), Value::Float32(b)) => a.to_bits() == b.to_bits(),
        (Value::Float64(a), Value::Float64(b)) => a.to_bits() == b.to_bits(),
        _ => a == b,
    }
}

fn same_row(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
}

fn key_of(row: &[Value]) -> Key {
    match row {
        [Value::UInt64(space), Value::Int64(id), ..] => (*space, *id),
        _ => unreachable!("every row has a key"),
    }
}

/// `NULL` comes last, and negative numbers are sorted the other way round by their bits.
fn by_score(a: &[Value], b: &[Value]) -> Ordering {
    let place = |row: &[Value]| match row[SCORE] {
        Value::Float64(score) if score.is_sign_negative() => (0, !score.to_bits()),
        Value::Float64(score) => (1, score.to_bits()),
        _ => (2, 0),
    };
    place(a).cmp(&place(b)).then(key_of(a).cmp(&key_of(b)))
}

fn table() -> LocalTable {
    let columns = Item::COLUMNS.iter();
    let columns =
        columns.map(|column| ColumnDef::new(column.name, column.data_type, column.nullable));
    LocalTable::new("items", columns.collect())
}

/// Rows with weights.
type Weighted = Vec<(Vec<Value>, i64)>;

/// A bundle as the test knows it.
struct Sent {
    batches: Vec<SentBatch>,
}

struct SentBatch {
    id: Option<BatchId>,
    rows: Weighted,
}

/// What the table should contain.
struct World {
    rng: Rng,
    version: u64,
    next_batch: u64,
    rows: BTreeMap<Key, Vec<Value>>,
    /// The batch that each row is still in, if it was not copied.
    places: BTreeMap<Key, BatchId>,
    /// The number of rows of each batch that the table keeps.
    held: BTreeMap<BatchId, usize>,
    /// Must be released by now.
    released: BTreeSet<BatchId>,
    needs_snapshot: bool,
    counts: Counts,
}

fn worker() -> &'static Worker {
    static WORKER: OnceLock<Worker> = OnceLock::new();
    WORKER.get_or_init(|| Worker::new().expect("a thread"))
}

pub fn run(seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let count = 5 + rng.below(25);
    let steps = Seeded::some(&mut rng, count);
    let mut done = Counts::default();
    Seeded::play(steps, |steps| {
        done = play(steps)?;
        Ok(())
    })?;
    counts.add(&done);
    app_window::run(rng.next(), counts)
}

fn play(steps: &[Seeded]) -> Result<Counts, String> {
    let mut table = LiveTable::<Item>::new();
    let mut world = World {
        rng: Rng::new(0),
        version: 1,
        next_batch: 1,
        rows: BTreeMap::new(),
        places: BTreeMap::new(),
        held: BTreeMap::new(),
        released: BTreeSet::new(),
        needs_snapshot: true,
        counts: Counts::default(),
    };
    for (number, step) in steps.iter().enumerate() {
        world.rng = Rng::new(step.seed);
        world.counts.steps += 1;
        let at = |err| format!("step {number}: {err}");
        world.step(&mut table).map_err(at)?;
        world.compare(&mut table).map_err(at)?;
    }
    Ok(world.counts)
}

impl World {
    fn step(&mut self, table: &mut LiveTable<Item>) -> Result<(), String> {
        self.version += self.rng.below(3) as u64;
        if self.rng.percent(8) {
            return self.refuse(table);
        }
        if self.needs_snapshot || self.rng.percent(8) {
            let keep = self.rng.percent(50);
            return self.snapshot(table, keep);
        }
        if self.rng.percent(4) {
            return self.reset(table);
        }
        self.delta(table)
    }

    // The bundles.

    fn reset(&mut self, table: &mut LiveTable<Item>) -> Result<(), String> {
        self.counts.resets += 1;
        let summary = self.apply(table, Change::Reset)?;
        self.rows.clear();
        self.places.clear();
        self.released
            .extend(std::mem::take(&mut self.held).into_keys());
        self.needs_snapshot = true;
        self.expect_replaced(&summary)
    }

    fn snapshot(&mut self, table: &mut LiveTable<Item>, keep: bool) -> Result<(), String> {
        self.counts.snapshots += 1;
        let mut rows = match keep {
            true => self.rows.clone(),
            false => BTreeMap::new(),
        };
        let long = self.rng.percent(60);
        for _ in 0..self.size() {
            let row = self.row(long);
            rows.insert(key_of(&row), row);
        }
        let mut weighted: Weighted = rows.values().map(|row| (row.clone(), 1)).collect();
        if self.rng.percent(20) {
            self.cancel(&mut weighted, long);
        }
        let sent = self.send(weighted);
        let batches = self.batches(&sent);
        let summary = self.apply(table, Change::Snapshot(batches))?;
        self.places.clear();
        self.released
            .extend(std::mem::take(&mut self.held).into_keys());
        self.rows = rows;
        self.needs_snapshot = false;
        let all = self.rows.keys().copied().collect();
        self.store(table, &sent, &all);
        self.expect_replaced(&summary)
    }

    fn delta(&mut self, table: &mut LiveTable<Item>) -> Result<(), String> {
        self.counts.deltas += 1;
        let (weighted, next) = self.change();
        let sent = self.send(weighted);
        let batches = self.batches(&sent);
        let summary = self.apply(table, Change::Delta(batches))?;
        self.changed(table, &sent, next, &summary)
    }

    /// Compare what the table reports with the rows before and after, and take over the new ones.
    fn changed(
        &mut self,
        table: &LiveTable<Item>,
        sent: &Sent,
        next: BTreeMap<Key, Vec<Value>>,
        summary: &ChangeSummary<Key>,
    ) -> Result<(), String> {
        let mut expected = BTreeMap::new();
        let mut placed = BTreeSet::new();
        let keys: BTreeSet<_> = self.rows.keys().chain(next.keys()).copied().collect();
        for key in keys {
            let change = match (self.rows.get(&key), next.get(&key)) {
                (Some(old), Some(new)) => {
                    let pairs = old.iter().zip(new).enumerate();
                    let changed = pairs.filter(|(_, (old, new))| !same(old, new));
                    let columns: ColumnMask = changed.map(|(column, _)| column).collect();
                    if columns.is_empty() {
                        continue;
                    }
                    self.counts.updated += 1;
                    self.counts.moved += u64::from(columns.contains(SCORE));
                    ChangedRow::Updated { key, columns }
                }
                (None, _) => {
                    self.counts.inserted += 1;
                    ChangedRow::Inserted { key }
                }
                (_, None) => {
                    self.counts.removed += 1;
                    ChangedRow::Removed { key }
                }
            };
            self.places.remove(&key);
            if next.contains_key(&key) {
                placed.insert(key);
            }
            expected.insert(key, change);
        }
        self.rows = next;
        self.store(table, sent, &placed);
        let mut reported = BTreeMap::new();
        for row in &summary.rows {
            if reported.insert(*row.key(), row.clone()).is_some() {
                return Err(format!("{:?} is reported twice", row.key()));
            }
        }
        if reported != expected || summary.replaced {
            return Err(format!("reported {reported:?}\nexpected {expected:?}"));
        }
        self.expect_version(summary)
    }

    /// A bundle that cannot be applied, and must leave everything as it is.
    fn refuse(&mut self, table: &mut LiveTable<Item>) -> Result<(), String> {
        self.counts.refused += 1;
        let (mut weighted, _) = self.change();
        let mut missed = true;
        let mut version = self.version;
        let known = !self.rows.is_empty();
        let sent = match self.rng.below(5) {
            0 if table.version().is_some_and(|shown| shown.0 > 0) && !self.needs_snapshot => {
                version = table.version().map_or(0, |shown| shown.0 - 1);
                missed = false;
                self.send(weighted)
            }
            1 if known => {
                // Removes a row that has other values than this.
                let key = self.known_key();
                let mut row = self.rows[&key].clone();
                row[TITLE] = Value::VarChar("never used".into());
                weighted.retain(|(row, _)| key_of(row) != key);
                weighted.push((row, -1));
                self.send(weighted)
            }
            2 if known => {
                let key = self.known_key();
                weighted.retain(|(row, _)| key_of(row) != key);
                weighted.push((self.rows[&key].clone(), 1));
                self.send(weighted)
            }
            3 => {
                let mut row = self.row(false);
                row[1] = Value::Int64(-1);
                weighted.push((row, 1 + 1));
                self.send(weighted)
            }
            _ => {
                let mut row = self.row(false);
                row[1] = Value::Int64(-1);
                weighted.push((row, -1));
                self.send(weighted)
            }
        };
        let bundle = Bundle {
            version: Version(version),
            change: Change::Delta(self.batches(&sent)),
        };
        let result = match self.rng.percent(30) {
            false => table.apply_bundle(bundle),
            true => table
                .prepare_update(bundle, worker(), || {})
                .and_then(|preparation| table.commit_prepared(preparation.finish())),
        };
        let Err(error) = result else {
            return Err("a wrong bundle was applied".into());
        };
        if (error == BundleError::NeedsSnapshot) != self.needs_snapshot {
            return Err(format!("unexpected: {error}"));
        }
        let arrived = sent.batches.iter().filter_map(|batch| batch.id);
        self.released.extend(arrived);
        self.needs_snapshot |= missed;
        Ok(())
    }

    /// Apply a bundle, directly or through the worker.
    fn apply(
        &mut self,
        table: &mut LiveTable<Item>,
        change: Change,
    ) -> Result<ChangeSummary<Key>, String> {
        let version = Version(self.version);
        let bundle = Bundle { version, change };
        let text = |error: BundleError| format!("refused: {error}");
        if self.rng.percent(70) {
            return table.apply_bundle(bundle).map_err(text);
        }
        self.counts.prepared += 1;
        if !matches!(bundle.change, Change::Delta(_)) && self.rng.percent(30) {
            // Another snapshot is prepared first, and this bundle overtakes it.
            self.counts.outdated += 1;
            let row = self.row(true);
            let other = self.send(vec![(row, 1)]);
            let first = Bundle {
                version,
                change: Change::Snapshot(self.batches(&other)),
            };
            let first = table.prepare_update(first, worker(), || {}).map_err(text)?;
            let early = Bundle {
                version,
                change: Change::Delta(Vec::new()),
            };
            if table.apply_bundle(early) != Err(BundleError::Preparing) {
                return Err("a change did not wait for the update before it".into());
            }
            self.released
                .extend(other.batches.iter().filter_map(|batch| batch.id));
            // The later one can be prepared as well, and both have the same rows as their base then.
            let (summary, later) = match self.rng.percent(50) {
                true => (None, Some(table.prepare_update(bundle, worker(), || {}))),
                false => (Some(table.apply_bundle(bundle)), None),
            };
            match table.commit_prepared(first.finish()) {
                Err(BundleError::Outdated) => {}
                other => return Err(format!("an old update was not refused: {other:?}")),
            }
            let commit =
                |later: Result<Preparation<Item>, _>| table.commit_prepared(later?.finish());
            let summary = summary.or_else(|| later.map(commit));
            return summary.expect("one of the two").map_err(text);
        }
        let preparation = table
            .prepare_update(bundle, worker(), || {})
            .map_err(text)?;
        // The old rows must still be there.
        self.compare_rows(table)?;
        table.commit_prepared(preparation.finish()).map_err(text)
    }

    // What they consist of.

    fn size(&mut self) -> usize {
        match self.rng.below(10) {
            0 => 0,
            1..=5 => 1 + self.rng.below(5),
            6 | 7 => 20 + self.rng.below(60),
            _ => 200 + self.rng.below(200),
        }
    }

    fn key(&mut self) -> Key {
        (self.rng.below(3) as u64, self.rng.below(250) as i64)
    }

    fn known_key(&mut self) -> Key {
        let at = self.rng.below(self.rows.len());
        *self.rows.keys().nth(at).expect("below the number of rows")
    }

    /// Mostly different long texts, so that some hundred rows are a large batch.
    fn text(&mut self, long: bool) -> String {
        let len = match long {
            true => 200 + self.rng.below(400),
            // Up to 12 bytes, a text is stored in another way.
            false => self.rng.below(16),
        };
        let letter = *self.rng.pick(&['a', 'b', 'é']);
        letter.to_string().repeat(len)
    }

    fn value(&mut self, column: usize, long: bool) -> Value {
        if Item::COLUMNS[column].nullable && self.rng.percent(15) {
            return Value::Null;
        }
        match column {
            // Few different scores, so that many rows have the same.
            SCORE => Value::Float64(match self.rng.below(12) {
                0 => -0.0,
                1 => 0.0,
                2 => f64::NAN,
                3 => -f64::NAN,
                4 => f64::NEG_INFINITY,
                _ => self.rng.below(40) as f64 / 4.0 - 5.0,
            }),
            TITLE => Value::VarChar(self.text(long)),
            4 => Value::Bool(self.rng.percent(50)),
            5 => Value::Timestamp(self.rng.below(5) as i64 - 2),
            6 => {
                let count = self.rng.below(3);
                let items = (0..count).map(|_| match self.rng.percent(20) {
                    true => Value::Null,
                    false => Value::VarChar(self.text(false)),
                });
                list(items.collect())
            }
            7 => Value::Float32(*self.rng.pick(&[0.0, -0.0, f32::NAN, 1.5])),
            8 => Value::VarBytes(self.text(false).into_bytes()),
            _ => Value::Int32(self.rng.below(3) as i32),
        }
    }

    fn row(&mut self, long: bool) -> Vec<Value> {
        let (space, id) = self.key();
        let key = [Value::UInt64(space), Value::Int64(id)];
        let rest = (key.len()..NAMES.len()).map(|column| self.value(column, long));
        key.iter().cloned().chain(rest).collect()
    }

    /// Weighted rows that change the table, and the rows after it.
    fn change(&mut self) -> (Weighted, BTreeMap<Key, Vec<Value>>) {
        let long = self.rng.percent(60);
        let mut next = self.rows.clone();
        let mut weighted = Weighted::new();
        let mut used = BTreeSet::new();
        let removes = *self.rng.pick(&[5, 20, 60, 95]);
        // Sometimes most rows disappear, so that batches become nearly unused.
        let count = match removes {
            95 => self.rows.len(),
            _ => self.size(),
        };
        for _ in 0..count {
            let key = match !self.rows.is_empty() && self.rng.percent(70) {
                true => self.known_key(),
                false => self.key(),
            };
            if !used.insert(key) {
                continue;
            }
            let old = self.rows.get(&key).cloned();
            let new = match &old {
                Some(_) if self.rng.percent(removes) => None,
                Some(old) => {
                    let mut new = old.clone();
                    for _ in 0..1 + self.rng.below(3) {
                        let column = 2 + self.rng.below(NAMES.len() - 2);
                        new[column] = self.value(column, long);
                    }
                    Some(new)
                }
                None => {
                    let mut new = self.row(long);
                    (new[0], new[1]) = (Value::UInt64(key.0), Value::Int64(key.1));
                    Some(new)
                }
            };
            weighted.extend(old.map(|row| (row, -1)));
            if let Some(new) = new {
                weighted.push((new.clone(), 1));
                next.insert(key, new);
            } else {
                next.remove(&key);
            }
        }
        if self.rng.percent(30) {
            self.cancel(&mut weighted, long);
        }
        (weighted, next)
    }

    /// Add changes that cancel out, also of rows that change.
    fn cancel(&mut self, weighted: &mut Weighted, long: bool) {
        for _ in 0..1 + self.rng.below(5) {
            self.counts.cancelled += 1;
            let mut row = self.row(long);
            if !weighted.is_empty() && self.rng.percent(60) {
                let at = self.rng.below(weighted.len());
                let other = &weighted[at].0;
                if self.rng.percent(50) {
                    row = other.clone();
                } else {
                    (row[0], row[1]) = (other[0].clone(), other[1].clone());
                }
            }
            let weight = 1 + self.rng.below(2) as i64;
            weighted.push((row.clone(), weight));
            weighted.push((row.clone(), -weight));
            weighted.push((row, 0));
        }
    }

    /// Shuffle the rows, and divide them into batches.
    fn send(&mut self, mut weighted: Weighted) -> Sent {
        for at in (1..weighted.len()).rev() {
            weighted.swap(at, self.rng.below(at + 1));
        }
        let mut batches = Vec::new();
        for left in (0..1 + self.rng.below(3)).rev() {
            let count = match left {
                0 => weighted.len(),
                _ => self.rng.below(weighted.len() + 1),
            };
            let id = self.rng.percent(85).then(|| {
                self.next_batch += 1;
                BatchId(self.next_batch)
            });
            let rows = weighted.drain(..count).collect();
            batches.push(SentBatch { id, rows });
        }
        Sent { batches }
    }

    fn batches(&mut self, sent: &Sent) -> Vec<Batch> {
        let batches = sent.batches.iter();
        batches.map(|batch| self.batch(batch)).collect()
    }

    fn batch(&mut self, sent: &SentBatch) -> Batch {
        // Sometimes it is a part of a larger one, whose other rows do not belong to it.
        let (before, after) = match self.rng.percent(30) {
            true => (self.rng.below(70), self.rng.below(3)),
            false => (0, 0),
        };
        let other = self.row(true);
        let mut rows = vec![other.clone(); before];
        rows.extend(sent.rows.iter().map(|(row, _)| row.clone()));
        rows.extend(vec![other; after]);
        let rows = table().batch(rows).expect("valid rows");
        let rows = rows.slice(before, sent.rows.len());
        let plain = sent.rows.iter().all(|(_, weight)| *weight == 1);
        let rows = if plain && self.rng.percent(50) {
            ExecBatch::new(rows)
        } else {
            let weights = sent.rows.iter().map(|(_, weight)| *weight);
            let weights = Int64Array::from_iter_values(weights);
            ExecBatch::with_weights(rows, weights).expect("a weight for each row")
        };
        Batch { id: sent.id, rows }
    }

    // What must be true.

    /// Work out which batches stay in use after a bundle that has put these rows into the table.
    fn store(&mut self, table: &LiveTable<Item>, sent: &Sent, placed: &BTreeSet<Key>) {
        let in_use: BTreeSet<_> = table.chunks().filter_map(|chunk| chunk.batch).collect();
        let mut found = BTreeSet::new();
        for batch in &sent.batches {
            let mut keys = BTreeSet::new();
            for (row, weight) in &batch.rows {
                let key = key_of(row);
                // The first of several equal rows counts, whatever its weight is.
                let is_new = *weight != 0
                    && placed.contains(&key)
                    && same_row(row, &self.rows[&key])
                    && found.insert(key);
                if is_new {
                    keys.insert(key);
                }
            }
            let Some(id) = batch.id else { continue };
            let bytes: usize = batch.rows.iter().map(|(row, _)| text_bytes(row)).sum();
            // Everything but the long texts needs less than 200 bytes per row.
            let small = bytes + batch.rows.len() * 200 < 64 * 1024;
            let large = bytes >= 64 * 1024;
            let stays = match (small, large) {
                (true, _) => false,
                (_, true) => true,
                // Too close to say, so believe the table.
                _ => in_use.contains(&id),
            };
            if stays && keys.len() * 4 >= batch.rows.len() && !keys.is_empty() {
                self.counts.kept += 1;
                self.held.insert(id, batch.rows.len());
                self.places.extend(keys.into_iter().map(|key| (key, id)));
            } else {
                self.released.insert(id);
            }
        }
        let mut live = BTreeMap::<BatchId, usize>::new();
        for id in self.places.values() {
            *live.entry(*id).or_default() += 1;
        }
        let sparse = |id: &BatchId, total: &usize| live.get(id).copied().unwrap_or(0) * 4 < *total;
        let sparse: Vec<_> = self
            .held
            .iter()
            .filter(|(id, total)| sparse(id, total))
            .collect();
        let sparse: BTreeSet<_> = sparse.into_iter().map(|(id, _)| *id).collect();
        self.counts.emptied += sparse.len() as u64;
        self.held.retain(|id, _| !sparse.contains(id));
        self.places.retain(|_, id| !sparse.contains(id));
        self.released.extend(sparse);
    }

    fn expect_replaced(&self, summary: &ChangeSummary<Key>) -> Result<(), String> {
        if !summary.replaced || !summary.rows.is_empty() {
            return Err(format!(
                "not all rows are reported as replaced: {summary:?}"
            ));
        }
        self.expect_version(summary)
    }

    fn expect_version(&self, summary: &ChangeSummary<Key>) -> Result<(), String> {
        match summary.version.0 == self.version {
            true => Ok(()),
            false => Err(format!(
                "version {:?}, not {}",
                summary.version, self.version
            )),
        }
    }

    fn compare(&mut self, table: &mut LiveTable<Item>) -> Result<(), String> {
        self.compare_rows(table)?;
        if table.needs_snapshot() != self.needs_snapshot {
            return Err(format!("needs a snapshot: {}", table.needs_snapshot()));
        }
        // The worker frees old rows after a commit. When it has done something else, that is over.
        let mut other = LiveTable::<Item>::new();
        let reset = Bundle::reset(Version(0));
        let last = other.prepare_update(reset, worker(), || {});
        drop(last.map_err(|error| error.to_string())?.finish());
        let released = table.take_released();
        let count = released.len();
        let released: BTreeSet<_> = released.into_iter().collect();
        let expected = std::mem::take(&mut self.released);
        if released != expected || released.len() != count {
            return Err(format!("released {released:?}, expected {expected:?}"));
        }
        let mut held = BTreeMap::new();
        for chunk in table.chunks() {
            held.extend(chunk.batch.map(|id| (id, chunk.total_rows)));
        }
        match held == self.held {
            true => Ok(()),
            false => Err(format!("uses {held:?}, expected {:?}", self.held)),
        }
    }

    fn compare_rows(&mut self, table: &LiveTable<Item>) -> Result<(), String> {
        table.check()?;
        let mut expected: Vec<_> = self.rows.values().collect();
        expected.sort_by(|a, b| by_score(a, b));
        if table.len() != expected.len() {
            return Err(format!(
                "{} rows instead of {}",
                table.len(),
                expected.len()
            ));
        }
        let mut rows = table.rows(0..usize::MAX);
        for (position, expected) in expected.iter().enumerate() {
            let key = key_of(expected);
            let (found, row) = rows.next().ok_or("too few rows")?;
            if *found != key || !same_row(&row, expected) {
                return Err(format!("{row:?} at {position} instead of {expected:?}"));
            }
            if table.position_of(&key) != Some(position) || table.key_at(position) != Some(&key) {
                return Err(format!("{key:?} is not at {position}"));
            }
        }
        for _ in 0..3 {
            let key = self.key();
            let expected = self.rows.get(&key);
            let found = table.get(&key);
            let fits = match (&found, expected) {
                (Some(found), Some(expected)) => same_row(found, expected),
                (found, expected) => found.is_none() && expected.is_none(),
            };
            if !fits || table.contains(&key) != expected.is_some() {
                return Err(format!("{key:?} is {found:?} instead of {expected:?}"));
            }
        }
        match table.at(table.len()) {
            None => Ok(()),
            Some(row) => Err(format!("a row behind the last one: {row:?}")),
        }
    }
}

/// Only what is in the long texts for sure.
fn text_bytes(row: &[Value]) -> usize {
    match &row[TITLE] {
        Value::VarChar(text) if text.len() > 12 => text.len(),
        _ => 0,
    }
}
