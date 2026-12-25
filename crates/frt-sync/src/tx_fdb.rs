//! A database of fdb.
//!
//! fdb only stores what the rules have decided. Everything is checked before, so a refusal is never
//! a result of a change, see [`Error`].

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use fdb::exec::batch::rows_to_record_batch;
use fdb::index::key::encode_scan_bounds;
use fdb::{
    CancelToken, ColumnDef, DataType, Database, ExecBatch, IndexId, IngestDelta, OrdValue,
    OwnedTransaction, RowId, TableId,
};

use crate::change::{Change, decode_effect, encode_effect};
use crate::errors::{Error, Result, Stop, committed};
use crate::schema::{ColumnNo, ColumnType, IndexNo, Schema, Table, TableNo};
use crate::tx::{
    DeviceId, Hash, Limit, LogEntry, Meta, OutboxEntry, OutboxState, OutboxWrite, Records,
    RowChange, Tx,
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

/// A table together with the index of its key.
#[derive(Debug, Clone, Copy)]
struct Ids {
    table: TableId,
    key: IndexId,
}

/// The tables of the store itself. Their names begin with `frt_`, and apps cannot see them.
struct OwnTables {
    /// `(space, home, next_number, log_number, log_hash, row_hash, stopped)`
    space: Ids,
    /// `(space, number, change, effect, state)`
    outbox: Ids,
    /// `(space, number, device, device_number, change, applied, hash)`
    log: Ids,
    /// `(space, device, number)`
    seen: Ids,
}

const LOG_CHANGE: usize = 4;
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
                    ("home", DataType::UInt64),
                    ("next_number", DataType::UInt64),
                    ("log_number", DataType::UInt64),
                    ("log_hash", DataType::VarBytes),
                    ("row_hash", DataType::VarBytes),
                    ("stopped", DataType::VarBytes),
                ],
                1,
            )?,
            outbox: open_own(
                &db,
                "frt_outbox",
                &[
                    ("space", DataType::UInt64),
                    ("number", DataType::UInt64),
                    ("change", DataType::VarBytes),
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
                    ("device", DataType::UInt64),
                    ("device_number", DataType::UInt64),
                    ("change", DataType::VarBytes),
                    ("applied", DataType::Bool),
                    ("hash", DataType::VarBytes),
                ],
                2,
            )?,
            seen: open_own(
                &db,
                "frt_seen",
                &[
                    ("space", DataType::UInt64),
                    ("device", DataType::UInt64),
                    ("number", DataType::UInt64),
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
        .map(|&(column, ty)| ColumnDef::new(column, ty, matches!(column, "effect" | "stopped")))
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
type Weighted = BTreeMap<TableNo, (Vec<Vec<fdb::Value>>, Vec<i64>)>;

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

    /// For tests, which can let any call of fdb fail or copy the files as they are at that moment.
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

    /// The row of an own table that has these numbers in its first columns.
    fn find_own(&self, ids: Ids, key: &[u64]) -> Result<Option<(RowId, Vec<fdb::Value>)>> {
        let values: Vec<_> = key.iter().copied().map(fdb::Value::UInt64).collect();
        self.find(ids.table, ids.key, &values, |row| row.starts_with(&values))
    }

    /// The row of a local table with this key, in the same version as everything else here.
    pub fn local_row(&self, table: LocalTable, key: &[u64]) -> Result<Option<Vec<fdb::Value>>> {
        Ok(self.find_own(table.0, key)?.map(|(_, row)| row))
    }

    /// All rows of a local table that have this number in the first column of their key.
    pub fn local_rows(&self, table: LocalTable, first: u64) -> Result<Vec<Vec<fdb::Value>>> {
        self.rows_of(table.0, first, 0, |_| true)
    }

    /// Visible rows of this space in an own table, by the second column of its key.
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
            let (rows, weights) = tables.entry(change.table).or_default();
            for (row, weight) in [(&change.old, -1), (&change.new, 1)] {
                if let Some(row) = row {
                    rows.push(row.iter().map(to_fdb).collect());
                    weights.push(weight);
                }
            }
        }
        let mut attempt = 1;
        loop {
            let delta = self.delta(&tables)?;
            if delta.is_empty() {
                return Ok(());
            }
            self.at(Point::Write)?;
            match self.txn_mut().apply_zset(&delta) {
                // An index was finished or dropped just now. fdb notices that before it writes
                // anything.
                Err(fdb::Error::IngestTargetInvalid(_)) if attempt < ATTEMPTS => attempt += 1,
                result => return Ok(result.map(|_| ())?),
            }
        }
    }

    /// Rows with their weights, in the form that fdb needs.
    fn delta(&self, tables: &Weighted) -> Result<Vec<IngestDelta>> {
        let mut delta = Vec::new();
        for (&no, (rows, weights)) in tables {
            let table = (self.store.schema.table(no))
                .ok_or_else(|| Error::Bug(format!("unknown table {no:?}")))?;
            // Another index makes a target invalid, so it is not kept.
            self.at(Point::Read)?;
            let target = self.store.db.ingest_target(&table.name)?;
            self.check_unique(no, table)?;
            let batch = rows_to_record_batch(target.schema(), rows)?;
            let rows = ExecBatch::with_weights(batch, weights.clone().into())?;
            delta.push(IngestDelta { target, rows });
        }
        Ok(delta)
    }

    /// Insert a row into an own table, or replace all of it.
    fn put(&mut self, ids: Ids, key: &[u64], others: Vec<fdb::Value>) -> Result<()> {
        let old = self.find_own(ids, key)?;
        self.at(Point::Write)?;
        if let Some((id, _)) = old {
            let others: Vec<_> = (key.len()..).zip(others).collect();
            self.txn_mut().update(ids.table, id, &others)?;
        } else {
            let key = key.iter().copied().map(fdb::Value::UInt64);
            let row = key.chain(others).collect();
            self.txn_mut().insert(ids.table, row)?;
        }
        Ok(())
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
        self.txn();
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
        use fdb::Value::{Bool, Int32, UInt64, VarBytes};

        let store: &'a FdbStore = self.store;
        let own = &store.own;
        if let Some(meta) = &records.meta {
            let others = vec![
                UInt64(meta.home.0),
                UInt64(meta.next_number),
                UInt64(meta.log_number),
                VarBytes(meta.log_hash.0.into()),
                VarBytes(meta.row_hash.0.into()),
                (meta.stopped).map_or(fdb::Value::Null, |stop| VarBytes(encode_stop(stop))),
            ];
            self.put(own.space, &[self.space], others)?;
        }
        for (&number, write) in &records.outbox {
            let state = |state: &OutboxState| match state {
                OutboxState::Applied(effect) => {
                    (VarBytes(encode_effect(effect)), Int32(STATE_APPLIED))
                }
                OutboxState::Blocked => (fdb::Value::Null, Int32(STATE_BLOCKED)),
            };
            if let OutboxWrite::Add(change, new) = write {
                let (effect, state) = state(new);
                let change = VarBytes(change.encode());
                let row = vec![UInt64(self.space), UInt64(number), change, effect, state];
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
                UInt64(entry.device.0),
                UInt64(entry.device_number),
                VarBytes(entry.change.encode()),
                Bool(entry.applied),
                VarBytes(entry.hash.0.into()),
            ];
            self.at(Point::Write)?;
            self.txn_mut().insert(own.log.table, row)?;
        }
        for (device, &number) in &records.seen {
            let key = [self.space, device.0];
            self.put(own.seen, &key, vec![UInt64(number)])?;
        }
        Ok(())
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
        use fdb::Value::{Null, UInt64, VarBytes};

        let Some((_, row)) = self.find_own(self.store.own.space, &[self.space])? else {
            return Ok(None);
        };
        let [
            _,
            UInt64(home),
            UInt64(next_number),
            UInt64(log_number),
            VarBytes(log),
            VarBytes(rows),
            stopped,
        ] = &row[..]
        else {
            return Err(damaged("frt_space"));
        };
        Ok(Some(Meta {
            home: DeviceId(*home),
            next_number: *next_number,
            log_number: *log_number,
            log_hash: hash(log).ok_or_else(|| damaged("frt_space"))?,
            row_hash: hash(rows).ok_or_else(|| damaged("frt_space"))?,
            stopped: match stopped {
                Null => None,
                VarBytes(stop) => Some(decode_stop(stop).ok_or_else(|| damaged("frt_space"))?),
                _ => return Err(damaged("frt_space")),
            },
        }))
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        use fdb::Value::{Int32, Null, UInt64, VarBytes};

        let schema = &self.store.schema;
        let rows = self.own_rows(self.store.own.outbox, 0, |_| true)?;
        let entry = |row: Vec<fdb::Value>| {
            let [_, UInt64(number), VarBytes(change), effect, Int32(state)] = &row[..] else {
                return None;
            };
            Some(OutboxEntry {
                number: *number,
                change: Change::decode(schema, change).ok()?,
                state: match (effect, *state) {
                    (VarBytes(effect), STATE_APPLIED) => {
                        OutboxState::Applied(decode_effect(schema, effect).ok()?)
                    }
                    (Null, STATE_BLOCKED) => OutboxState::Blocked,
                    _ => return None,
                },
            })
        };
        (rows.into_iter())
            .map(|row| entry(row).ok_or_else(|| damaged("frt_outbox")))
            .collect()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        use fdb::Value::{Bool, UInt64, VarBytes};

        let (mut count, mut bytes) = (0, 0);
        let rows = self.own_rows(self.store.own.log, from, |row| {
            let len = match &row[LOG_CHANGE] {
                VarBytes(change) => change.len(),
                _ => 0,
            };
            let fits = limit.fits(count, bytes, len);
            count += 1;
            bytes = bytes.saturating_add(len);
            fits
        })?;
        let entry = |row: Vec<fdb::Value>| {
            let [
                _,
                UInt64(number),
                UInt64(device),
                UInt64(device_number),
                VarBytes(change),
                Bool(applied),
                VarBytes(entry_hash),
            ] = &row[..]
            else {
                return None;
            };
            Some(LogEntry {
                number: *number,
                device: DeviceId(*device),
                device_number: *device_number,
                change: Change::decode(&self.store.schema, change).ok()?,
                applied: *applied,
                hash: hash(entry_hash)?,
            })
        };
        (rows.into_iter())
            .map(|row| entry(row).ok_or_else(|| damaged("frt_log")))
            .collect()
    }

    fn seen(&self) -> Result<BTreeMap<DeviceId, u64>> {
        let rows = self.own_rows(self.store.own.seen, 0, |_| true)?;
        (rows.into_iter())
            .map(|row| match row[..] {
                [_, fdb::Value::UInt64(device), fdb::Value::UInt64(number)] => {
                    Ok((DeviceId(device), number))
                }
                _ => Err(damaged("frt_seen")),
            })
            .collect()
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

fn hash(bytes: &[u8]) -> Option<Hash> {
    bytes.try_into().ok().map(Hash)
}

/// Never leaves the device.
fn encode_stop(stop: Stop) -> Vec<u8> {
    let (case, device, number) = match stop {
        Stop::NumberUsedTwice { device, number } => (0, device.0, number),
        Stop::NumberMissing { device, number } => (1, device.0, number),
        Stop::HistoriesDiffer { number } => (2, 0, number),
        Stop::RowsDiffer { number } => (3, 0, number),
    };
    [case, device, number].map(u64::to_le_bytes).concat()
}

fn decode_stop(bytes: &[u8]) -> Option<Stop> {
    let (numbers, []) = bytes.as_chunks::<8>() else {
        return None;
    };
    let [case, device, number] = <[_; 3]>::try_from(numbers).ok()?.map(u64::from_le_bytes);
    let device = DeviceId(device);
    Some(match case {
        0 => Stop::NumberUsedTwice { device, number },
        1 => Stop::NumberMissing { device, number },
        2 => Stop::HistoriesDiffer { number },
        3 => Stop::RowsDiffer { number },
        _ => return None,
    })
}
