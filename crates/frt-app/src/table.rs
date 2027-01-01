//! The result of a live query, which follows its changes.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use arrow_array::RecordBatch;
use arrow_schema::SchemaRef;
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::Value;

use crate::btree::CountedBTree;
use crate::bundle::{BatchId, Bundle, BundleError, Change, ChangeSummary, ChangedRow, Version};
use crate::chunk::{Arrived, Chunk, MAX_SMALL_CHUNKS, Place, Releases, store};
use crate::row::{ColumnMask, Row, schema_of};

/// The rows of a live query, found by key and by position.
///
/// Rows are borrowed, so none can be kept beyond the next bundle. The memory behind it may contain
/// something else by then. Whoever needs a value longer copies it, usually the key:
///
/// ```
/// # use frt_app::{Bundle, LiveTable, Row};
/// fn apply<R: Row>(table: &mut LiveTable<R>, key: &R::Key, bundle: Bundle) {
///     let row = table.get(key);
///     drop(row);
///     table.apply_bundle(bundle).unwrap();
/// }
/// ```
///
/// ```compile_fail,E0502
/// # use frt_app::{Bundle, LiveTable, Row};
/// fn apply<R: Row>(table: &mut LiveTable<R>, key: &R::Key, bundle: Bundle) {
///     let row = table.get(key);
///     table.apply_bundle(bundle).unwrap();
///     drop(row);
/// }
/// ```
///
/// **After an error,** the table shows the same rows as before. But it lacks a change now, so it
/// [needs a snapshot](LiveTable::needs_snapshot) and refuses other changes until then.
pub struct LiveTable<R: Row> {
    /// Shared with the thread that prepares an update, and with nobody else.
    pub(crate) state: Arc<State<R>>,
    pub(crate) status: Status,
    /// The number of the last update that was prepared. All of them can have the same state as
    /// their base, and only the last one may be shown.
    pub(crate) last_prepared: u64,
    schema: SchemaRef,
    releases: Arc<Releases>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    /// Shows its version and accepts changes.
    Current,
    /// An update is being prepared. The next change must wait for it.
    Preparing,
    /// Has missed something, or never had rows.
    NeedsSnapshot,
}

/// Everything that a bundle changes.
pub(crate) struct State<R: Row> {
    version: Option<Version>,
    /// A free place is `None` and gets used again.
    chunks: Vec<Option<Chunk>>,
    by_key: HashMap<R::Key, RowRef>,
    order: CountedBTree<(R::OrderKey, R::Key), ()>,
}

/// Where a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowRef {
    chunk: u32,
    row: u32,
}

/// Memory of a table. See [`LiveTable::chunks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkInfo {
    /// The batch that it belongs to, or `None` for memory of the app.
    pub batch: Option<BatchId>,
    pub live_rows: usize,
    pub total_rows: usize,
}

/// Batches with the checked rows of a bundle, before it is known whether they can be applied.
pub(crate) struct Incoming {
    version: Version,
    change: IncomingChange,
}

enum IncomingChange {
    Snapshot(Vec<Arrived>),
    Delta(Vec<Arrived>),
    Reset,
}

impl<R: Row> Default for LiveTable<R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: Row> LiveTable<R> {
    /// An empty table that waits for its first snapshot.
    pub fn new() -> Self {
        const {
            let columns = R::COLUMNS.len();
            assert!(columns > 0, "a live query needs a column");
            assert!(
                columns <= ColumnMask::MAX_COLUMNS,
                "a live query has too many columns"
            );
        }
        Self {
            state: Arc::new(State::empty(None)),
            status: Status::NeedsSnapshot,
            last_prepared: 0,
            schema: schema_of::<R>(),
            releases: Arc::default(),
        }
    }

    /// The version of the last bundle.
    pub fn version(&self) -> Option<Version> {
        self.state.version
    }

    /// Whether changes are refused until a snapshot comes: at the beginning, after a reset, and
    /// after an error.
    pub fn needs_snapshot(&self) -> bool {
        self.status == Status::NeedsSnapshot
    }

    pub fn len(&self) -> usize {
        self.state.by_key.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains(&self, key: &R::Key) -> bool {
        self.state.by_key.contains_key(key)
    }

    pub fn get(&self, key: &R::Key) -> Option<R::Borrowed<'_>> {
        self.state.row(key)
    }

    /// The row at a position, counted from 0.
    pub fn at(&self, position: usize) -> Option<R::Borrowed<'_>> {
        self.state.row(self.key_at(position)?)
    }

    pub fn key_at(&self, position: usize) -> Option<&R::Key> {
        let ((_, key), ()) = self.state.order.get_at(position)?;
        Some(key)
    }

    /// What the row at a position is sorted by.
    pub fn order_key_at(&self, position: usize) -> Option<&R::OrderKey> {
        let ((order, _), ()) = self.state.order.get_at(position)?;
        Some(order)
    }

    pub fn position_of(&self, key: &R::Key) -> Option<usize> {
        let state = &self.state;
        let (batch, row) = state.place(*state.by_key.get(key)?);
        let entry = (R::order_key_at(batch, row), key.clone());
        state.order.position_of(&entry)
    }

    /// The rows at some positions, in order. Positions behind the last row are left out.
    pub fn rows(
        &self,
        positions: Range<usize>,
    ) -> impl Iterator<Item = (&R::Key, R::Borrowed<'_>)> {
        let entries = self
            .state
            .order
            .iter_at(positions.start)
            .take(positions.len());
        entries.filter_map(|((_, key), ())| Some((key, self.state.row(key)?)))
    }

    /// The batches that the table does not use anymore since the last call. The store wants to know
    /// them with the next `Take`.
    pub fn take_released(&mut self) -> Vec<BatchId> {
        self.releases.take()
    }

    /// A copy of one row, which stays as it is after the next bundle.
    pub(crate) fn copy_row(&self, key: &R::Key) -> Result<Option<RecordBatch>, BundleError> {
        let Some(&at) = self.state.by_key.get(key) else {
            return Ok(None);
        };
        let (batch, row) = self.state.place(at);
        let copy = Chunk::copy(&self.schema, &[(batch, vec![row as u32])])?;
        Ok(Some(copy.batch))
    }

    /// All rows but those to leave out, for a view that keeps them. Never memory that the store
    /// shares, because the view does not say when it no longer reads it.
    pub(crate) fn own_batches(
        &self,
        leave_out: impl Fn(&R::Key) -> bool,
        leaves_any: bool,
    ) -> Result<Vec<RecordBatch>, BundleError> {
        let mut batches = Vec::new();
        for chunk in self.state.chunks.iter().flatten() {
            let mut rows = chunk.rows();
            if leaves_any {
                rows.retain(|&row| !leave_out(&R::key_at(&chunk.batch, row as usize)));
            }
            if rows.len() == chunk.batch.num_rows() && chunk.batch_id().is_none() {
                batches.push(chunk.batch.clone());
            } else if !rows.is_empty() {
                batches.push(Chunk::copy(&self.schema, &[(&chunk.batch, rows)])?.batch);
            }
        }
        Ok(batches)
    }

    /// All values of the row at a position, for tools and tests.
    pub fn values_at(&self, position: usize) -> Option<Vec<Value>> {
        let at = self.state.by_key.get(self.key_at(position)?)?;
        let (batch, row) = self.state.place(*at);
        let mut rows = Vec::new();
        let one = ExecBatch::new(batch.slice(row, 1));
        one.append_rows(&mut rows).ok()?;
        rows.pop()
    }

    /// The memory of the rows, for tools and tests.
    pub fn chunks(&self) -> impl Iterator<Item = ChunkInfo> {
        self.state.chunks.iter().flatten().map(|chunk| ChunkInfo {
            batch: chunk.batch_id(),
            live_rows: chunk.live_rows,
            total_rows: chunk.batch.num_rows(),
        })
    }

    /// Move to the version of a bundle. Bundles must come in order.
    ///
    /// For a [large](Bundle::is_large) one, [`prepare_update`](LiveTable::prepare_update) does the
    /// same without holding up this thread.
    pub fn apply_bundle(&mut self, bundle: Bundle) -> Result<ChangeSummary<R::Key>, BundleError> {
        let is_reset = matches!(bundle.change, Change::Reset);
        let incoming = self.admit(bundle)?;
        let result = match incoming.change {
            // Without a copy of the state.
            IncomingChange::Delta(rows) => {
                let step = self.state.step(&self.schema, rows);
                step.map(|step| {
                    let state = Arc::make_mut(&mut self.state);
                    state.apply(&self.schema, incoming.version, step)
                })
            }
            _ => self
                .state
                .next(&self.schema, incoming)
                .map(|(state, summary)| {
                    self.state = Arc::new(state);
                    summary
                }),
        };
        self.status = match &result {
            Ok(_) if !is_reset => Status::Current,
            _ => Status::NeedsSnapshot,
        };
        result
    }

    /// Check whether a bundle can be applied now. If not, its batches are released.
    pub(crate) fn admit(&mut self, bundle: Bundle) -> Result<Incoming, BundleError> {
        let version = bundle.version;
        let arrive = |batches: Vec<_>| -> Vec<Arrived> {
            let batches = batches.into_iter();
            batches
                .map(|batch| Arrived::new(batch, &self.releases))
                .collect()
        };
        let mut change = match bundle.change {
            Change::Snapshot(batches) => IncomingChange::Snapshot(arrive(batches)),
            Change::Delta(batches) => IncomingChange::Delta(arrive(batches)),
            Change::Reset => IncomingChange::Reset,
        };
        if let IncomingChange::Delta(_) = change {
            match (self.status, self.state.version) {
                (Status::NeedsSnapshot, _) => return Err(BundleError::NeedsSnapshot),
                (Status::Preparing, _) => return Err(BundleError::Preparing),
                (Status::Current, Some(shown)) if version < shown => {
                    return Err(BundleError::OldVersion {
                        shown,
                        got: version,
                    });
                }
                (Status::Current, _) => {}
            }
        }
        if let IncomingChange::Snapshot(batches) | IncomingChange::Delta(batches) = &mut change {
            for batch in batches {
                if let Err(error) = batch.check(&self.schema) {
                    self.status = Status::NeedsSnapshot;
                    return Err(error);
                }
            }
        }
        Ok(Incoming { version, change })
    }

    pub(crate) fn schema(&self) -> &SchemaRef {
        &self.schema
    }

    /// Whether the indexes, the memory and the order agree. For tests, because it reads everything.
    pub fn check(&self) -> Result<(), String> {
        let state = &self.state;
        state.order.check()?;
        let live: usize = self.chunks().map(|chunk| chunk.live_rows).sum();
        let (rows, sorted) = (state.by_key.len(), state.order.len());
        if rows != sorted || rows != live {
            return Err(format!(
                "{rows} keys, {sorted} sorted rows, {live} rows in use"
            ));
        }
        for (number, chunk) in state.chunks.iter().enumerate() {
            let Some(chunk) = chunk else { continue };
            let used = chunk.rows();
            if used.len() != chunk.live_rows || chunk.live_rows == 0 || chunk.is_sparse() {
                let total = chunk.batch.num_rows();
                return Err(format!(
                    "chunk {number} uses {} of {total} rows",
                    used.len()
                ));
            }
            for row in used {
                let key = R::key_at(&chunk.batch, row as usize);
                let chunk = number as u32;
                if state.by_key.get(&key) != Some(&RowRef { chunk, row }) {
                    return Err(format!("the row {key:?} is not where it should be"));
                }
                if self.position_of(&key).is_none() {
                    return Err(format!("the row {key:?} has no position"));
                }
            }
        }
        let small = state.chunks.iter().flatten().filter(|chunk| chunk.small);
        match small.count() {
            0..=MAX_SMALL_CHUNKS => Ok(()),
            count => Err(format!("{count} small chunks")),
        }
    }
}

impl<R: Row> fmt::Debug for LiveTable<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveTable")
            .field("version", &self.state.version)
            .field("status", &self.status)
            .field("rows", &self.len())
            .finish_non_exhaustive()
    }
}

/// `R` itself does not have to be `Clone`.
impl<R: Row> Clone for State<R> {
    fn clone(&self) -> Self {
        Self {
            version: self.version,
            chunks: self.chunks.clone(),
            by_key: self.by_key.clone(),
            order: self.order.clone(),
        }
    }
}

/// What a change does to a row.
struct Op<K> {
    key: K,
    old: Option<RowRef>,
    /// In the chunks of the same step.
    new: Option<RowRef>,
    /// If both are there.
    columns: ColumnMask,
}

/// Checked changes. Nothing can go wrong anymore when they are applied.
pub(crate) struct Step<K> {
    ops: Vec<Op<K>>,
    chunks: Vec<Chunk>,
}

/// The rows of a change with the same key.
struct SameKey<K> {
    key: K,
    added: Option<Place>,
    removed: Option<Place>,
    /// Several rows of a kind, or other weights than 1 and -1.
    unusual: bool,
}

impl<R: Row> State<R> {
    pub(crate) fn empty(version: Option<Version>) -> Self {
        Self {
            version,
            chunks: Vec::new(),
            by_key: HashMap::new(),
            order: CountedBTree::new(),
        }
    }

    fn place(&self, at: RowRef) -> (&RecordBatch, usize) {
        let chunk = self.chunks[at.chunk as usize].as_ref();
        (&chunk.expect("a row is in a chunk").batch, at.row as usize)
    }

    #[cfg(test)]
    pub(crate) fn kept_batch(&self, chunk: usize) -> &RecordBatch {
        &self.chunks[chunk].as_ref().unwrap().batch
    }

    fn row(&self, key: &R::Key) -> Option<R::Borrowed<'_>> {
        let (batch, row) = self.place(*self.by_key.get(key)?);
        Some(R::borrow(batch, row))
    }

    /// The state after a bundle. This one does not change.
    pub(crate) fn next(
        &self,
        schema: &SchemaRef,
        incoming: Incoming,
    ) -> Result<(Self, ChangeSummary<R::Key>), BundleError> {
        let version = incoming.version;
        let state = match incoming.change {
            IncomingChange::Delta(rows) => {
                let step = self.step(schema, rows)?;
                let mut state = self.clone();
                let summary = state.apply(schema, version, step);
                return Ok((state, summary));
            }
            IncomingChange::Snapshot(rows) => Self::from_snapshot(schema, version, &rows)?,
            IncomingChange::Reset => Self::empty(Some(version)),
        };
        let summary = ChangeSummary {
            version,
            replaced: true,
            rows: Vec::new(),
        };
        Ok((state, summary))
    }

    fn from_snapshot(
        schema: &SchemaRef,
        version: Version,
        arrived: &[Arrived],
    ) -> Result<Self, BundleError> {
        // Normally each row is there once. Then nothing has to be added up.
        let plain = |batch: &Arrived| {
            let weights = batch.rows.weights_slice();
            weights.is_none_or(|weights| weights.iter().all(|&weight| weight == 1))
        };
        let rows: Vec<(R::Key, Place)> = if arrived.iter().all(plain) {
            let keys = |(number, batch): (u32, &Arrived)| {
                let batch = batch.rows.batch.clone();
                let rows = 0..batch.num_rows();
                rows.map(move |row| (R::key_at(&batch, row), (number, row as u32)))
            };
            (0..).zip(arrived).flat_map(keys).collect()
        } else {
            let mut rows = Vec::new();
            for same in net::<R>(arrived)? {
                match (same.added, same.removed) {
                    (added, None) => rows.extend(added.map(|place| (same.key, place))),
                    (_, Some(_)) => return Err(unknown_row(&same.key)),
                }
            }
            rows
        };
        let wanted = rows.iter().map(|(_, place)| *place);
        let (chunks, places) = store(schema, arrived, wanted)?;
        let mut by_key = HashMap::with_capacity(rows.len());
        let mut order = Vec::with_capacity(rows.len());
        for ((key, _), (chunk, row)) in rows.into_iter().zip(places) {
            let batch = &chunks[chunk as usize].batch;
            order.push(((R::order_key_at(batch, row as usize), key.clone()), ()));
            if by_key.insert(key, RowRef { chunk, row }).is_some() {
                let (_, key) = &order.last().expect("just added").0;
                return Err(duplicate_key(key));
            }
        }
        let mut state = Self {
            version: Some(version),
            chunks: chunks.into_iter().map(Some).collect(),
            by_key,
            order: order.into_iter().collect(),
        };
        state.tidy(schema);
        Ok(state)
    }

    /// Find out what changes do, without changing anything.
    fn step(&self, schema: &SchemaRef, arrived: Vec<Arrived>) -> Result<Step<R::Key>, BundleError> {
        let mut ops = Vec::new();
        let mut wanted = Vec::new();
        for same in net::<R>(&arrived)? {
            let old = self.by_key.get(&same.key).copied();
            let rows = |(batch, row): Place| (&arrived[batch as usize].rows.batch, row as usize);
            let differs = |old: (&RecordBatch, usize), new: (&RecordBatch, usize)| {
                R::changed_columns(old.0, old.1, new.0, new.1)
            };
            if let Some(removed) = same.removed {
                let is_there = |old| differs(self.place(old), rows(removed)).is_empty();
                if !old.is_some_and(is_there) {
                    return Err(unknown_row(&same.key));
                }
            }
            let mut columns = ColumnMask::EMPTY;
            match (old, same.added, same.removed) {
                // The changes of this row cancel out.
                (_, None, None) => continue,
                (Some(_), Some(_), None) => return Err(duplicate_key(&same.key)),
                (Some(old), Some(added), Some(_)) => {
                    columns = differs(self.place(old), rows(added));
                    if columns.is_empty() {
                        continue;
                    }
                }
                _ => {}
            }
            wanted.extend(same.added);
            ops.push(Op {
                key: same.key,
                old,
                // Replaced below by the place in the chunks.
                new: same.added.map(|(chunk, row)| RowRef { chunk, row }),
                columns,
            });
        }
        let (chunks, places) = store(schema, &arrived, wanted.iter().copied())?;
        let added = ops.iter_mut().filter_map(|op| op.new.as_mut());
        for (new, (chunk, row)) in added.zip(places) {
            *new = RowRef { chunk, row };
        }
        Ok(Step { ops, chunks })
    }

    fn apply(
        &mut self,
        schema: &SchemaRef,
        version: Version,
        step: Step<R::Key>,
    ) -> ChangeSummary<R::Key> {
        let numbers: Vec<_> = step
            .chunks
            .into_iter()
            .map(|chunk| self.add(chunk))
            .collect();
        let mut rows = Vec::with_capacity(step.ops.len());
        for op in step.ops {
            let new = op.new.map(|new| RowRef {
                chunk: numbers[new.chunk as usize],
                ..new
            });
            let order_key = |at| {
                let (batch, row) = self.place(at);
                R::order_key_at(batch, row)
            };
            let (old_order, new_order) = (op.old.map(order_key), new.map(order_key));
            if let Some(old) = op.old {
                let chunk = self.chunks[old.chunk as usize].as_mut();
                chunk.expect("a row is in a chunk").remove(old.row as usize);
            }
            if old_order != new_order {
                if let Some(order) = old_order {
                    let entry = (order, op.key.clone());
                    let removed = self.order.remove(&entry);
                    debug_assert!(removed.is_some());
                }
                if let Some(order) = new_order {
                    self.order.insert((order, op.key.clone()), ());
                }
            }
            match new {
                Some(new) => self.by_key.insert(op.key.clone(), new),
                None => self.by_key.remove(&op.key),
            };
            let key = op.key;
            rows.push(match (op.old, new) {
                (Some(_), Some(_)) => ChangedRow::Updated {
                    key,
                    columns: op.columns,
                },
                (None, _) => ChangedRow::Inserted { key },
                (_, None) => ChangedRow::Removed { key },
            });
        }
        self.tidy(schema);
        self.version = Some(version);
        ChangeSummary {
            version,
            replaced: false,
            rows,
        }
    }

    fn add(&mut self, chunk: Chunk) -> u32 {
        let free = self.chunks.iter().position(Option::is_none);
        let number = free.unwrap_or_else(|| {
            self.chunks.push(None);
            self.chunks.len() - 1
        });
        self.chunks[number] = Some(chunk);
        number as u32
    }

    /// Give back memory: drop chunks without rows, copy the rest out of those that are mostly
    /// unused, and join small ones.
    fn tidy(&mut self, schema: &SchemaRef) {
        for number in 0..self.chunks.len() {
            let Some(chunk) = &self.chunks[number] else {
                continue;
            };
            if chunk.live_rows == 0 {
                self.chunks[number] = None;
            } else if chunk.is_sparse() {
                self.rewrite(schema, &[number]);
            }
        }
        let is_small = |number: &usize| {
            let chunk = self.chunks[*number].as_ref();
            chunk.is_some_and(|chunk| chunk.small)
        };
        let small: Vec<_> = (0..self.chunks.len()).filter(is_small).collect();
        if small.len() > MAX_SMALL_CHUNKS {
            self.rewrite(schema, &small);
        }
    }

    /// Copy the rows of these chunks into a new one.
    fn rewrite(&mut self, schema: &SchemaRef, numbers: &[usize]) {
        let chunks = numbers
            .iter()
            .filter_map(|&number| self.chunks[number].as_ref());
        let sources: Vec<_> = chunks.map(|chunk| (&chunk.batch, chunk.rows())).collect();
        // If it fails, the rows are still where they were, and only the memory stays in use.
        let Ok(copy) = Chunk::copy(schema, &sources) else {
            return;
        };
        for &number in numbers {
            self.chunks[number] = None;
        }
        let batch = copy.batch.clone();
        let chunk = self.add(copy);
        for row in 0..batch.num_rows() {
            let at = self.by_key.get_mut(&R::key_at(&batch, row));
            *at.expect("a row in use has a key") = RowRef {
                chunk,
                row: row as u32,
            };
        }
    }
}

/// Add up the weights of equal rows. What remains is at most one added and one removed row per key,
/// in the order in which the keys occur first.
fn net<R: Row>(arrived: &[Arrived]) -> Result<Vec<SameKey<R::Key>>, BundleError> {
    let mut found = Vec::<SameKey<R::Key>>::new();
    let mut numbers = HashMap::<R::Key, usize>::new();
    for (number, batch) in (0..).zip(arrived) {
        for row in 0..batch.rows.num_rows() {
            let weight = batch.weight(row);
            if weight == 0 {
                continue;
            }
            let key = R::key_at(&batch.rows.batch, row);
            let at = *numbers.entry(key).or_insert_with_key(|key| {
                found.push(SameKey {
                    key: key.clone(),
                    added: None,
                    removed: None,
                    unusual: false,
                });
                found.len() - 1
            });
            let same = &mut found[at];
            let place = match weight {
                1 => &mut same.added,
                _ => &mut same.removed,
            };
            same.unusual |= place.is_some() || weight.abs() != 1;
            *place = Some((number, row as u32));
        }
    }
    let equal = |a: Place, b: Place| {
        let batch = |number: u32| &arrived[number as usize].rows.batch;
        let differ = R::changed_columns(batch(a.0), a.1 as usize, batch(b.0), b.1 as usize);
        differ.is_empty()
    };
    // All different rows of the unusual keys, with their weights.
    let mut sums = HashMap::<usize, Vec<(Place, i64)>>::new();
    if found.iter().any(|same| same.unusual) {
        for (number, batch) in (0..).zip(arrived) {
            for row in 0..batch.rows.num_rows() {
                let at = numbers.get(&R::key_at(&batch.rows.batch, row));
                let Some(&at) = at.filter(|&&at| found[at].unusual) else {
                    continue;
                };
                let (place, weight) = ((number, row as u32), batch.weight(row));
                // Not a row at all, so it must not be the place of an equal one.
                if weight == 0 {
                    continue;
                }
                let rows = sums.entry(at).or_default();
                match rows.iter_mut().find(|(other, _)| equal(*other, place)) {
                    Some((_, sum)) => *sum = sum.saturating_add(weight),
                    None => rows.push((place, weight)),
                }
            }
        }
    }
    for (at, same) in found.iter_mut().enumerate() {
        if let Some(rows) = sums.remove(&at) {
            (same.added, same.removed) = (None, None);
            for (place, weight) in rows {
                match weight {
                    0 => {}
                    1 if same.added.is_none() => same.added = Some(place),
                    -1 if same.removed.is_none() => same.removed = Some(place),
                    1.. => return Err(duplicate_key(&same.key)),
                    _ => return Err(unknown_row(&same.key)),
                }
            }
        } else if let (Some(added), Some(removed)) = (same.added, same.removed)
            && equal(added, removed)
        {
            (same.added, same.removed) = (None, None);
        }
    }
    Ok(found)
}

fn unknown_row(key: &impl fmt::Debug) -> BundleError {
    let key = format!("{key:?}");
    BundleError::UnknownRow { key }
}

fn duplicate_key(key: &impl fmt::Debug) -> BundleError {
    let key = format!("{key:?}");
    BundleError::DuplicateKey { key }
}
