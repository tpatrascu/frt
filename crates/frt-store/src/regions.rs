//! Where the rows of an app go until it reads them: into memory of the store, or into regions that
//! the app can read itself.
//!
//! The app sees everything that is written into a region at once, also before a message tells it
//! where. So rows are only written while the app has the rights with which they were read, and after
//! each change of them into new regions. Only an app that was given very much gets old ones again.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use arrow_array::Array;
use arrow_array::cast::AsArray;
use arrow_schema::DataType;
use fdb::ExecBatch;
use frt_ipc::{
    ArrowIpcError, BatchDesc, BatchId, ColumnDesc, DEDICATED_THRESHOLD_BYTES, GivenUp, Lane,
    NewRegion, REGION_ALIGN, RegionError, RegionId, RegionPool, align_up, pack_record_batch_in,
};

use crate::app::Inner;
use crate::grant::Rights;

/// What an app can have for its live queries, and what of it can be changes. The difference is for
/// new rows of a query whose changes have become too many.
pub(crate) const MAX_LIVE_BYTES: usize = 64 << 20;
pub(crate) const MAX_CHANGES_BYTES: usize = 48 << 20;
/// The same for single queries.
pub(crate) const MAX_QUERY_BYTES: usize = 16 << 20;
/// The description of so many columns always fits into a message.
const MAX_COLUMNS: usize = 800;

/// Why rows could not be put anywhere.
#[derive(Debug)]
pub(crate) enum NoRoom {
    /// The app has not released enough.
    Full,
    /// They would not fit into empty regions either.
    TooLarge,
    /// The rights have changed since the rows were read.
    Outdated,
    /// The system has no memory or handles for the store.
    Failed(String),
}

/// The regions of one channel.
pub(crate) struct Regions {
    state: Mutex<State>,
}

struct State {
    pool: RegionPool,
    /// The rights of all rows in regions that are still written.
    rights: Option<Arc<Rights>>,
    /// The app does not know them yet.
    new: Vec<NewRegion>,
    known: BTreeSet<RegionId>,
    /// The app does not know yet that they are gone.
    gone: Vec<RegionId>,
    /// The batches that the app can release, with the number of the live query and their bytes.
    given: HashMap<BatchId, (u32, usize)>,
    held: BTreeMap<u32, usize>,
}

impl State {
    fn forget(&mut self, dropped: Vec<RegionId>) {
        for id in dropped {
            self.new.retain(|region| region.id != id);
            if self.known.remove(&id) {
                self.gone.push(id);
            }
        }
    }

    fn release(&mut self, batch: BatchId) {
        let dropped = self.pool.release(&[batch]);
        self.forget(dropped);
    }
}

/// What an app has to know before it reads the next batch.
pub(crate) enum News {
    Region(NewRegion),
    Gone(RegionId),
}

impl Regions {
    /// `given_up` is for everything that this run of the app gets.
    pub(crate) fn new(most: usize, given_up: &Arc<GivenUp>) -> Arc<Self> {
        let mut pool = RegionPool::new().sharing(Arc::clone(given_up));
        pool.set_max_total_bytes(most);
        Arc::new(Self {
            state: Mutex::new(State {
                pool,
                rights: None,
                new: Vec::new(),
                known: BTreeSet::new(),
                gone: Vec::new(),
                given: HashMap::new(),
                held: BTreeMap::new(),
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// The caller must keep the `rights` of the app as they are until this returns. All regions
    /// together may then have `most` bytes.
    pub(crate) fn pack(
        self: &Arc<Self>,
        lane: Option<&mut Lane>,
        batch: &ExecBatch,
        rights: &Arc<Rights>,
        most: usize,
    ) -> Result<Packed, NoRoom> {
        if batch.num_columns() > MAX_COLUMNS {
            return Err(NoRoom::TooLarge);
        }
        let mut state = self.state();
        let state = &mut *state;
        if !(state.rights.as_ref()).is_some_and(|old| Arc::ptr_eq(old, rights)) {
            let dropped = state.pool.retire_generation();
            state.forget(dropped);
            state.rights = Some(Arc::clone(rights));
        }
        state.pool.set_max_total_bytes(most);
        let packed = pack_record_batch_in(
            &mut state.pool,
            lane,
            0,
            &batch.batch,
            batch.weights_slice(),
        );
        let gone = state.pool.take_gone();
        state.forget(gone);
        let packed = packed.map_err(|err| match err {
            ArrowIpcError::Region(RegionError::RegionFull) => NoRoom::Full,
            ArrowIpcError::Region(RegionError::TooLarge) => NoRoom::TooLarge,
            err => NoRoom::Failed(err.to_string()),
        })?;
        state.new.extend(packed.new_region);
        Ok(Packed {
            regions: Arc::clone(self),
            id: packed.batch_id,
            bytes: bytes_of_desc(&packed.desc),
            desc: packed.desc,
            given: false,
        })
    }

    /// Nothing more comes into this lane.
    pub(crate) fn close(&self, lane: &mut Lane) {
        self.state().pool.close_lane(lane);
    }

    /// The app no longer uses these. Anything that it does not have is ignored.
    pub(crate) fn release(&self, batches: &[BatchId]) {
        let mut state = self.state();
        for batch in batches {
            if let Some((owner, bytes)) = state.given.remove(batch) {
                if let Some(held) = state.held.get_mut(&owner) {
                    *held -= bytes;
                    if *held == 0 {
                        state.held.remove(&owner);
                    }
                }
                state.release(*batch);
            }
        }
    }

    /// The bytes that the app has not released yet, for each live query.
    pub(crate) fn held(&self) -> BTreeMap<u32, usize> {
        self.state().held.clone()
    }

    /// Send what the app has to know before it gets batches that are already there. Nobody else can
    /// send something in between, so `send` must not wait.
    pub(crate) fn announce(&self, mut send: impl FnMut(News)) {
        let mut state = self.state();
        for id in std::mem::take(&mut state.gone) {
            send(News::Gone(id));
        }
        for region in std::mem::take(&mut state.new) {
            state.known.insert(region.id);
            send(News::Region(region));
        }
    }
}

fn bytes_of_desc(desc: &BatchDesc) -> usize {
    fn column(desc: &ColumnDesc) -> usize {
        let buffers = desc.buffers.iter().map(|buffer| buffer.length as usize);
        let buffers: usize = buffers.map(|bytes| align_up(bytes, REGION_ALIGN)).sum();
        buffers + desc.children.iter().map(column).sum::<usize>()
    }
    let weights = desc.weights.map_or(0, |buffer| buffer.length as usize);
    align_up(weights, REGION_ALIGN) + desc.columns.iter().map(column).sum::<usize>()
}

/// A batch in a region. Dropping it gives the memory back, unless the app has got it.
pub(crate) struct Packed {
    regions: Arc<Regions>,
    id: BatchId,
    desc: BatchDesc,
    bytes: usize,
    given: bool,
}

impl Packed {
    /// From here on, the app releases it. `owner` is the live query that it is for.
    pub(crate) fn give(mut self, owner: u32) -> (BatchId, BatchDesc) {
        self.given = true;
        let mut state = self.regions.state();
        state.given.insert(self.id, (owner, self.bytes));
        *state.held.entry(owner).or_default() += self.bytes;
        drop(state);
        let columns = std::mem::take(&mut self.desc.columns);
        let desc = BatchDesc {
            columns,
            ..self.desc
        };
        (self.id, desc)
    }
}

impl Clone for Packed {
    /// The same rows for somebody else, who releases them separately.
    fn clone(&self) -> Self {
        let id = self.regions.state().pool.share(self.id);
        Self {
            regions: Arc::clone(&self.regions),
            id: id.expect("a batch exists as long as somebody has it"),
            desc: self.desc.clone(),
            bytes: self.bytes,
            given: false,
        }
    }
}

impl Drop for Packed {
    fn drop(&mut self) {
        if !self.given {
            self.regions.state().release(self.id);
        }
    }
}

/// Where the rows of a group go.
#[derive(Clone)]
pub(crate) enum Place {
    Memory,
    Regions(Arc<Regions>),
}

/// Rows that are ready for the app.
#[derive(Clone)]
pub(crate) enum Stored {
    Memory(ExecBatch),
    Region(Packed),
}

impl Place {
    /// See [`Regions::pack`]. If there is no room, nothing has happened.
    pub(crate) fn put(
        &self,
        batch: ExecBatch,
        rights: &Arc<Rights>,
        most: usize,
    ) -> Result<Stored, NoRoom> {
        match self {
            Place::Memory => Ok(Stored::Memory(batch)),
            Place::Regions(regions) => {
                let packed = regions.pack(None, &batch, rights, most)?;
                Ok(Stored::Region(packed))
            }
        }
    }

    pub(crate) fn release(&self, batches: &[BatchId]) {
        if let Place::Regions(regions) = self {
            regions.release(batches);
        }
    }

    pub(crate) fn held(&self) -> BTreeMap<u32, usize> {
        match self {
            Place::Memory => BTreeMap::new(),
            Place::Regions(regions) => regions.held(),
        }
    }
}

/// Puts the rows of a snapshot in their place while they are read.
pub(crate) struct Collector<'a> {
    app: &'a Inner,
    regions: Option<&'a Arc<Regions>>,
    /// Those with which all rows are read.
    rights: Option<Arc<Rights>>,
    /// Rows of a snapshot that may stay small. It shares a region with others.
    small: Vec<ExecBatch>,
    small_bytes: usize,
    /// The regions of a large one.
    lane: Option<Lane>,
    rows: Vec<Stored>,
}

impl<'a> Collector<'a> {
    /// Must come before the first row is read.
    pub(crate) fn new(app: &'a Inner, place: &'a Place) -> Self {
        let regions = match place {
            Place::Memory => None,
            Place::Regions(regions) => Some(regions),
        };
        Self {
            app,
            regions,
            rights: regions.and_then(|_| app.own.keep_rights().get(&app.id).cloned()),
            small: Vec::new(),
            small_bytes: 0,
            lane: None,
            rows: Vec::new(),
        }
    }

    pub(crate) fn add(&mut self, batch: ExecBatch, bytes: usize) -> Result<(), NoRoom> {
        if self.regions.is_none() {
            self.rows.push(Stored::Memory(batch));
            return Ok(());
        }
        self.small_bytes += bytes;
        self.small.push(batch);
        if self.lane.is_none() && self.small_bytes <= DEDICATED_THRESHOLD_BYTES {
            return Ok(());
        }
        self.lane.get_or_insert_default();
        self.pack()
    }

    pub(crate) fn finish(mut self) -> Result<Vec<Stored>, NoRoom> {
        self.pack()?;
        Ok(std::mem::take(&mut self.rows))
    }

    fn pack(&mut self) -> Result<(), NoRoom> {
        let Some(regions) = self.regions else {
            return Ok(());
        };
        for batch in std::mem::take(&mut self.small) {
            // fdb has checked the rights before it returned the rows.
            let all_rights = self.app.own.keep_rights();
            let now = all_rights.get(&self.app.id);
            let rights = match (now, &self.rights) {
                (Some(now), Some(then)) if Arc::ptr_eq(now, then) => now,
                _ => return Err(NoRoom::Outdated),
            };
            let packed = regions.pack(self.lane.as_mut(), &batch, rights, MAX_LIVE_BYTES)?;
            self.rows.push(Stored::Region(packed));
        }
        Ok(())
    }
}

impl Drop for Collector<'_> {
    fn drop(&mut self) {
        if let (Some(regions), Some(lane)) = (self.regions, &mut self.lane) {
            regions.close(lane);
        }
    }
}

/// What the values of a batch need, without memory that was only reserved or belongs to others.
pub(crate) fn bytes_of(batch: &ExecBatch) -> usize {
    let bytes = batch.batch.columns().iter().map(|column| {
        // Views of a part of the rows still point to the values of all.
        let long = match column.data_type() {
            DataType::Utf8View => Some(column.as_string_view().total_buffer_bytes_used()),
            DataType::BinaryView => Some(column.as_binary_view().total_buffer_bytes_used()),
            _ => None,
        };
        if let Some(long) = long {
            return long + column.len() * size_of::<u128>();
        }
        let size = column.to_data().get_slice_memory_size();
        size.unwrap_or_else(|_| column.get_array_memory_size())
    });
    bytes.sum()
}

/// Divide a batch so that each part has at most so many bytes, or one row.
pub(crate) fn divide(batch: ExecBatch, most: usize) -> Vec<ExecBatch> {
    fn add(batch: ExecBatch, most: usize, parts: &mut Vec<ExecBatch>) {
        let rows = batch.num_rows();
        if rows < 2 || bytes_of(&batch) <= most {
            parts.push(batch);
            return;
        }
        add(batch.slice(0, rows / 2), most, parts);
        add(batch.slice(rows / 2, rows - rows / 2), most, parts);
    }
    let mut parts = Vec::new();
    add(batch, most, &mut parts);
    parts
}
