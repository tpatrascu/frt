//! A database of fdb.
//!
//! fdb only stores what the rules have decided. Everything is checked before, so a refusal is never
//! a result of a change, see [`Error`].

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use fdb::index::key::encode_scan_bounds;
use fdb::{
    CancelToken, ColumnDef, DataType, Database, ExecBatch, IndexId, IngestRowsDelta, IngestTarget,
    OrdValue, OwnedTransaction, RowId, TableId,
};

use crate::apply::Refusal;
use crate::change::{decode_effect, encode_effect};
use crate::contact::Contact;
use crate::crypto::{ConnectionKey, DeviceKey, EpochKey, PersonKey, SpaceTag, X25519Public};
use crate::envelope::{Envelope, HomeCheckpoint};
use crate::errors::{Error, Result, Stop, committed};
use crate::governance::{DeviceRecord, LogPayload, Role};
use crate::hash::LtHash16;
use crate::identity::DeviceCert;
use crate::message::RemovedNotice;
use crate::names::{Name, PersonCard};
use crate::outside::Outside;
use crate::schema::{ColumnNo, ColumnType, IndexNo, Schema, Table, TableNo};
use crate::server::Server;
use crate::tx::{
    Carried, Claim, EpochRecord, Hash, InviteRecord, Limit, LogEntry, LostEntries, MailRecord,
    Meta, Origin, OutboxEntry, OutboxState, OutboxWrite, Records, RowChange, Tx,
};
use crate::value::{Key, Row, Value, row_bytes};

/// Smaller pages would refuse keys that the schema allows, see
/// [`MAX_INDEX_ENTRY_BYTES`](crate::schema::MAX_INDEX_ENTRY_BYTES).
const MIN_PAGE_SIZE: usize = 16 * 1024;

/// How often rows are written again because the indexes of a table have changed meanwhile.
const ATTEMPTS: usize = 5;

/// Rows are written in portions of about so many bytes, before and after. Between them, a transaction
/// can be stopped. fdb takes about 25 ms for one.
const PORTION_BYTES: usize = 1 << 20;

/// From so many changed rows on, a transaction with changes of others gets more time for live views.
/// With fewer, the usual 50 ms for all views of an app are enough for 20 lists.
pub const BULK_ROWS: usize = 2_000;

/// For each view in such a transaction. With 5,000 rows, a join needed less than 50 ms.
pub const BULK_VIEW_TIME: Duration = Duration::from_millis(100);

/// For all views of one user in such a transaction. With 5,000 rows, 20 lists or 20 sums needed up
/// to 100 ms, and five joins more than that.
pub const BULK_USER_TIME: Duration = Duration::from_millis(250);

/// Give views more time while `txn` commits, if that is a large part of a synchronization. Otherwise
/// views would be given up only because this device was offline for long.
///
/// An own change never gets this, or an app could take the time by making larger changes.
fn limit_views(txn: &mut OwnedTransaction, origin: Origin, rows: usize) {
    if origin == Origin::Others && rows >= BULK_ROWS {
        txn.set_view_step_limits(Some(BULK_VIEW_TIME), Some(BULK_USER_TIME));
    }
}

/// A table together with the index of its key.
#[derive(Debug, Clone, Copy)]
struct Ids {
    table: TableId,
    key: IndexId,
}

/// The tables of the store itself. Their names begin with `frt_`, and apps cannot see them.
struct OwnTables {
    /// `(space, home, term, epoch, next_number, log_number, log_hash, checkpoint_sig, row_lthash, stopped, lost)`
    space: Ids,
    /// `(space, number, payload, effect, state)`
    outbox: Ids,
    /// `(space, number, term, epoch, device, device_number, payload, applied, hash, order_sig)`
    log: Ids,
    /// `(space, device, number)`
    seen: Ids,
    /// `(space, person, role)`
    members: Ids,
    /// `(space, device, person, x25519, cert, active)`
    devices: Ids,
    /// `(space, epoch, key, space_tag)`
    epochs: Ids,
    /// `(space, secret_hash, role, expires, used_by)`
    invites: Ids,
    /// `(space, epoch, device, package)`
    new_keys: Ids,
    /// `(space, device, notice)`
    removals: Ids,
    /// `(space, device, connection)`
    removed_keys: Ids,
    /// `(space, device, contact)`
    contacts: Ids,
    /// `(space, person, card)`
    cards: Ids,
    /// `(space, author, number, last, bytes, envelope)`
    carried: Ids,
    /// `(space, record)`, for spaces that are not here, see [`crate::outside`]
    outside: Ids,
    /// `(space, number)`
    refused: Ids,
    mail: Ids,
}

const LOG_PAYLOAD: usize = 6;
const LOG_ORDER_SIG: usize = 9;
/// `(author, number, last, bytes)`
const CARRIED_ABOUT: [usize; 4] = [1, 2, 3, 4];
const OUTBOX_EFFECT: usize = 3;
const OUTBOX_STATE: usize = 4;
const STATE_APPLIED: i32 = 0;
const STATE_BLOCKED: i32 = 1;

/// What fdb fills in for a column that an app cannot see or did not give. `NULL` if it is not here.
///
/// The rules do not know them: the device of the author fills them in, so that a change contains
/// the value itself. They must be valid for their columns.
pub type Defaults = BTreeMap<(TableNo, ColumnNo), Value>;

/// A database with the shared tables and those of the store.
pub struct FdbStore {
    db: Arc<Database>,
    schema: Schema,
    /// In the order of the schema.
    tables: Vec<Ids>,
    /// In the order of the schema.
    unique: Vec<IndexId>,
    own: OwnTables,
    portion_bytes: usize,
}

impl FdbStore {
    /// Create the tables that are missing and check the others.
    ///
    /// The database must put every commit safely on disk. Otherwise a power failure could take back
    /// a change that others already have, and its number would be given out again.
    pub fn open(db: Arc<Database>, schema: Schema) -> Result<Self> {
        if !db.config().sync_on_commit {
            return Err(Error::Bug("the database does not sync its commits".into()));
        }
        Self::open_unsynced(db, schema)
    }

    /// The same without that condition. Only for tests, which do not simulate a power failure.
    pub fn open_unsynced(db: Arc<Database>, schema: Schema) -> Result<Self> {
        Self::open_with_defaults(db, schema, &Defaults::new())
    }

    /// The caller makes sure that the database syncs its commits, see [`FdbStore::open`].
    pub fn open_with_defaults(
        db: Arc<Database>,
        schema: Schema,
        defaults: &Defaults,
    ) -> Result<Self> {
        let page_size = db.config().page_size;
        if page_size < MIN_PAGE_SIZE {
            return Err(Error::Bug(format!(
                "the database has pages of {page_size} bytes, less than {MIN_PAGE_SIZE}"
            )));
        }
        let mut tables = Vec::new();
        for (no, table) in schema.tables() {
            tables.push(open_shared(&db, &schema, defaults, no, table)?);
        }
        let unique = (schema.unique())
            .map(|(_, index)| Ok(db.index_by_name(&index.name)?.index_id))
            .collect::<Result<_>>()?;
        let own = OwnTables {
            space: open_own(
                &db,
                "frt_space",
                &[
                    ("space", DataType::UInt64),
                    ("home", DataType::VarBytes),
                    ("term", DataType::UInt64),
                    ("space_name", DataType::VarBytes),
                    ("server", DataType::VarBytes),
                    ("epoch", DataType::UInt64),
                    ("epoch_tag", DataType::VarBytes),
                    ("next_number", DataType::UInt64),
                    ("log_number", DataType::UInt64),
                    ("log_hash", DataType::VarBytes),
                    ("checkpoint_sig", DataType::VarBytes),
                    ("row_lthash", DataType::VarBytes),
                    ("stopped", DataType::VarBytes),
                    ("lost", DataType::VarBytes),
                    ("arrived", DataType::UInt64),
                ],
                1,
            )?,
            outbox: open_own(
                &db,
                "frt_outbox",
                &[
                    ("space", DataType::UInt64),
                    ("number", DataType::UInt64),
                    ("payload", DataType::VarBytes),
                    ("effect", DataType::VarBytes),
                    ("state", DataType::Int32),
                ],
                2,
            )?,
            log: open_own(
                &db,
                "frt_log",
                &[
                    ("space", DataType::UInt64),
                    ("number", DataType::UInt64),
                    ("term", DataType::UInt64),
                    ("epoch", DataType::UInt64),
                    ("device", DataType::VarBytes),
                    ("device_number", DataType::UInt64),
                    ("payload", DataType::VarBytes),
                    ("applied", DataType::Bool),
                    ("hash", DataType::VarBytes),
                    ("order_sig", DataType::VarBytes),
                ],
                2,
            )?,
            seen: open_own(
                &db,
                "frt_seen",
                &[
                    ("space", DataType::UInt64),
                    ("device", DataType::VarBytes),
                    ("number", DataType::UInt64),
                ],
                2,
            )?,
            members: open_own(
                &db,
                "frt_members",
                &[
                    ("space", DataType::UInt64),
                    ("person", DataType::VarBytes),
                    ("role", DataType::Int32),
                ],
                2,
            )?,
            devices: open_own(
                &db,
                "frt_devices",
                &[
                    ("space", DataType::UInt64),
                    ("device", DataType::VarBytes),
                    ("person", DataType::VarBytes),
                    ("x25519", DataType::VarBytes),
                    ("cert", DataType::VarBytes),
                    ("active", DataType::Bool),
                ],
                2,
            )?,
            epochs: open_own(
                &db,
                "frt_epochs",
                &[
                    ("space", DataType::UInt64),
                    ("epoch", DataType::UInt64),
                    ("key", DataType::VarBytes),
                    ("space_tag", DataType::VarBytes),
                ],
                2,
            )?,
            invites: open_own(
                &db,
                "frt_invites",
                &[
                    ("space", DataType::UInt64),
                    ("secret_hash", DataType::VarBytes),
                    ("role", DataType::Int32),
                    ("expires", DataType::UInt64),
                    ("used_by", DataType::VarBytes),
                ],
                2,
            )?,
            new_keys: open_own(
                &db,
                "frt_new_keys",
                &[
                    ("space", DataType::UInt64),
                    ("space_tag", DataType::VarBytes),
                    ("key", DataType::VarBytes),
                ],
                2,
            )?,
            removals: open_own(
                &db,
                "frt_removals",
                &[
                    ("space", DataType::UInt64),
                    ("device", DataType::VarBytes),
                    ("notice", DataType::VarBytes),
                ],
                2,
            )?,
            removed_keys: open_own(
                &db,
                "frt_removed_keys",
                &[
                    ("space", DataType::UInt64),
                    ("device", DataType::VarBytes),
                    ("connection", DataType::VarBytes),
                ],
                2,
            )?,
            contacts: open_own(
                &db,
                "frt_contacts",
                &[
                    ("space", DataType::UInt64),
                    ("device", DataType::VarBytes),
                    ("contact", DataType::VarBytes),
                ],
                2,
            )?,
            cards: open_own(
                &db,
                "frt_cards",
                &[
                    ("space", DataType::UInt64),
                    ("person", DataType::VarBytes),
                    ("card", DataType::VarBytes),
                ],
                2,
            )?,
            carried: open_own(
                &db,
                "frt_carried",
                &[
                    ("space", DataType::UInt64),
                    ("author", DataType::VarBytes),
                    ("number", DataType::UInt64),
                    ("last", DataType::UInt64),
                    ("bytes", DataType::UInt64),
                    ("envelope", DataType::VarBytes),
                ],
                3,
            )?,
            outside: open_own(
                &db,
                "frt_outside",
                &[("space", DataType::UInt64), ("record", DataType::VarBytes)],
                1,
            )?,
            mail: open_own(
                &db,
                "frt_mail",
                &[
                    ("space", DataType::UInt64),
                    ("server", DataType::VarBytes),
                    ("left_number", DataType::UInt64),
                    ("left_secs", DataType::UInt64),
                    ("waits_until", DataType::UInt64),
                    ("memory", DataType::VarBytes),
                ],
                1,
            )?,
            refused: open_own(
                &db,
                "frt_refused",
                &[
                    ("space", DataType::UInt64),
                    ("number", DataType::UInt64),
                    // Empty for a decision about members.
                    ("reason", DataType::VarBytes),
                ],
                2,
            )?,
        };
        Ok(Self {
            db,
            schema,
            tables,
            unique,
            own,
            portion_bytes: PORTION_BYTES,
        })
    }

    /// Write rows in smaller portions. For tests, whose rows are short.
    pub fn with_portions(mut self, bytes: usize) -> Self {
        self.portion_bytes = bytes;
        self
    }

    pub fn db(&self) -> &Arc<Database> {
        &self.db
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The numbers of all spaces that this device has, also of those that have stopped.
    pub fn spaces(&self) -> Result<Vec<u64>> {
        let txn = self.db.begin_owned_txn();
        let mut rows = Vec::new();
        for batch in txn.scan_all_arrow(self.own.space.table, None)? {
            ExecBatch::new(batch.into_record_batch()).append_rows(&mut rows)?;
        }
        let _ = txn.finish_readonly();
        let mut spaces = (rows.iter())
            .map(|row| match row.first() {
                Some(fdb::Value::UInt64(space)) => Ok(*space),
                _ => Err(damaged("frt_space")),
            })
            .collect::<Result<Vec<_>>>()?;
        spaces.sort_unstable();
        Ok(spaces)
    }

    /// Transactions on one space.
    pub fn space(&self, space: u64) -> FdbTx<'_> {
        FdbTx {
            store: self,
            space,
            txn: OnceCell::new(),
            stop: None,
            hook: None,
        }
    }

    /// Insert a portion of rows into a shared table in a single transaction.
    pub(crate) fn insert_shared_portion(&self, no: TableNo, rows: &[Row]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let table = self
            .schema
            .table(no)
            .ok_or_else(|| Error::Bug(format!("unknown table {no:?}")))?;
        let inserted: Vec<_> = (rows.iter())
            .map(|row| (row.iter().map(to_fdb).collect(), 1))
            .collect();
        let mut attempt = 1;
        loop {
            let mut txn = self.db.begin_owned_txn();
            limit_views(&mut txn, Origin::Others, rows.len());
            let target = self.db.ingest_target(&table.name)?;
            let (target, rows) = (&target, &inserted[..]);
            match txn.apply_zset_rows(&[IngestRowsDelta { target, rows }]) {
                Err(fdb::Error::IngestTargetInvalid(_)) if attempt < ATTEMPTS => {
                    attempt += 1;
                    continue;
                }
                result => {
                    result?;
                }
            }
            committed(txn.commit())?;
            return Ok(());
        }
    }

    /// Delete up to `limit` visible rows of `space` from shared table `no` in a single
    /// transaction. Returns the number of rows deleted (`0` when none remain).
    pub(crate) fn delete_shared_portion(
        &self,
        space: u64,
        no: TableNo,
        limit: usize,
    ) -> Result<usize> {
        if limit == 0 {
            return Ok(0);
        }
        let table = self
            .schema
            .table(no)
            .ok_or_else(|| Error::Bug(format!("unknown table {no:?}")))?;
        let ids = self.tables[usize::from(no.0)];
        let prefix = [fdb::Value::UInt64(space)];
        let (lower, upper) =
            encode_scan_bounds(&prefix, None, None).expect("space prefix is non-null");

        let mut attempt = 1;
        loop {
            let mut txn = self.db.begin_owned_txn();
            let mut deleted = Vec::new();
            txn.index_scan_range(ids.key, &lower, upper.as_deref(), |id| {
                if let Some(row) = txn.get(ids.table, id)? {
                    deleted.push((row.values, -1));
                    if deleted.len() >= limit {
                        return Ok(false);
                    }
                }
                Ok(true)
            })?;
            if deleted.is_empty() {
                let _ = txn.finish_readonly();
                return Ok(0);
            }
            let count = deleted.len();
            limit_views(&mut txn, Origin::Others, count);
            let target = self.db.ingest_target(&table.name)?;
            let (target, rows) = (&target, &deleted[..]);
            match txn.apply_zset_rows(&[IngestRowsDelta { target, rows }]) {
                Err(fdb::Error::IngestTargetInvalid(_)) if attempt < ATTEMPTS => {
                    attempt += 1;
                    continue;
                }
                result => {
                    result?;
                }
            }
            committed(txn.commit())?;
            return Ok(count);
        }
    }

    /// Everything about spaces that are not here, see [`crate::outside`].
    pub fn outside(&self) -> Result<BTreeMap<u64, Outside>> {
        let txn = self.db.begin_owned_txn();
        let mut rows = Vec::new();
        for batch in txn.scan_all_arrow(self.own.outside.table, None)? {
            ExecBatch::new(batch.into_record_batch()).append_rows(&mut rows)?;
        }
        let _ = txn.finish_readonly();
        let read = |row: &Vec<fdb::Value>| match &row[..] {
            [fdb::Value::UInt64(space), fdb::Value::VarBytes(record)] => {
                Outside::decode(record).ok().map(|record| (*space, record))
            }
            _ => None,
        };
        (rows.iter())
            .map(|row| read(row).ok_or_else(|| damaged("frt_outside")))
            .collect()
    }

    /// Remember that a space is about to be joined, or with `None`, that nothing is left to do.
    pub fn set_outside(&self, space: u64, record: Option<&Outside>) -> Result<()> {
        let mut tx = self.space(space);
        tx.put_outside(record)?;
        let txn = tx.txn.take().expect("begun with the space");
        committed(txn.commit()).map(drop)
    }

    /// Leave a space: from this commit on, it is not here anymore. What is left of it is deleted
    /// by [`crate::join::purge_space`], also after a restart, because `record` stays.
    pub fn leave(&self, space: u64, record: &Outside) -> Result<()> {
        let mut tx = self.space(space);
        let Some((id, _)) = tx.find_own(self.own.space, &[space])? else {
            return Err(Error::Device(format!("space {space} does not exist")));
        };
        let table = self.own.space.table;
        tx.txn_mut().delete(table, id)?;
        tx.put_outside(Some(record))?;
        let txn = tx.txn.take().expect("begun with the space");
        committed(txn.commit()).map(drop)
    }

    /// Delete all `frt_*` metadata rows belonging to `space` (in `portion_rows` chunks for
    /// `frt_log` and `frt_outbox`, then atomically removing the remaining metadata rows).
    pub(crate) fn purge_space_metadata(&self, space: u64, portion_rows: usize) -> Result<()> {
        let prefix = [fdb::Value::UInt64(space)];
        let (lower, upper) =
            encode_scan_bounds(&prefix, None, None).expect("space prefix is non-null");
        let delete_own_portion = |ids: Ids, limit: usize| -> Result<usize> {
            let mut txn = self.db.begin_owned_txn();
            let mut row_ids = Vec::new();
            txn.index_scan_range(ids.key, &lower, upper.as_deref(), |id| {
                if txn.get(ids.table, id)?.is_some() {
                    row_ids.push(id);
                    if row_ids.len() >= limit {
                        return Ok(false);
                    }
                }
                Ok(true)
            })?;
            if row_ids.is_empty() {
                let _ = txn.finish_readonly();
                return Ok(0);
            }
            let count = row_ids.len();
            for id in row_ids {
                txn.delete(ids.table, id)?;
            }
            committed(txn.commit())?;
            Ok(count)
        };

        // Drain potentially large tables in bounded portions.
        for ids in [self.own.log, self.own.outbox, self.own.carried] {
            while delete_own_portion(ids, portion_rows)? > 0 {}
        }

        // Remove the small metadata tables and `frt_space` together in one transaction.
        let mut txn = self.db.begin_owned_txn();
        for ids in [
            self.own.seen,
            self.own.members,
            self.own.devices,
            self.own.epochs,
            self.own.invites,
            self.own.new_keys,
            self.own.removals,
            self.own.removed_keys,
            self.own.contacts,
            self.own.cards,
            self.own.refused,
            self.own.mail,
            self.own.space,
        ] {
            let mut row_ids = Vec::new();
            txn.index_scan_range(ids.key, &lower, upper.as_deref(), |id| {
                if txn.get(ids.table, id)?.is_some() {
                    row_ids.push(id);
                }
                Ok(true)
            })?;
            for id in row_ids {
                txn.delete(ids.table, id)?;
            }
        }
        committed(txn.commit())?;
        Ok(())
    }

    /// Count rows belonging to `space` in a shared table (for join preview).
    pub(crate) fn count_shared_space_rows(&self, space: u64, no: TableNo) -> Result<u64> {
        let ids = self.tables[usize::from(no.0)];
        let prefix = [fdb::Value::UInt64(space)];
        let (lower, upper) =
            encode_scan_bounds(&prefix, None, None).expect("space prefix is non-null");
        let txn = self.db.begin_owned_txn();
        let mut count = 0u64;
        txn.index_scan_range(ids.key, &lower, upper.as_deref(), |id| {
            if txn.get(ids.table, id)?.is_some() {
                count += 1;
            }
            Ok(true)
        })?;
        let _ = txn.finish_readonly();
        Ok(count)
    }
}

fn data_type(ty: ColumnType) -> DataType {
    match ty {
        ColumnType::Bool => DataType::Bool,
        ColumnType::Int32 => DataType::Int32,
        ColumnType::Int64 => DataType::Int64,
        ColumnType::UInt64 => DataType::UInt64,
        ColumnType::Float32 => DataType::Float32,
        ColumnType::Float64 => DataType::Float64,
        ColumnType::Timestamp => DataType::Timestamp,
        ColumnType::Text { .. } => DataType::VarChar,
        ColumnType::Bytes { .. } => DataType::VarBytes,
    }
}

fn positions(columns: &[ColumnNo]) -> Vec<usize> {
    columns.iter().map(|no| usize::from(no.0)).collect()
}

/// `(name, columns, unique, primary)`, as fdb wants it.
type IndexSpec = (String, Vec<usize>, bool, bool);

fn open_shared(
    db: &Database,
    schema: &Schema,
    defaults: &Defaults,
    no: TableNo,
    table: &Table,
) -> Result<Ids> {
    let columns = (0..)
        .map(ColumnNo)
        .zip(&table.columns)
        .map(|(column_no, column)| {
            let new = ColumnDef::new(&column.name, data_type(column.ty), column.nullable);
            match defaults.get(&(no, column_no)) {
                Some(default) => new.with_default(to_fdb(default)),
                None => new,
            }
        })
        .collect();
    let mut indexes = vec![key_index(&table.name, positions(&table.key))];
    for (_, index) in schema.unique_of(no) {
        let columns = positions(&index.columns);
        indexes.push((index.name.clone(), columns, true, false));
    }
    open_table(db, &table.name, columns, indexes)
}

/// A table of the caller, which other devices never see.
#[derive(Debug, Clone, Copy)]
pub struct LocalTable(Ids);

/// Open a table that is not shared. Its key are the first columns, and none can be `NULL`.
pub fn open_local(
    db: &Database,
    name: &str,
    columns: &[(&str, DataType)],
    key: usize,
) -> Result<LocalTable> {
    open_own(db, name, columns, key).map(LocalTable)
}

/// A row for a [`LocalTable`] whose key are numbers.
#[derive(Debug, Clone)]
pub struct LocalWrite {
    pub table: LocalTable,
    pub key: Vec<u64>,
    /// The other columns. `None` deletes the row, if it is there.
    pub others: Option<Vec<fdb::Value>>,
}

/// Open a table of the store. Its key are the first columns.
fn open_own(db: &Database, name: &str, columns: &[(&str, DataType)], key: usize) -> Result<Ids> {
    let columns = (columns.iter())
        .map(|&(column, ty)| {
            ColumnDef::new(
                column,
                ty,
                matches!(
                    column,
                    "effect"
                        | "stopped"
                        | "lost"
                        | "checkpoint_sig"
                        | "order_sig"
                        | "cert"
                        | "used_by"
                        | "role"
                        | "space_name"
                        | "server"
                        | "left_number"
                        | "left_secs"
                        | "waits_until"
                ),
            )
        })
        .collect();
    open_table(db, name, columns, vec![key_index(name, (0..key).collect())])
}

fn key_index(table: &str, columns: Vec<usize>) -> IndexSpec {
    (format!("{table}_key"), columns, true, true)
}

/// Create a table, or check that it is as expected. The first index is the one of the key.
fn open_table(
    db: &Database,
    name: &str,
    columns: Vec<ColumnDef>,
    indexes: Vec<IndexSpec>,
) -> Result<Ids> {
    if !db.table_exists(name) {
        let (table, ids) = db.create_table_with_indexes(name, columns, indexes)?;
        return Ok(Ids { table, key: ids[0] });
    }
    let table = db.table_id(name)?;
    let same_columns = {
        let stored = db.table_schema(table)?.columns;
        let form = |column: &ColumnDef| {
            let default = column.default.clone().map(OrdValue);
            let default = default.filter(|value| value.0 != fdb::Value::Null);
            (
                column.name.clone(),
                column.data_type,
                column.nullable,
                default,
            )
        };
        stored.iter().map(form).eq(columns.iter().map(form))
    };
    // Another unique index could refuse a change that all other devices accept. Ordinary indexes
    // may differ, because apps add them on a single device.
    let stored = db.list_indexes(table)?;
    let mut unique: Vec<IndexSpec> = (stored.iter())
        .filter(|index| index.unique)
        .map(|index| {
            let columns = index.column_indices.clone();
            (index.name.clone(), columns, true, index.is_primary)
        })
        .collect();
    let key = (stored.iter())
        .find(|index| index.is_primary)
        .map(|index| index.index_id);
    let mut expected = indexes;
    unique.sort();
    expected.sort();
    match key {
        Some(key) if same_columns && unique == expected => Ok(Ids { table, key }),
        _ => Err(Error::Bug(format!(
            "table '{name}' has other columns, defaults or unique indexes than the schema"
        ))),
    }
}

pub fn to_fdb(value: &Value) -> fdb::Value {
    match value {
        Value::Null => fdb::Value::Null,
        Value::Bool(value) => fdb::Value::Bool(*value),
        Value::Int32(value) => fdb::Value::Int32(*value),
        Value::Int64(value) => fdb::Value::Int64(*value),
        Value::UInt64(value) => fdb::Value::UInt64(*value),
        Value::Float32(value) => fdb::Value::Float32(*value),
        Value::Float64(value) => fdb::Value::Float64(*value),
        Value::Timestamp(value) => fdb::Value::Timestamp(*value),
        Value::Text(text) => fdb::Value::VarChar(text.clone()),
        Value::Bytes(bytes) => fdb::Value::VarBytes(bytes.clone()),
    }
}

fn from_fdb(value: fdb::Value) -> Result<Value> {
    Ok(match value {
        fdb::Value::Null => Value::Null,
        fdb::Value::Bool(value) => Value::Bool(value),
        fdb::Value::Int32(value) => Value::Int32(value),
        fdb::Value::Int64(value) => Value::Int64(value),
        fdb::Value::UInt64(value) => Value::UInt64(value),
        fdb::Value::Float32(value) => Value::Float32(value),
        fdb::Value::Float64(value) => Value::Float64(value),
        fdb::Value::Timestamp(value) => Value::Timestamp(value),
        fdb::Value::VarChar(text) => Value::Text(text),
        fdb::Value::VarBytes(bytes) => Value::Bytes(bytes),
        fdb::Value::List { .. } => {
            return Err(Error::Bug("a shared table contains an array".into()));
        }
    })
}

/// A row of a shared table, or of a view that shows all its columns.
pub fn row_from_fdb(values: Vec<fdb::Value>) -> Result<Row> {
    values.into_iter().map(from_fdb).collect()
}

/// For a row that this module cannot have written.
fn damaged(table: &str) -> Error {
    Error::Device(format!("a row of '{table}' is damaged"))
}

/// Transactions on one space of a database, see [`Tx`].
pub struct FdbTx<'a> {
    store: &'a FdbStore,
    space: u64,
    /// Begins with the first call after a write.
    txn: OnceCell<OwnedTransaction>,
    stop: Option<CancelToken>,
    hook: Option<Hook<'a>>,
}

/// Rows of each table, and whether each of them comes (1) or goes (-1).
type Weighted = BTreeMap<TableNo, Vec<(Vec<fdb::Value>, i64)>>;

/// What a transaction does next, or has just done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Point {
    Read,
    Write,
    Commit,
    /// Afterwards, a failure can only mean that nobody knows about the commit.
    Committed,
}

/// Called at every [`Point`]. An error ends the transaction.
pub type Hook<'a> = Box<dyn Fn(Point) -> Result<()> + 'a>;

impl<'a> FdbTx<'a> {
    fn txn(&self) -> &OwnedTransaction {
        self.txn.get_or_init(|| self.store.db.begin_owned_txn())
    }

    fn txn_mut(&mut self) -> &mut OwnedTransaction {
        self.txn();
        self.txn.get_mut().expect("begun above")
    }

    /// The store checks whether it may still write here. Tests can also fail
    /// individual calls or copy the files as they are at that moment.
    pub fn set_hook(&mut self, hook: Option<Hook<'a>>) {
        self.hook = hook;
    }

    /// Once the token is cancelled, every call ends with [`Error::Stopped`] before it does the next
    /// thing in fdb. A commit that has begun is finished.
    pub fn set_stop(&mut self, token: Option<CancelToken>) {
        self.stop = token;
    }

    /// Stands before every call of fdb, and behind the commit.
    fn at(&self, point: Point) -> Result<()> {
        let stopped = self.stop.as_ref().is_some_and(CancelToken::is_cancelled);
        if stopped && point != Point::Committed {
            return Err(Error::Stopped);
        }
        self.hook.as_ref().map_or(Ok(()), |hook| hook(point))
    }

    /// The visible row that has these values in an index.
    ///
    /// The index also returns rows that were deleted, or have other values by now. So only the row
    /// itself decides.
    fn find(
        &self,
        table: TableId,
        index: IndexId,
        values: &[fdb::Value],
        matches: impl Fn(&[fdb::Value]) -> bool,
    ) -> Result<Option<(RowId, Vec<fdb::Value>)>> {
        self.at(Point::Read)?;
        for id in self.txn().index_get(index, values)? {
            self.at(Point::Read)?;
            if let Some(row) = self.txn().get(table, id)?
                && matches(&row.values)
            {
                return Ok(Some((id, row.values)));
            }
        }
        Ok(None)
    }

    /// The row of a shared table that has these values in an index.
    fn find_shared(
        &self,
        table: TableId,
        index: IndexId,
        columns: &[ColumnNo],
        values: &[Value],
    ) -> Result<Option<Row>> {
        let wanted: Vec<_> = values.iter().map(to_fdb).collect();
        let matches = |row: &[fdb::Value]| {
            (columns.iter().zip(values)).all(|(no, value)| {
                from_fdb(row[usize::from(no.0)].clone()).is_ok_and(|stored| stored == *value)
            })
        };
        let row = self.find(table, index, &wanted, matches)?;
        row.map(|(_, row)| row_from_fdb(row)).transpose()
    }

    /// The row of an own table matching an arbitrary key value tuple.
    fn find_own_values(
        &self,
        ids: Ids,
        values: &[fdb::Value],
    ) -> Result<Option<(RowId, Vec<fdb::Value>)>> {
        self.find(ids.table, ids.key, values, |row| row.starts_with(values))
    }

    /// The row of an own table that has these numbers in its first columns.
    fn find_own(&self, ids: Ids, key: &[u64]) -> Result<Option<(RowId, Vec<fdb::Value>)>> {
        let values: Vec<_> = key.iter().copied().map(fdb::Value::UInt64).collect();
        self.find_own_values(ids, &values)
    }

    /// The row of a local table with this key, in the same version as everything else here.
    pub fn local_row(&self, table: LocalTable, key: &[u64]) -> Result<Option<Vec<fdb::Value>>> {
        Ok(self.find_own(table.0, key)?.map(|(_, row)| row))
    }

    /// All rows of a local table that have this number in the first column of their key.
    pub fn local_rows(&self, table: LocalTable, first: u64) -> Result<Vec<Vec<fdb::Value>>> {
        self.rows_of(table.0, first, 0, |_| true)
    }

    /// Role of `person` in this space, read in the same MVCC snapshot as everything else here.
    pub fn member_role(&self, person: PersonKey) -> Result<Option<Role>> {
        let key = [
            fdb::Value::UInt64(self.space),
            fdb::Value::VarBytes(person.0.into()),
        ];
        let Some((_, row)) = self.find_own_values(self.store.own.members, &key)? else {
            return Ok(None);
        };
        match row[..] {
            [_, _, fdb::Value::Int32(role)] => Role::from_i32(role)
                .map(Some)
                .ok_or_else(|| damaged("frt_members")),
            _ => Err(damaged("frt_members")),
        }
    }

    /// The own changes that did not apply at their place in the log (`frt_refused`), and why. A
    /// decision about members has no reason.
    pub fn refused(&self) -> Result<BTreeMap<u64, Option<Refusal>>> {
        let rows = self.own_rows(self.store.own.refused, 0, |_| true)?;
        (rows.iter())
            .map(|row| {
                let found = match &row[..] {
                    [_, fdb::Value::UInt64(number), fdb::Value::VarBytes(reason)] => {
                        match &reason[..] {
                            [] => Some((*number, None)),
                            bytes => Refusal::decode(bytes).map(|found| (*number, Some(found))),
                        }
                    }
                    _ => None,
                };
                found.ok_or_else(|| damaged("frt_refused"))
            })
            .collect()
    }

    /// Visible rows of this space in an own table, by the second (`UInt64`) column of its key.
    ///
    /// `goes_on` sees each row and tells whether to take it and go on.
    fn own_rows(
        &self,
        ids: Ids,
        from: u64,
        goes_on: impl FnMut(&[fdb::Value]) -> bool,
    ) -> Result<Vec<Vec<fdb::Value>>> {
        self.rows_of(ids, self.space, from, goes_on)
    }

    /// All visible rows of this space in an own table whose primary key begins with `space: UInt64`.
    fn own_space_rows(&self, ids: Ids) -> Result<Vec<Vec<fdb::Value>>> {
        self.own_space_columns(ids, None)
    }

    /// The same with only these columns.
    fn own_space_columns(
        &self,
        ids: Ids,
        columns: Option<&[usize]>,
    ) -> Result<Vec<Vec<fdb::Value>>> {
        let mut rows = Vec::new();
        let prefix = [fdb::Value::UInt64(self.space)];
        let (lower, upper) =
            encode_scan_bounds(&prefix, None, None).expect("space prefix is non-null");
        self.at(Point::Read)?;
        let txn = self.txn();
        txn.index_scan_range(ids.key, &lower, upper.as_deref(), |id| {
            let Some(row) = txn.get_projected(ids.table, id, columns)? else {
                return Ok(true);
            };
            rows.push(row.values);
            Ok(true)
        })?;
        Ok(rows)
    }

    fn rows_of(
        &self,
        ids: Ids,
        first: u64,
        from: u64,
        mut goes_on: impl FnMut(&[fdb::Value]) -> bool,
    ) -> Result<Vec<Vec<fdb::Value>>> {
        let mut rows = Vec::new();
        let first = [fdb::Value::UInt64(first)];
        let from = fdb::Value::UInt64(from);
        let (lower, upper) = encode_scan_bounds(&first, Some((&from, true)), None)
            .expect("neither of the two is NULL");
        self.at(Point::Read)?;
        let txn = self.txn();
        txn.index_scan_range(ids.key, &lower, upper.as_deref(), |id| {
            // The key of a row in these tables never changes, so a visible row has the one from
            // the index.
            let Some(row) = txn.get(ids.table, id)? else {
                return Ok(true);
            };
            let taken = goes_on(&row.values);
            if taken {
                rows.push(row.values);
            }
            Ok(taken)
        })?;
        Ok(rows)
    }

    /// All rows of the shared tables, in all spaces.
    pub fn all_rows(&self) -> Result<BTreeMap<TableNo, BTreeMap<Key, Row>>> {
        let mut tables = BTreeMap::new();
        for ((no, table), ids) in self.store.schema.tables().zip(&self.store.tables) {
            let mut values = Vec::new();
            self.at(Point::Read)?;
            for batch in self.txn().scan_all_arrow(ids.table, None)? {
                ExecBatch::new(batch.into_record_batch()).append_rows(&mut values)?;
            }
            let mut rows = BTreeMap::new();
            for row in values {
                let row = row_from_fdb(row)?;
                if let Some(twice) = rows.insert(table.key_of(&row), row) {
                    return Err(Error::Bug(format!("two rows have the key of {twice:?}")));
                }
            }
            tables.insert(no, rows);
        }
        Ok(tables)
    }

    /// Refuse to write if somebody has created another unique index since the store was opened. It
    /// could refuse a change that all other devices accept.
    ///
    /// One that is created after this makes the target of the write invalid.
    fn check_unique(&self, no: TableNo, table: &Table) -> Result<()> {
        let store = self.store;
        let key = store.tables[usize::from(no.0)].key;
        let ours = (store.schema.unique_of(no)).map(|(no, _)| store.unique[usize::from(no.0)]);
        let ours: Vec<_> = ours.chain([key]).collect();
        for index in store
            .db
            .list_indexes(store.tables[usize::from(no.0)].table)?
        {
            if index.unique && !ours.contains(&index.index_id) {
                return Err(Error::Device(format!(
                    "the unique index '{}' must not be on the shared table '{}'",
                    index.name, table.name
                )));
            }
        }
        Ok(())
    }

    fn write_rows(&mut self, difference: &[RowChange]) -> Result<()> {
        for portion in self.portions(difference) {
            self.write_portion(&portion)?;
        }
        Ok(())
    }

    /// Divide a change so that fdb can write the portions one after the other.
    ///
    /// Two rows can swap their values in a unique index, which fdb only accepts within one call. So
    /// all rows that get or lose such a value stay together, however many bytes they have. Rows
    /// that are deleted come first and make their values free.
    fn portions<'r>(&self, difference: &'r [RowChange]) -> Vec<Vec<&'r RowChange>> {
        let bytes = |change: &RowChange| -> usize {
            let rows = change.old.iter().chain(&change.new);
            rows.map(row_bytes).sum()
        };
        if difference.iter().map(bytes).sum::<usize>() <= self.store.portion_bytes {
            return vec![difference.iter().collect()];
        }
        let passes = |change: &&RowChange| {
            let unique = self.store.schema.unique().map(|(_, index)| index);
            let mut unique = unique.filter(|index| index.table == change.table);
            unique.any(|index| {
                let values = |row: &Option<Row>| row.as_ref().and_then(|row| index.values_of(row));
                values(&change.old) != values(&change.new)
            })
        };
        let (deleted, others): (Vec<_>, Vec<_>) =
            (difference.iter()).partition(|change| change.new.is_none());
        let (passing, others): (Vec<_>, Vec<_>) = others.into_iter().partition(passes);
        let mut portions = Vec::new();
        for (rows, divide) in [(deleted, true), (passing, false), (others, true)] {
            let (mut portion, mut left) = (Vec::new(), self.store.portion_bytes);
            for change in rows {
                portion.push(change);
                left = left.saturating_sub(bytes(change));
                if divide && left == 0 {
                    portions.push(std::mem::take(&mut portion));
                    left = self.store.portion_bytes;
                }
            }
            if !portion.is_empty() {
                portions.push(portion);
            }
        }
        portions
    }

    fn write_portion(&mut self, portion: &[&RowChange]) -> Result<()> {
        let mut tables = Weighted::new();
        for change in portion {
            let rows = tables.entry(change.table).or_default();
            for (row, weight) in [(&change.old, -1), (&change.new, 1)] {
                if let Some(row) = row {
                    rows.push((row.iter().map(to_fdb).collect(), weight));
                }
            }
        }
        let mut attempt = 1;
        loop {
            let targets = self.targets(&tables)?;
            if targets.is_empty() {
                return Ok(());
            }
            let delta = targets.iter().zip(tables.values());
            let delta: Vec<_> = delta
                .map(|(target, rows)| IngestRowsDelta { target, rows })
                .collect();
            self.at(Point::Write)?;
            match self.txn_mut().apply_zset_rows(&delta) {
                // An index was finished or dropped just now. fdb notices that before it writes
                // anything.
                Err(fdb::Error::IngestTargetInvalid(_)) if attempt < ATTEMPTS => attempt += 1,
                result => return Ok(result.map(|_| ())?),
            }
        }
    }

    /// The tables of some rows, in the same order.
    fn targets(&self, tables: &Weighted) -> Result<Vec<IngestTarget>> {
        let mut targets = Vec::new();
        for &no in tables.keys() {
            let table = (self.store.schema.table(no))
                .ok_or_else(|| Error::Bug(format!("unknown table {no:?}")))?;
            // Another index makes a target invalid, so it is not kept. Resolving it again and
            // looking at the indexes takes less than 2 µs.
            self.at(Point::Read)?;
            targets.push(self.store.db.ingest_target(&table.name)?);
            self.check_unique(no, table)?;
        }
        Ok(targets)
    }

    /// Insert a row into an own table, or replace all of it (arbitrary key values).
    fn put_values(&mut self, ids: Ids, key: &[fdb::Value], others: Vec<fdb::Value>) -> Result<()> {
        let old = self.find_own_values(ids, key)?;
        self.at(Point::Write)?;
        if let Some((id, _)) = old {
            let others: Vec<_> = (key.len()..).zip(others).collect();
            self.txn_mut().update(ids.table, id, &others)?;
        } else {
            let row = key.iter().cloned().chain(others).collect();
            self.txn_mut().insert(ids.table, row)?;
        }
        Ok(())
    }

    /// Insert a row into an own table, or replace all of it (`UInt64` key).
    fn put(&mut self, ids: Ids, key: &[u64], others: Vec<fdb::Value>) -> Result<()> {
        let values: Vec<_> = key.iter().copied().map(fdb::Value::UInt64).collect();
        self.put_values(ids, &values, others)
    }

    /// Delete a row from an own table if present.
    fn delete_values(&mut self, ids: Ids, key: &[fdb::Value]) -> Result<()> {
        if let Some((id, _)) = self.find_own_values(ids, key)? {
            self.at(Point::Write)?;
            self.txn_mut().delete(ids.table, id)?;
        }
        Ok(())
    }

    fn put_outside(&mut self, record: Option<&Outside>) -> Result<()> {
        let (ids, key) = (self.store.own.outside, [self.space]);
        let Some(record) = record else {
            return self.delete_values(ids, &key.map(fdb::Value::UInt64));
        };
        let bytes = record.encode();
        let bytes = bytes.map_err(|err| Error::Device(format!("this cannot be kept: {err}")))?;
        self.put(ids, &key, vec![fdb::Value::VarBytes(bytes)])
    }

    /// The same as [`Tx::write`], and rows of local tables in the same transaction. Returns the
    /// version of the database with all of it.
    pub fn write_with(
        &mut self,
        difference: &[RowChange],
        records: &Records,
        local: &[LocalWrite],
    ) -> Result<u64> {
        // Whatever happens, the next call begins a new transaction. Dropping this one undoes it.
        limit_views(self.txn_mut(), records.origin, difference.len());
        let written = (self.write_rows(difference))
            .and_then(|()| self.write_records(records))
            .and_then(|()| self.write_local(local))
            .and_then(|()| self.at(Point::Commit));
        let txn = self.txn.take().expect("begun above");
        written?;
        let version = committed(txn.commit())?;
        self.at(Point::Committed)?;
        Ok(version)
    }

    fn write_local(&mut self, local: &[LocalWrite]) -> Result<()> {
        for write in local {
            let ids = write.table.0;
            if let Some(others) = &write.others {
                self.put(ids, &write.key, others.clone())?;
            } else if let Some((id, _)) = self.find_own(ids, &write.key)? {
                self.at(Point::Write)?;
                self.txn_mut().delete(ids.table, id)?;
            }
        }
        Ok(())
    }

    fn write_records(&mut self, records: &Records) -> Result<()> {
        use fdb::Value::{Bool, Int32, Null, UInt64, VarBytes};

        let store: &'a FdbStore = self.store;
        let own = &store.own;
        if let Some(meta) = &records.meta {
            let others = vec![
                VarBytes(meta.home.0.into()),
                UInt64(meta.term),
                (meta.name.as_ref()).map_or(Null, |name| VarBytes(name.as_str().as_bytes().into())),
                (meta.server.as_ref()).map_or(Null, |server| VarBytes(server.encode())),
                UInt64(meta.epoch),
                VarBytes(meta.epoch_tag.0.into()),
                UInt64(meta.next_number),
                UInt64(meta.log_number),
                VarBytes(meta.log_hash.0.into()),
                (meta.checkpoint).map_or(Null, |cp| VarBytes(cp.encode())),
                VarBytes(meta.row_lthash.to_bytes().into()),
                (meta.stopped).map_or(Null, |stop| VarBytes(encode_stop(stop))),
                (meta.lost.as_ref()).map_or(Null, |lost| VarBytes(encode_lost(lost))),
                UInt64(meta.arrived),
            ];
            self.put(own.space, &[self.space], others)?;
        }
        for (&number, write) in &records.outbox {
            let state = |state: &OutboxState| match state {
                OutboxState::Applied(effect) => {
                    (VarBytes(encode_effect(effect)), Int32(STATE_APPLIED))
                }
                OutboxState::Blocked => (Null, Int32(STATE_BLOCKED)),
            };
            if let OutboxWrite::Add(payload, new) = write {
                let (effect, state) = state(new);
                let payload = VarBytes(payload.encode());
                let row = vec![UInt64(self.space), UInt64(number), payload, effect, state];
                self.at(Point::Write)?;
                self.txn_mut().insert(own.outbox.table, row)?;
                continue;
            }
            let Some((id, _)) = self.find_own(own.outbox, &[self.space, number])? else {
                return Err(Error::Bug(format!("the outbox has no change {number}")));
            };
            self.at(Point::Write)?;
            if let OutboxWrite::SetState(new) = write {
                let (effect, state) = state(new);
                let new = [(OUTBOX_EFFECT, effect), (OUTBOX_STATE, state)];
                self.txn_mut().update(own.outbox.table, id, &new)?;
            } else {
                self.txn_mut().delete(own.outbox.table, id)?;
            }
        }
        for entry in &records.log {
            let row = vec![
                UInt64(self.space),
                UInt64(entry.number),
                UInt64(entry.term),
                UInt64(entry.epoch),
                VarBytes(entry.device.0.into()),
                UInt64(entry.device_number),
                VarBytes(entry.payload.encode()),
                Bool(entry.applied),
                VarBytes(entry.hash.0.into()),
                entry
                    .order_sig
                    .as_ref()
                    .map_or(Null, |sig| VarBytes(sig.clone())),
            ];
            self.at(Point::Write)?;
            self.txn_mut().insert(own.log.table, row)?;
        }
        for (device, &number) in &records.seen {
            let key = [UInt64(self.space), VarBytes(device.0.into())];
            self.put_values(own.seen, &key, vec![UInt64(number)])?;
        }
        for (person, role) in &records.members {
            let key = [UInt64(self.space), VarBytes(person.0.into())];
            match role {
                Some(role) => self.put_values(own.members, &key, vec![Int32(role.as_i32())])?,
                None => self.delete_values(own.members, &key)?,
            }
        }
        for (device, rec) in &records.devices {
            let key = [UInt64(self.space), VarBytes(device.0.into())];
            let others = vec![
                VarBytes(rec.person.0.into()),
                VarBytes(rec.x25519.0.into()),
                VarBytes(rec.cert.encode()),
                Bool(rec.active),
            ];
            self.put_values(own.devices, &key, others)?;
        }
        for (&epoch, rec) in &records.epochs {
            let others = vec![
                VarBytes(rec.key.as_bytes().to_vec()),
                VarBytes(rec.space_tag.0.into()),
            ];
            self.put(own.epochs, &[self.space, epoch], others)?;
        }
        for (secret_hash, rec) in &records.invites {
            let key = [UInt64(self.space), VarBytes(secret_hash.0.into())];
            let others = vec![
                (rec.role).map_or(Null, |role| Int32(role.as_i32())),
                UInt64(rec.expires),
                (rec.used_by).map_or(Null, |device| VarBytes(device.0.into())),
            ];
            self.put_values(own.invites, &key, others)?;
        }
        for (tag, new) in &records.new_keys {
            let key = [UInt64(self.space), VarBytes(tag.0.into())];
            match new {
                Some(new) => {
                    self.put_values(own.new_keys, &key, vec![VarBytes(new.as_bytes().to_vec())])?;
                }
                None => self.delete_values(own.new_keys, &key)?,
            }
        }
        for (device, notice) in &records.removals {
            let key = [UInt64(self.space), VarBytes(device.0.into())];
            self.put_values(own.removals, &key, vec![VarBytes(notice.encode())])?;
        }
        for (device, connection) in &records.removed_keys {
            let key = [UInt64(self.space), VarBytes(device.0.into())];
            self.put_values(own.removed_keys, &key, vec![VarBytes(connection.0.into())])?;
        }
        for (device, contact) in &records.contacts {
            let key = [UInt64(self.space), VarBytes(device.0.into())];
            match contact {
                Some(contact) => {
                    self.put_values(own.contacts, &key, vec![VarBytes(contact.encode())])?;
                }
                None => self.delete_values(own.contacts, &key)?,
            }
        }
        for (person, card) in &records.cards {
            let key = [UInt64(self.space), VarBytes(person.0.into())];
            match card {
                Some(card) => {
                    self.put_values(own.cards, &key, vec![VarBytes(card.encode())])?;
                }
                None => self.delete_values(own.cards, &key)?,
            }
        }
        for (&(author, number), envelope) in &records.carried {
            let key = [
                UInt64(self.space),
                VarBytes(author.0.into()),
                UInt64(number),
            ];
            match envelope {
                Some(envelope) => {
                    let others = vec![
                        UInt64(envelope.last_number()),
                        UInt64(envelope.encoded_len() as u64),
                        VarBytes(envelope.encode()),
                    ];
                    self.put_values(own.carried, &key, others)?;
                }
                None => self.delete_values(own.carried, &key)?,
            }
        }
        match &records.mail {
            Some(Some(mail)) => {
                let (number, secs) = mail.left.unzip();
                let others = vec![
                    VarBytes(mail.server.encode()),
                    number.map_or(Null, UInt64),
                    secs.map_or(Null, UInt64),
                    mail.waits_until.map_or(Null, UInt64),
                    VarBytes(mail.memory.clone()),
                ];
                self.put(own.mail, &[self.space], others)?;
            }
            Some(None) => self.delete_values(own.mail, &[UInt64(self.space)])?,
            None => {}
        }
        for (&number, reason) in &records.refused {
            self.at(Point::Write)?;
            let reason = reason.map_or(Vec::new(), |reason| reason.encode().into());
            let row = vec![UInt64(self.space), UInt64(number), VarBytes(reason)];
            self.txn_mut().insert(own.refused.table, row)?;
        }
        Ok(())
    }
}

impl FdbTx<'_> {
    /// The rows of an own table `(space, device, value)`.
    fn of_devices<V>(
        &self,
        ids: Ids,
        table: &str,
        decode: impl Fn(&[u8]) -> Option<V>,
    ) -> Result<BTreeMap<DeviceKey, V>> {
        let value = |row: Vec<fdb::Value>| {
            let [_, fdb::Value::VarBytes(device), fdb::Value::VarBytes(value)] = &row[..] else {
                return None;
            };
            Some((DeviceKey(bytes32(device)?), decode(value)?))
        };
        let rows = self.own_space_rows(ids)?;
        (rows.into_iter())
            .map(|row| value(row).ok_or_else(|| damaged(table)))
            .collect()
    }
}

impl Tx for FdbTx<'_> {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        let no = usize::from(table.0);
        let ids = self.store.tables[no];
        let columns = &self.store.schema.table(table).expect("has an ID").key;
        self.find_shared(ids.table, ids.key, columns, &key.0)
    }

    fn unique_owner(&self, no: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        let index = self.store.schema.index(no).expect("an index of the schema");
        let table = (self.store.schema.table(index.table)).expect("an index has a table");
        let ids = self.store.tables[usize::from(index.table.0)];
        let id = self.store.unique[usize::from(no.0)];
        let row = self.find_shared(ids.table, id, &index.columns, values)?;
        Ok(row.map(|row| table.key_of(&row)))
    }

    fn meta(&self) -> Result<Option<Meta>> {
        let Some((_, row)) = self.find_own(self.store.own.space, &[self.space])? else {
            return Ok(None);
        };
        decode_meta_row(&row).map(Some)
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        let schema = &self.store.schema;
        let rows = self.own_rows(self.store.own.outbox, 0, |_| true)?;
        rows.into_iter()
            .map(|row| decode_outbox_row(schema, &row))
            .collect()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        use fdb::Value::{Bool, Null, UInt64, VarBytes};

        let (mut count, mut bytes) = (0, 0);
        let rows = self.own_rows(self.store.own.log, from, |row| {
            let len = |column: usize| match &row[column] {
                VarBytes(bytes) => bytes.len(),
                _ => 0,
            };
            let len = len(LOG_PAYLOAD) + len(LOG_ORDER_SIG);
            let fits = limit.fits(count, bytes, len);
            count += 1;
            bytes = bytes.saturating_add(len);
            fits
        })?;
        let entry = |row: Vec<fdb::Value>| {
            let [
                _,
                UInt64(number),
                UInt64(term),
                UInt64(epoch),
                VarBytes(device),
                UInt64(device_number),
                VarBytes(payload),
                Bool(applied),
                VarBytes(entry_hash),
                order_sig,
            ] = &row[..]
            else {
                return None;
            };
            let order_sig = match order_sig {
                Null => None,
                VarBytes(bytes) => Some(bytes.clone()),
                _ => return None,
            };
            Some(LogEntry {
                number: *number,
                term: *term,
                epoch: *epoch,
                device: DeviceKey(bytes32(device)?),
                device_number: *device_number,
                payload: LogPayload::decode(&self.store.schema, payload).ok()?,
                applied: *applied,
                hash: Hash(bytes32(entry_hash)?),
                order_sig,
            })
        };
        (rows.into_iter())
            .map(|row| entry(row).ok_or_else(|| damaged("frt_log")))
            .collect()
    }

    fn seen(&self) -> Result<BTreeMap<DeviceKey, u64>> {
        let rows = self.own_space_rows(self.store.own.seen)?;
        rows.into_iter().map(|row| decode_seen_row(&row)).collect()
    }

    fn members(&self) -> Result<BTreeMap<PersonKey, Role>> {
        let rows = self.own_space_rows(self.store.own.members)?;
        rows.into_iter()
            .map(|row| decode_member_row(&row))
            .collect()
    }

    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
        let rows = self.own_space_rows(self.store.own.devices)?;
        rows.into_iter()
            .map(|row| decode_device_row(&row))
            .collect()
    }

    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
        use fdb::Value::{UInt64, VarBytes};

        let rows = self.own_rows(self.store.own.epochs, 0, |_| true)?;
        (rows.into_iter())
            .map(|row| {
                let [_, UInt64(epoch), VarBytes(key), VarBytes(tag)] = &row[..] else {
                    return Err(damaged("frt_epochs"));
                };
                let key = EpochKey::from_bytes(bytes32(key).ok_or_else(|| damaged("frt_epochs"))?);
                let space_tag = SpaceTag(bytes32(tag).ok_or_else(|| damaged("frt_epochs"))?);
                Ok((
                    *epoch,
                    EpochRecord {
                        epoch: *epoch,
                        key,
                        space_tag,
                    },
                ))
            })
            .collect()
    }

    fn invites(&self) -> Result<BTreeMap<Hash, InviteRecord>> {
        use fdb::Value::{Int32, Null, UInt64, VarBytes};

        let rows = self.own_space_rows(self.store.own.invites)?;
        (rows.into_iter())
            .map(|row| {
                let [_, VarBytes(secret_hash), role, UInt64(expires), used_by] = &row[..] else {
                    return Err(damaged("frt_invites"));
                };
                let secret_hash = Hash(bytes32(secret_hash).ok_or_else(|| damaged("frt_invites"))?);
                let role = match role {
                    Null => None,
                    Int32(role) => {
                        Some(Role::from_i32(*role).ok_or_else(|| damaged("frt_invites"))?)
                    }
                    _ => return Err(damaged("frt_invites")),
                };
                let used_by = match used_by {
                    Null => None,
                    VarBytes(device) => Some(DeviceKey(
                        bytes32(device).ok_or_else(|| damaged("frt_invites"))?,
                    )),
                    _ => return Err(damaged("frt_invites")),
                };
                Ok((
                    secret_hash,
                    InviteRecord {
                        secret_hash,
                        role,
                        expires: *expires,
                        used_by,
                    },
                ))
            })
            .collect()
    }

    fn new_keys(&self) -> Result<BTreeMap<SpaceTag, EpochKey>> {
        use fdb::Value::VarBytes;

        let new_key = |row: Vec<fdb::Value>| {
            let [_, VarBytes(tag), VarBytes(key)] = &row[..] else {
                return None;
            };
            Some((SpaceTag(bytes32(tag)?), EpochKey::from_bytes(bytes32(key)?)))
        };
        let rows = self.own_space_rows(self.store.own.new_keys)?;
        (rows.into_iter())
            .map(|row| new_key(row).ok_or_else(|| damaged("frt_new_keys")))
            .collect()
    }

    fn removals(&self) -> Result<BTreeMap<DeviceKey, RemovedNotice>> {
        self.of_devices(self.store.own.removals, "frt_removals", |bytes| {
            RemovedNotice::decode(bytes).ok()
        })
    }

    fn removed_keys(&self) -> Result<BTreeMap<DeviceKey, ConnectionKey>> {
        self.of_devices(self.store.own.removed_keys, "frt_removed_keys", |bytes| {
            bytes32(bytes).map(ConnectionKey)
        })
    }

    fn contacts(&self) -> Result<BTreeMap<DeviceKey, Contact>> {
        self.of_devices(self.store.own.contacts, "frt_contacts", |bytes| {
            Contact::decode(bytes).ok()
        })
    }

    fn cards(&self) -> Result<BTreeMap<PersonKey, PersonCard>> {
        // The keys of people have the same form as those of devices.
        let cards = self.of_devices(self.store.own.cards, "frt_cards", |bytes| {
            PersonCard::decode(bytes).ok()
        })?;
        let cards = cards.into_iter();
        Ok(cards.map(|(key, card)| (PersonKey(key.0), card)).collect())
    }

    fn carried(&self) -> Result<BTreeMap<(DeviceKey, u64), Carried>> {
        use fdb::Value::{UInt64, VarBytes};

        // Without the envelopes, which can be 64 MB together.
        let rows = self.own_space_columns(self.store.own.carried, Some(&CARRIED_ABOUT))?;
        let about = |row: Vec<fdb::Value>| {
            let [
                VarBytes(author),
                UInt64(number),
                UInt64(last),
                UInt64(bytes),
            ] = &row[..]
            else {
                return None;
            };
            let (last, bytes) = (*last, *bytes);
            Some((
                (DeviceKey(bytes32(author)?), *number),
                Carried { last, bytes },
            ))
        };
        (rows.into_iter())
            .map(|row| about(row).ok_or_else(|| damaged("frt_carried")))
            .collect()
    }

    fn carried_envelope(&self, author: DeviceKey, number: u64) -> Result<Option<Envelope>> {
        use fdb::Value::{UInt64, VarBytes};

        let key = [
            UInt64(self.space),
            VarBytes(author.0.into()),
            UInt64(number),
        ];
        let Some((_, row)) = self.find_own_values(self.store.own.carried, &key)? else {
            return Ok(None);
        };
        let Some(VarBytes(envelope)) = row.last() else {
            return Err(damaged("frt_carried"));
        };
        let envelope = Envelope::decode(envelope).map_err(|_| damaged("frt_carried"))?;
        Ok(Some(envelope))
    }

    fn mail(&self) -> Result<Option<MailRecord>> {
        use fdb::Value::{Null, UInt64, VarBytes};

        let Some((_, row)) = self.find_own(self.store.own.mail, &[self.space])? else {
            return Ok(None);
        };
        let [
            _,
            VarBytes(server),
            number,
            secs,
            waits_until,
            VarBytes(memory),
        ] = &row[..]
        else {
            return Err(damaged("frt_mail"));
        };
        let left = match (number, secs) {
            (Null, Null) => None,
            (&UInt64(number), &UInt64(secs)) => Some((number, secs)),
            _ => return Err(damaged("frt_mail")),
        };
        let waits_until = match waits_until {
            Null => None,
            &UInt64(until) => Some(until),
            _ => return Err(damaged("frt_mail")),
        };
        Ok(Some(MailRecord {
            server: Server::decode(server).map_err(|_| damaged("frt_mail"))?,
            left,
            waits_until,
            memory: memory.clone(),
        }))
    }

    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()> {
        self.write_with(difference, records, &[]).map(|_| ())
    }
}

impl Drop for FdbTx<'_> {
    fn drop(&mut self) {
        // It has only read. Unlike undoing it, this writes nothing to the log, and it cannot fail
        // without having written.
        if let Some(txn) = self.txn.take() {
            let _ = txn.finish_readonly();
        }
    }
}

fn bytes32(bytes: &[u8]) -> Option<[u8; 32]> {
    bytes.try_into().ok()
}

pub(crate) fn decode_meta_row(row: &[fdb::Value]) -> Result<Meta> {
    use fdb::Value::{Null, UInt64, VarBytes};

    let [
        _,
        VarBytes(home),
        UInt64(term),
        name,
        server,
        UInt64(epoch),
        VarBytes(epoch_tag),
        UInt64(next_number),
        UInt64(log_number),
        VarBytes(log),
        checkpoint_sig,
        VarBytes(row_lthash),
        stopped,
        lost,
        UInt64(arrived),
    ] = row
    else {
        return Err(damaged("frt_space"));
    };
    Ok(Meta {
        home: DeviceKey(bytes32(home).ok_or_else(|| damaged("frt_space"))?),
        term: *term,
        name: match name {
            Null => None,
            VarBytes(name) => {
                let name = str::from_utf8(name)
                    .ok()
                    .and_then(|name| Name::new(name).ok());
                Some(name.ok_or_else(|| damaged("frt_space"))?)
            }
            _ => return Err(damaged("frt_space")),
        },
        server: match server {
            Null => None,
            VarBytes(server) => Some(Server::decode(server).map_err(|_| damaged("frt_space"))?),
            _ => return Err(damaged("frt_space")),
        },
        epoch: *epoch,
        epoch_tag: SpaceTag(bytes32(epoch_tag).ok_or_else(|| damaged("frt_space"))?),
        next_number: *next_number,
        log_number: *log_number,
        log_hash: Hash(bytes32(log).ok_or_else(|| damaged("frt_space"))?),
        checkpoint: match checkpoint_sig {
            Null => None,
            VarBytes(bytes) => {
                Some(HomeCheckpoint::decode(bytes).map_err(|_| damaged("frt_space"))?)
            }
            _ => return Err(damaged("frt_space")),
        },
        row_lthash: LtHash16::from_bytes(row_lthash).ok_or_else(|| damaged("frt_space"))?,
        stopped: match stopped {
            Null => None,
            VarBytes(stop) => Some(decode_stop(stop).ok_or_else(|| damaged("frt_space"))?),
            _ => return Err(damaged("frt_space")),
        },
        lost: match lost {
            Null => None,
            VarBytes(lost) => Some(decode_lost(lost).ok_or_else(|| damaged("frt_space"))?),
            _ => return Err(damaged("frt_space")),
        },
        arrived: *arrived,
    })
}

pub(crate) fn decode_outbox_row(schema: &Schema, row: &[fdb::Value]) -> Result<OutboxEntry> {
    use fdb::Value::{Int32, Null, UInt64, VarBytes};

    let [_, UInt64(number), VarBytes(payload), effect, Int32(state)] = row else {
        return Err(damaged("frt_outbox"));
    };
    Ok(OutboxEntry {
        number: *number,
        payload: LogPayload::decode(schema, payload).map_err(|_| damaged("frt_outbox"))?,
        state: match (effect, *state) {
            (VarBytes(effect), STATE_APPLIED) => OutboxState::Applied(
                decode_effect(schema, effect).map_err(|_| damaged("frt_outbox"))?,
            ),
            (Null, STATE_BLOCKED) => OutboxState::Blocked,
            _ => return Err(damaged("frt_outbox")),
        },
    })
}

pub(crate) fn decode_seen_row(row: &[fdb::Value]) -> Result<(DeviceKey, u64)> {
    match row {
        [_, fdb::Value::VarBytes(device), fdb::Value::UInt64(number)] => {
            let device = DeviceKey(bytes32(device).ok_or_else(|| damaged("frt_seen"))?);
            Ok((device, *number))
        }
        _ => Err(damaged("frt_seen")),
    }
}

pub(crate) fn decode_member_row(row: &[fdb::Value]) -> Result<(PersonKey, Role)> {
    match row {
        [_, fdb::Value::VarBytes(person), fdb::Value::Int32(role)] => {
            let person = PersonKey(bytes32(person).ok_or_else(|| damaged("frt_members"))?);
            let role = Role::from_i32(*role).ok_or_else(|| damaged("frt_members"))?;
            Ok((person, role))
        }
        _ => Err(damaged("frt_members")),
    }
}

pub(crate) fn decode_device_row(row: &[fdb::Value]) -> Result<(DeviceKey, DeviceRecord)> {
    use fdb::Value::{Bool, VarBytes};

    let [
        _,
        VarBytes(device),
        VarBytes(person),
        VarBytes(x25519),
        VarBytes(cert),
        Bool(active),
    ] = row
    else {
        return Err(damaged("frt_devices"));
    };
    let device = DeviceKey(bytes32(device).ok_or_else(|| damaged("frt_devices"))?);
    let person = PersonKey(bytes32(person).ok_or_else(|| damaged("frt_devices"))?);
    let x25519 = X25519Public(bytes32(x25519).ok_or_else(|| damaged("frt_devices"))?);
    let cert = DeviceCert::decode(cert).map_err(|_| damaged("frt_devices"))?;
    Ok((
        device,
        DeviceRecord {
            device,
            person,
            x25519,
            cert,
            active: *active,
        },
    ))
}

/// Never leaves the device: `since (8) || (device (32) || said (8) || end (8)) for each claim`.
fn encode_lost(lost: &LostEntries) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + lost.claims.len() * CLAIM_LEN);
    out.extend_from_slice(&lost.since_ms.to_le_bytes());
    for (device, claim) in &lost.claims {
        out.extend_from_slice(&device.0);
        out.extend_from_slice(&claim.said_ms.to_le_bytes());
        out.extend_from_slice(&claim.end.to_le_bytes());
    }
    out
}

const CLAIM_LEN: usize = 48;

fn decode_lost(bytes: &[u8]) -> Option<LostEntries> {
    let (since, claims) = bytes.split_first_chunk()?;
    let (claims, []) = claims.as_chunks::<CLAIM_LEN>() else {
        return None;
    };
    let claims = claims.iter().map(|claim| {
        let long = |at: usize| Some(u64::from_le_bytes(claim[at..at + 8].try_into().ok()?));
        let (said_ms, end) = (long(32)?, long(40)?);
        Some((DeviceKey(bytes32(&claim[..32])?), Claim { said_ms, end }))
    });
    Some(LostEntries {
        since_ms: u64::from_le_bytes(*since),
        claims: claims.collect::<Option<_>>()?,
    })
}

/// Never leaves the device. Fixed 48-byte encoding: `case (8) || device (32) || number (8)`.
fn encode_stop(stop: Stop) -> Vec<u8> {
    let (case, device, number) = match stop {
        Stop::NumberUsedTwice { device, number } => (0u64, device.0, number),
        Stop::NumberMissing { device, number } => (1u64, device.0, number),
        Stop::HistoriesDiffer { number } => (2u64, [0u8; 32], number),
        Stop::RowsDiffer { number } => (3u64, [0u8; 32], number),
    };
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(&case.to_le_bytes());
    out.extend_from_slice(&device);
    out.extend_from_slice(&number.to_le_bytes());
    out
}

fn decode_stop(bytes: &[u8]) -> Option<Stop> {
    if bytes.len() != 48 {
        return None;
    }
    let case = u64::from_le_bytes(bytes[0..8].try_into().ok()?);
    let device = DeviceKey(bytes[8..40].try_into().ok()?);
    let number = u64::from_le_bytes(bytes[40..48].try_into().ok()?);
    Some(match case {
        0 => Stop::NumberUsedTwice { device, number },
        1 => Stop::NumberMissing { device, number },
        2 => Stop::HistoriesDiffer { number },
        3 => Stop::RowsDiffer { number },
        _ => return None,
    })
}
