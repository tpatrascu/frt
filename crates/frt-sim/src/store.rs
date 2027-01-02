//! The two databases that a run can use.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use fdb::{CdcEntry, CdcReader, Database, DbConfig, SqlSession};
use frt_sync::contact::Contact;
use frt_sync::crypto::{ConnectionKey, DeviceKey, EpochKey, PersonKey, SpaceTag};
use frt_sync::errors::{Error, Result};
use frt_sync::governance::{DeviceRecord, Role};
use frt_sync::message::RemovedNotice;
use frt_sync::schema::{IndexNo, Schema, TableNo};
use frt_sync::tx::{
    EpochRecord, Hash, InviteRecord, Limit, LogEntry, Meta, OutboxEntry, Records, RowChange, Tx,
};
use frt_sync::tx_fdb::{FdbStore, FdbTx, Hook, Point, row_from_fdb};
use frt_sync::tx_mem::MemTx;
use frt_sync::value::{Key, Row, Value};

use crate::crash_copy::crash_copy;
use crate::reference::Tables;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    Memory,
    Fdb,
}

impl StoreKind {
    pub fn name(self) -> &'static str {
        match self {
            StoreKind::Memory => "memory",
            StoreKind::Fdb => "fdb",
        }
    }
}

/// A database whose rows can be compared with the simple version.
pub trait Store: Tx {
    fn all_rows(&self) -> Result<Tables>;
}

impl Store for MemTx<'_> {
    fn all_rows(&self) -> Result<Tables> {
        Ok(self.rows().clone())
    }
}

impl Store for FdbTx<'_> {
    fn all_rows(&self) -> Result<Tables> {
        FdbTx::all_rows(self)
    }
}

/// A database of which one call fails. The others succeed, so a mistake cannot hide behind the next
/// failure.
pub struct Faulty<'a, T> {
    inner: &'a mut T,
    left: Cell<usize>,
}

impl<'a, T: Tx> Faulty<'a, T> {
    pub fn new(inner: &'a mut T, calls: usize) -> Self {
        let left = Cell::new(calls);
        Self { inner, left }
    }

    pub fn failure() -> Error {
        Error::Device("simulated".into())
    }

    fn call(&self) -> Result<()> {
        let left = self.left.get().checked_sub(1);
        // Far more than any run needs.
        self.left.set(left.unwrap_or(usize::MAX));
        left.map(|_| ()).ok_or_else(Self::failure)
    }
}

impl<T: Tx> Tx for Faulty<'_, T> {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        self.call()?;
        self.inner.get(table, key)
    }

    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        self.call()?;
        self.inner.unique_owner(index, values)
    }

    fn meta(&self) -> Result<Option<Meta>> {
        self.call()?;
        self.inner.meta()
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        self.call()?;
        self.inner.outbox()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        self.call()?;
        self.inner.log(from, limit)
    }

    fn seen(&self) -> Result<BTreeMap<DeviceKey, u64>> {
        self.call()?;
        self.inner.seen()
    }

    fn members(&self) -> Result<BTreeMap<PersonKey, Role>> {
        self.call()?;
        self.inner.members()
    }

    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
        self.call()?;
        self.inner.devices()
    }

    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
        self.call()?;
        self.inner.epochs()
    }

    fn invites(&self) -> Result<BTreeMap<Hash, InviteRecord>> {
        self.call()?;
        self.inner.invites()
    }

    fn new_keys(&self) -> Result<BTreeMap<SpaceTag, EpochKey>> {
        self.call()?;
        self.inner.new_keys()
    }

    fn removals(&self) -> Result<BTreeMap<DeviceKey, RemovedNotice>> {
        self.call()?;
        self.inner.removals()
    }

    fn removed_keys(&self) -> Result<BTreeMap<DeviceKey, ConnectionKey>> {
        self.call()?;
        self.inner.removed_keys()
    }

    fn contacts(&self) -> Result<BTreeMap<DeviceKey, Contact>> {
        self.call()?;
        self.inner.contacts()
    }

    fn cards(&self) -> Result<BTreeMap<frt_sync::crypto::PersonKey, frt_sync::names::PersonCard>> {
        self.call()?;
        self.inner.cards()
    }

    fn carried(&self) -> Result<BTreeMap<(DeviceKey, u64), frt_sync::tx::Carried>> {
        self.call()?;
        self.inner.carried()
    }

    fn carried_envelope(
        &self,
        author: DeviceKey,
        number: u64,
    ) -> Result<Option<frt_sync::envelope::Envelope>> {
        self.call()?;
        self.inner.carried_envelope(author, number)
    }

    fn mail(&self) -> Result<Option<frt_sync::tx::MailRecord>> {
        self.call()?;
        self.inner.mail()
    }

    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()> {
        self.call()?;
        self.inner.write(difference, records)
    }
}

/// Which of the points while writing leave a copy of the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyAt {
    Never,
    /// Counted from 0. There is no copy if the transaction has fewer points.
    Point(usize),
    Every,
}

/// Copies the files of a database while it writes, as if the process had been killed then.
pub struct Crashes {
    from: PathBuf,
    at: Cell<CopyAt>,
    points: Cell<usize>,
    /// The copies, and whether the transaction was committed by then.
    copies: RefCell<Vec<(TempDir, bool)>>,
}

impl Crashes {
    pub fn new(from: &Path) -> Rc<Self> {
        Rc::new(Self {
            from: from.into(),
            at: Cell::new(CopyAt::Never),
            points: Cell::new(0),
            copies: RefCell::default(),
        })
    }

    pub fn hook(self: &Rc<Self>) -> Hook<'static> {
        let crashes = Rc::clone(self);
        Box::new(move |point| {
            let committed = match point {
                // Reading changes nothing.
                Point::Read => return Ok(()),
                Point::Write | Point::Commit => false,
                Point::Committed => true,
            };
            let number = crashes.points.get();
            crashes.points.set(number + 1);
            let wanted = match crashes.at.get() {
                CopyAt::Never => false,
                CopyAt::Point(at) => at == number,
                CopyAt::Every => true,
            };
            if wanted {
                let copy = TempDir::new();
                crash_copy(&crashes.from, copy.path());
                crashes.copies.borrow_mut().push((copy, committed));
            }
            Ok(())
        })
    }

    /// For the next transaction.
    pub fn copy_at(&self, at: CopyAt) {
        self.at.set(at);
        self.points.set(0);
    }

    pub fn take(&self) -> Vec<(TempDir, bool)> {
        self.at.set(CopyAt::Never);
        self.copies.take()
    }
}

/// What a view reports for one commit: rows that are gone with -1, and new ones with 1.
pub type Report = (TableNo, Vec<(Row, i64)>);

/// A live view for each table. It tells which rows have changed.
pub struct Views(Vec<(TableNo, CdcReader)>);

impl Views {
    pub fn create(store: &FdbStore) -> fdb::Result<Self> {
        let mut session = SqlSession::new(Arc::clone(store.db()));
        let mut readers = Vec::new();
        for (no, table) in store.schema().tables() {
            let name = &table.name;
            session.execute(&format!(
                "CREATE MATERIALIZED VIEW live_{name} REFRESH SYNC IN MEMORY AS SELECT * FROM {name}"
            ))?;
            let reader = store.db().open_view_cdc_reader(&format!("live_{name}"))?;
            readers.push((no, reader));
        }
        Ok(Self(readers))
    }

    /// Everything reported since the last call.
    pub fn reported(&mut self) -> Result<Vec<Report>> {
        let mut reported = Vec::new();
        for (table, reader) in &mut self.0 {
            while let Some(batch) = reader.next_batch()? {
                let mut rows = Vec::new();
                for entry in batch.entries {
                    let CdcEntry::ViewZSetDelta { delta, .. } = entry else {
                        return Err(Error::Bug("not a change of a view".into()));
                    };
                    let stop = AtomicBool::new(false);
                    let mut scan = delta.scan_all(&stop)?;
                    while let Some(batch) = scan.next_payload_batch()? {
                        let mut values = Vec::new();
                        batch.append_rows(&mut values)?;
                        // Without weights, every row counts as added once.
                        let weights = batch.weights_slice();
                        for (number, row) in values.into_iter().enumerate() {
                            let weight = weights.map_or(1, |weights| weights[number]);
                            rows.push((row_from_fdb(row)?, weight));
                        }
                    }
                }
                rows.sort();
                reported.push((*table, rows));
            }
        }
        Ok(reported)
    }
}

/// A new directory that is deleted in the end.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_sim_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("a directory for temporary files");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn open(path: &Path, schema: &Schema) -> Result<FdbStore> {
    let config = DbConfig {
        // Only a power failure makes a difference, and the runs do not simulate one.
        sync_on_commit: false,
        ..DbConfig::default()
    };
    let store = FdbStore::open_unsynced(Arc::new(Database::open(path, config)?), schema.clone())?;
    // Fewer bytes than many changes have here.
    Ok(store.with_portions(200))
}
