//! Durable mailbox persistence backed by four tables in `fdb`.
//!
//! Tables stored inside `<data_dir>/mailbox/`:
//! 1. `box_accounts` — registered accounts and their limits.
//! 2. `box_spaces` — active, superseded, and retired space tags and their connection-key lists.
//! 3. `box_pieces` — opaque encrypted pieces, timestamps, insert sequence, and position. Their
//!    contents are only here, and are read when a device fetches them.
//! 4. `box_done` — one number per tag and device: up to which position it has confirmed.
//!
//! No IP addresses, no connection metadata, and no plaintext user names or keys are ever written
//! into this database (D9). `sync_on_commit = true` is always enforced so anything acknowledged
//! with `Ok` survives arbitrary crashes or `SIGKILL`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use fdb::index::key::encode_scan_bounds;
use fdb::{
    ColumnDef, DEFAULT_PAGE_SIZE, DataType, Database, DbConfig, ExecBatch, IndexId, RowId, TableId,
    Value,
};
use frt_box::{
    AccountKey, AccountLimits, AccountOrigin, AccountRecord, ConnectionKey, CurrentSigner, DiskOp,
    DoneRecord, MAX_GET_BYTES, MAX_GET_PIECES, MAX_RETENTION_MS, Piece, PieceRecord,
    RegistrationPolicy, Shelf, ShelfLoadError, SpaceRecord, SpaceTag, StreamId, StreamKind,
    StreamRef,
};

const TABLE_ACCOUNTS: &str = "box_accounts";
const TABLE_SPACES: &str = "box_spaces";
const SIGNER_BYTES: usize = 32 + 4 + 32;
const TABLE_PIECES: &str = "box_pieces";
const TABLE_DONE: &str = "box_done";
/// The columns of a piece that a [`PieceRecord`] has. Only these are read to load the shelf.
const PIECE_RECORD: [usize; 9] = [0, 1, 2, 3, 4, 5, 6, 7, 8];
const PIECE_CONTENTS: usize = 9;
const PIECE_SIZE: usize = 4;

/// How many pages are cleaned at once. Takes about 1 ms, and then the next calls come first.
const STEP_PAGES: usize = 16;
/// Deleted contents that are worth a cleaning in any case.
const MANY_BYTES: u64 = 64 << 20;
/// How long deleted contents can stay on disk if nothing else makes a cleaning worth it.
const LONGEST_WAIT: Duration = Duration::from_hours(24);
/// The log begins again after so many bytes of contents, even if there were only a few commits.
const MAX_LOG_BYTES: u64 = 64 << 20;

#[derive(Debug, Clone, Copy)]
struct TableIds {
    table: TableId,
    key: IndexId,
}

/// Errors from opening, reading, or committing the `fdb` mailbox database.
#[derive(Debug)]
pub enum DiskError {
    Fdb(fdb::Error),
    Schema(String),
    CorruptRow { table: &'static str, detail: String },
    Load(ShelfLoadError),
}

impl fmt::Display for DiskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiskError::Fdb(e) => write!(f, "mailbox fdb error: {e}"),
            DiskError::Schema(msg) => write!(f, "mailbox schema mismatch: {msg}"),
            DiskError::CorruptRow { table, detail } => {
                write!(f, "corrupt row in `{table}`: {detail}")
            }
            DiskError::Load(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for DiskError {}

impl From<fdb::Error> for DiskError {
    fn from(err: fdb::Error) -> Self {
        DiskError::Fdb(err)
    }
}

/// Concurrent lock-free MVCC reader handle into `fdb`'s `box_pieces` table.
///
/// Serves committed `Get` reads directly from `fdb`'s Arrow CoW buffer pool without blocking on
/// the single writer thread's `fdatasync` commits.
#[derive(Clone)]
pub struct MailboxReader {
    db: Arc<Database>,
    pieces: TableIds,
}

impl MailboxReader {
    /// Fetch committed pieces in `(tag, stream)` starting at `from` up to `max_bytes`.
    ///
    /// Returns `Ok(None)` if any encountered piece has expired at `now_ms`, signaling the caller
    /// to fall back to the mutable writer path so expiry can be committed.
    pub fn get_pieces_mvcc(
        &self,
        tag: SpaceTag,
        stream: StreamRef,
        from: u64,
        max_bytes: u32,
        now_ms: u64,
    ) -> Result<Option<Vec<Piece>>, DiskError> {
        if from == 0 || from == u64::MAX || max_bytes == 0 {
            return Ok(Some(Vec::new()));
        }
        let budget = u64::from(max_bytes).min(MAX_GET_BYTES as u64);
        let prefix = [
            Value::VarBytes(tag.0.to_vec()),
            Value::VarBytes(encode_stream_ref(stream)),
        ];
        let from_val = Value::UInt64(from);
        let (lower, upper) = encode_scan_bounds(&prefix, Some((&from_val, true)), None)
            .expect("piece prefix and from are non-null");

        let txn = self.db.begin_owned_txn();
        // Which pieces fit is known before the contents of any are read.
        let mut by_number: BTreeMap<u64, Vec<(PieceRecord, RowId)>> = BTreeMap::new();
        let (mut count, mut bytes) = (0, 0);
        let mut saw_expired = false;
        let mut damaged = None;

        txn.index_scan_range(self.pieces.key, &lower, upper.as_deref(), |row_id| {
            let row = txn.get_projected(self.pieces.table, row_id, Some(&PIECE_RECORD))?;
            let Some(row) = row else {
                return Ok(true);
            };
            let piece = match decode_piece_row(&row.values) {
                Ok(piece) => piece,
                Err(err) => {
                    damaged = Some(err);
                    return Ok(false);
                }
            };
            if piece.tag != tag || piece.stream != stream || piece.number < from {
                return Ok(true);
            }
            if now_ms >= piece.stored_at_ms.saturating_add(MAX_RETENTION_MS) {
                saw_expired = true;
                return Ok(false);
            }
            count += 1;
            bytes += u64::from(piece.size);
            let variants = by_number.entry(piece.number).or_default();
            variants.push((piece, row_id));
            // The number that no longer fits is left out as a whole below.
            Ok(bytes <= budget && count <= MAX_GET_PIECES)
        })?;
        if let Some(err) = damaged {
            return Err(err);
        }
        if saw_expired {
            return Ok(None);
        }

        let mut pieces = Vec::new();
        let mut used = 0;
        for (number, mut variants) in by_number {
            variants.sort_by_key(|(piece, _)| piece.sender);
            let size: u64 = variants.iter().map(|(p, _)| u64::from(p.size)).sum();
            if used + size > budget || pieces.len() + variants.len() > MAX_GET_PIECES {
                break;
            }
            for (_, row_id) in variants {
                let bytes = self.contents(&txn, row_id)?;
                pieces.extend(bytes.map(|bytes| Piece { number, bytes }));
            }
            used += size;
        }
        let _ = txn.finish_readonly();
        Ok(Some(pieces))
    }

    /// The contents of a committed piece, or `None` if it was deleted meanwhile.
    pub fn read_piece(&self, piece: &PieceRecord) -> Result<Option<Vec<u8>>, DiskError> {
        let key = piece_key_values(piece.tag, piece.stream, piece.number, piece.sender);
        let txn = self.db.begin_owned_txn();
        let mut found = None;
        for row_id in txn.index_get(self.pieces.key, &key)? {
            let row = txn.get_projected(self.pieces.table, row_id, Some(&PIECE_RECORD))?;
            // Another one may have come under the same key.
            if let Some(row) = row
                && decode_piece_row(&row.values)? == *piece
            {
                found = self.contents(&txn, row_id)?;
                break;
            }
        }
        let _ = txn.finish_readonly();
        Ok(found)
    }

    fn contents(
        &self,
        txn: &fdb::OwnedTransaction,
        row_id: RowId,
    ) -> Result<Option<Vec<u8>>, DiskError> {
        let row = txn.get_projected(self.pieces.table, row_id, Some(&[PIECE_CONTENTS]))?;
        match row.map(|row| row.values).as_deref_mut() {
            None => Ok(None),
            Some([Value::VarBytes(bytes)]) => Ok(Some(std::mem::take(bytes))),
            Some(_) => Err(DiskError::CorruptRow {
                table: TABLE_PIECES,
                detail: "unexpected type of the contents".into(),
            }),
        }
    }
}

/// All persisted records loaded from the mailbox tables in one snapshot.
pub type LoadedMailboxRecords = (
    Vec<AccountRecord>,
    Vec<SpaceRecord>,
    Vec<PieceRecord>,
    Vec<DoneRecord>,
);

/// What was deleted or replaced in a table. fdb gives the room back only if somebody asks.
struct Garbage {
    rows: u64,
    bytes: u64,
    /// How many pages the last cleaning has left. The next one goes through all of them.
    pages: u64,
    /// The same for the cleaning that goes on, as far as it has come.
    cleaned: Option<u64>,
    last: Instant,
}

impl Garbage {
    /// Nobody knows what was left when the database was closed.
    fn unknown() -> Self {
        Self {
            rows: 1,
            bytes: 0,
            pages: 0,
            cleaned: None,
            last: Instant::now(),
        }
    }

    fn add(&mut self, bytes: Option<u64>) {
        self.rows += u64::from(bytes.is_some());
        self.bytes += bytes.unwrap_or(0);
    }

    /// Whether there is enough for a cleaning, compared to what it costs.
    fn is_due(&self) -> bool {
        let many = MANY_BYTES.max(self.pages * DEFAULT_PAGE_SIZE as u64 / 4);
        self.rows > 0
            && (self.rows >= self.pages
                || self.bytes >= many
                || self.last.elapsed() >= LONGEST_WAIT)
    }
}

/// Persistent four-table `fdb` storage for [`Shelf`].
pub struct MailboxDisk {
    db: Arc<Database>,
    accounts: TableIds,
    spaces: TableIds,
    pieces: TableIds,
    done: TableIds,
    /// Of `accounts`, `spaces`, `pieces` and `done`.
    garbage: [Garbage; 4],
    commits_since_checkpoint: u64,
    bytes_since_checkpoint: u64,
    total_commits: u64,
    total_ops_committed: u64,
    /// Nobody knows whether the last commit is on disk.
    in_doubt: bool,
    #[cfg(test)]
    pub(crate) faults: Arc<Faults>,
}

/// So many of the next calls fail.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Faults {
    pub commits: AtomicU32,
    pub loads: AtomicU32,
    pub must_reopen: AtomicU32,
}

#[cfg(test)]
impl Faults {
    fn take(fault: &AtomicU32) -> bool {
        let less = |left: u32| left.checked_sub(1);
        fault.try_update(Relaxed, Relaxed, less).is_ok()
    }

    fn check(fault: &AtomicU32) -> Result<(), DiskError> {
        match Self::take(fault) {
            true => Err(DiskError::Schema("made by a test".into())),
            false => Ok(()),
        }
    }
}

impl MailboxDisk {
    /// Open or create the four-table mailbox database at `dir` with durable `sync_on_commit`.
    pub fn open(dir: &Path) -> Result<Self, DiskError> {
        let mut config = DbConfig {
            sync_on_commit: true,
            ..DbConfig::default()
        };
        // UDF worker child processes are forbidden inside `Profile::Server`.
        config.udf.enabled = false;
        let db = Arc::new(Database::open(dir, config)?);

        let accounts = open_table(
            &db,
            TABLE_ACCOUNTS,
            vec![
                ColumnDef::new("account_key", DataType::VarBytes, false),
                ColumnDef::new("contact", DataType::VarChar, true),
                ColumnDef::new("max_bytes", DataType::UInt64, false),
                ColumnDef::new("max_space_bytes", DataType::UInt64, false),
                ColumnDef::new("max_spaces", DataType::UInt64, false),
                ColumnDef::new("max_keys_per_space", DataType::UInt64, false),
                ColumnDef::new("max_streams_per_space", DataType::UInt64, false),
                ColumnDef::new("max_pieces_per_device_hour", DataType::UInt64, false),
                ColumnDef::new("max_bytes_per_device_hour", DataType::UInt64, false),
                ColumnDef::new("created_at_ms", DataType::UInt64, false),
                ColumnDef::new("origin", DataType::Int32, false),
                ColumnDef::new("signers", DataType::VarBytes, false),
            ],
            vec![0],
        )?;

        let spaces = open_table(
            &db,
            TABLE_SPACES,
            vec![
                ColumnDef::new("tag", DataType::VarBytes, false),
                ColumnDef::new("space_id", DataType::UInt64, false),
                ColumnDef::new("account_key", DataType::VarBytes, false),
                ColumnDef::new("list_number", DataType::UInt64, false),
                ColumnDef::new("keys", DataType::VarBytes, false),
                ColumnDef::new("replaced_by", DataType::VarBytes, true),
                ColumnDef::new("expires_at_ms", DataType::UInt64, true),
                ColumnDef::new("retired", DataType::Bool, false),
                ColumnDef::new("began_ms", DataType::UInt64, false),
                ColumnDef::new("chain", DataType::VarBytes, true),
                ColumnDef::new("signer_place", DataType::UInt64, false),
            ],
            vec![0],
        )?;

        let pieces = open_table(
            &db,
            TABLE_PIECES,
            vec![
                ColumnDef::new("tag", DataType::VarBytes, false),
                ColumnDef::new("stream", DataType::VarBytes, false),
                ColumnDef::new("number", DataType::UInt64, false),
                ColumnDef::new("sender", DataType::VarBytes, false),
                ColumnDef::new("size", DataType::UInt64, false),
                ColumnDef::new("hash", DataType::VarBytes, false),
                ColumnDef::new("stored_at_ms", DataType::UInt64, false),
                ColumnDef::new("insert_seq", DataType::UInt64, false),
                ColumnDef::new("position", DataType::UInt64, false),
                ColumnDef::new("payload", DataType::VarBytes, false),
            ],
            vec![0, 1, 2, 3],
        )?;

        let done = open_table(
            &db,
            TABLE_DONE,
            vec![
                ColumnDef::new("tag", DataType::VarBytes, false),
                ColumnDef::new("device", DataType::VarBytes, false),
                ColumnDef::new("position", DataType::UInt64, false),
            ],
            vec![0, 1],
        )?;

        Ok(Self {
            db,
            accounts,
            spaces,
            pieces,
            done,
            garbage: [(); 4].map(|()| Garbage::unknown()),
            commits_since_checkpoint: 0,
            bytes_since_checkpoint: 0,
            total_commits: 0,
            total_ops_committed: 0,
            in_doubt: false,
            #[cfg(test)]
            faults: Arc::default(),
        })
    }

    /// Create a cloneable MVCC read-only handle for concurrent `Get` queries.
    pub fn reader(&self) -> MailboxReader {
        MailboxReader {
            db: Arc::clone(&self.db),
            pieces: self.pieces,
        }
    }

    /// Read all persisted accounts, spaces, pieces, and confirmations in one consistent MVCC snapshot.
    /// The contents of the pieces stay on disk.
    pub fn load_records(&self) -> Result<LoadedMailboxRecords, DiskError> {
        #[cfg(test)]
        Faults::check(&self.faults.loads)?;
        let txn = self.db.begin_owned_txn();
        let acct_rows = scan_all_rows(&txn, self.accounts.table, None)?;
        let space_rows = scan_all_rows(&txn, self.spaces.table, None)?;
        let piece_rows = scan_all_rows(&txn, self.pieces.table, Some(&PIECE_RECORD))?;
        let done_rows = scan_all_rows(&txn, self.done.table, None)?;
        let _ = txn.finish_readonly();

        let mut accounts = Vec::with_capacity(acct_rows.len());
        for row in acct_rows {
            accounts.push(decode_account_row(&row)?);
        }
        let mut spaces = Vec::with_capacity(space_rows.len());
        for row in space_rows {
            spaces.push(decode_space_row(&row)?);
        }
        let mut pieces = Vec::with_capacity(piece_rows.len());
        for row in piece_rows {
            pieces.push(decode_piece_row(&row)?);
        }
        let mut done = Vec::with_capacity(done_rows.len());
        for row in done_rows {
            done.push(decode_done_row(&row)?);
        }
        Ok((accounts, spaces, pieces, done))
    }

    /// Read all persisted space records in one read-only snapshot (used at startup to populate
    /// transport fair-use bindings).
    pub fn read_space_records(&self) -> Result<Vec<SpaceRecord>, DiskError> {
        let txn = self.db.begin_owned_txn();
        let space_rows = scan_all_rows(&txn, self.spaces.table, None)?;
        let _ = txn.finish_readonly();
        let mut spaces = Vec::with_capacity(space_rows.len());
        for row in space_rows {
            spaces.push(decode_space_row(&row)?);
        }
        Ok(spaces)
    }

    /// Read all four tables in one consistent MVCC snapshot and reconstruct [`Shelf`].
    pub fn load_shelf(&self, policy: RegistrationPolicy) -> Result<Shelf, DiskError> {
        let (accounts, spaces, pieces, done) = self.load_records()?;
        Shelf::from_records(policy, accounts, spaces, pieces, done).map_err(DiskError::Load)
    }

    /// Atomically persist every [`DiskOp`] in `ops` within a single durable `fdb` transaction.
    ///
    /// Returns `Ok(true)` if a transaction was committed, or `Ok(false)` if `ops` was empty.
    pub fn commit_ops(&mut self, ops: &[DiskOp]) -> Result<bool, DiskError> {
        if ops.is_empty() {
            return Ok(false);
        }
        #[cfg(test)]
        Faults::check(&self.faults.commits)?;
        let mut txn = self.db.begin_owned_txn();
        // Of a row that was replaced or deleted, so many bytes are garbage.
        let mut garbage = [const { Vec::new() }; 4];
        let [of_accounts, of_spaces, of_pieces, of_done] = &mut garbage;
        let mut put_bytes = 0;
        for op in ops {
            match op {
                DiskOp::PutAccount(rec) => {
                    let key = [Value::VarBytes(rec.key.0.to_vec())];
                    let row = encode_account_row(rec);
                    of_accounts.push(upsert_row(&mut txn, self.accounts, &key, row)?);
                }
                DiskOp::DeleteAccount(acct_key) => {
                    let key = [Value::VarBytes(acct_key.0.to_vec())];
                    of_accounts.push(delete_row(&mut txn, self.accounts, &key, None)?);
                }
                DiskOp::PutSpace(rec) => {
                    let key = [Value::VarBytes(rec.tag.0.to_vec())];
                    let row = encode_space_row(rec);
                    of_spaces.push(upsert_row(&mut txn, self.spaces, &key, row)?);
                }
                DiskOp::DeleteSpace(tag) => {
                    let key = [Value::VarBytes(tag.0.to_vec())];
                    of_spaces.push(delete_row(&mut txn, self.spaces, &key, None)?);
                }
                DiskOp::PutPiece(rec, bytes) => {
                    let key = piece_key_values(rec.tag, rec.stream, rec.number, rec.sender);
                    let row = encode_piece_row(rec, bytes);
                    of_pieces.push(upsert_row(&mut txn, self.pieces, &key, row)?);
                    put_bytes += bytes.len() as u64;
                }
                DiskOp::PutDone(rec) => {
                    let key = done_key_values(rec.tag, rec.device);
                    let mut row = key.to_vec();
                    row.push(Value::UInt64(rec.position));
                    of_done.push(upsert_row(&mut txn, self.done, &key, row)?);
                }
                DiskOp::DeleteDone { tag, device } => {
                    let key = done_key_values(*tag, *device);
                    of_done.push(delete_row(&mut txn, self.done, &key, None)?);
                }
                DiskOp::DeletePiece {
                    tag,
                    stream,
                    number,
                    sender,
                } => {
                    let key = piece_key_values(*tag, *stream, *number, *sender);
                    let size = Some(PIECE_SIZE);
                    of_pieces.push(delete_row(&mut txn, self.pieces, &key, size)?);
                }
            }
        }
        if let Err(err) = txn.commit() {
            self.in_doubt = matches!(err, fdb::Error::CommitOutcomeUnknown { .. });
            return Err(err.into());
        }
        for (table, rows) in self.garbage.iter_mut().zip(garbage) {
            rows.into_iter().for_each(|bytes| table.add(bytes));
        }
        self.commits_since_checkpoint += 1;
        self.bytes_since_checkpoint += put_bytes;
        self.total_commits += 1;
        self.total_ops_committed += ops.len() as u64;
        Ok(true)
    }

    /// Whether only opening the database again tells what is on disk, as after a failed sync. If the
    /// disk was only full, fdb has undone everything and goes on.
    pub fn must_reopen(&self) -> bool {
        #[cfg(test)]
        if Faults::take(&self.faults.must_reopen) {
            return true;
        }
        self.in_doubt || self.db.needs_recovery()
    }

    /// Whether [`MailboxDisk::clean_step`] has something to do.
    pub fn wants_cleaning(&self) -> bool {
        let mut tables = self.garbage.iter();
        tables.any(|table| table.cleaned.is_some() || table.is_due())
    }

    /// Clean a few pages of a table where enough was deleted, so that fdb can use the room again.
    pub fn clean_step(&mut self) -> Result<(), DiskError> {
        let tables = [self.accounts, self.spaces, self.pieces, self.done];
        for (ids, garbage) in tables.into_iter().zip(&mut self.garbage) {
            if garbage.cleaned.is_none() {
                if !garbage.is_due() {
                    continue;
                }
                garbage.cleaned = Some(0);
                // What comes from here on counts for the next one.
                (garbage.rows, garbage.bytes) = (0, 0);
                garbage.last = Instant::now();
            }
            let step = match self.db.vacuum_step(ids.table, STEP_PAGES) {
                Ok(step) => step,
                Err(err) => {
                    // Not again at once, but with the next row that is deleted.
                    garbage.cleaned = None;
                    return Err(err.into());
                }
            };
            let left = (step.stats.pages_scanned).saturating_sub(step.stats.pages_freed);
            let cleaned = garbage.cleaned.unwrap_or(0) + left as u64;
            garbage.cleaned = (!step.done).then_some(cleaned);
            if step.done {
                garbage.pages = cleaned;
            }
            return Ok(());
        }
        Ok(())
    }

    /// Run an `fdb` checkpoint when `threshold > 0` and enough commits or bytes have accumulated.
    pub fn maybe_checkpoint(&mut self, threshold: u64) -> Result<bool, DiskError> {
        let is_enough = self.commits_since_checkpoint >= threshold
            || self.bytes_since_checkpoint >= MAX_LOG_BYTES;
        if threshold == 0 || !is_enough {
            return Ok(false);
        }
        self.checkpoint()?;
        Ok(true)
    }

    /// Force an `fdb` checkpoint to keep WAL recovery fast and disk usage bounded.
    pub fn checkpoint(&mut self) -> Result<(), DiskError> {
        let _ = self.db.checkpoint()?;
        self.commits_since_checkpoint = 0;
        self.bytes_since_checkpoint = 0;
        Ok(())
    }

    /// Total durable `fdb` transactions committed since this handle was opened.
    pub fn total_commits(&self) -> u64 {
        self.total_commits
    }

    /// Total individual [`DiskOp`] items committed across all transactions.
    pub fn total_ops_committed(&self) -> u64 {
        self.total_ops_committed
    }
}

fn open_table(
    db: &Database,
    name: &str,
    columns: Vec<ColumnDef>,
    pk_cols: Vec<usize>,
) -> Result<TableIds, DiskError> {
    let pk_name = format!("{name}_pk");
    let indexes = vec![(pk_name.clone(), pk_cols.clone(), true, true)];
    if !db.table_exists(name) {
        let (table, ids) = db.create_table_with_indexes(name, columns, indexes)?;
        return Ok(TableIds { table, key: ids[0] });
    }
    let table = db.table_id(name)?;
    let stored = db.table_schema(table)?.columns;
    let sig = |c: &ColumnDef| (c.name.clone(), c.data_type, c.nullable);
    if !stored.iter().map(sig).eq(columns.iter().map(sig)) {
        return Err(DiskError::Schema(format!(
            "table `{name}` columns do not match expected V1 mailbox schema"
        )));
    }
    let stored_indexes = db.list_indexes(table)?;
    let pk = stored_indexes
        .iter()
        .find(|idx| idx.is_primary && idx.unique && idx.column_indices == pk_cols)
        .map(|idx| idx.index_id)
        .ok_or_else(|| {
            DiskError::Schema(format!(
                "table `{name}` missing primary key index `{pk_name}`"
            ))
        })?;
    Ok(TableIds { table, key: pk })
}

fn scan_all_rows(
    txn: &fdb::OwnedTransaction,
    table: TableId,
    columns: Option<&[usize]>,
) -> Result<Vec<Vec<Value>>, DiskError> {
    let mut rows = Vec::new();
    for batch in txn.scan_all_arrow(table, columns)? {
        ExecBatch::new(batch.into_record_batch()).append_rows(&mut rows)?;
    }
    Ok(rows)
}

fn find_row_id(
    txn: &fdb::OwnedTransaction,
    ids: TableIds,
    key: &[Value],
) -> Result<Option<RowId>, DiskError> {
    // The key comes first in every table. Without the rest, no contents of a piece are read.
    let columns: Vec<usize> = (0..key.len()).collect();
    for row_id in txn.index_get(ids.key, key)? {
        if let Some(row) = txn.get_projected(ids.table, row_id, Some(&columns))?
            && row.values == key
        {
            return Ok(Some(row_id));
        }
    }
    Ok(None)
}

/// Returns `Some` if the row was there already. The contents of a piece are never replaced.
fn upsert_row(
    txn: &mut fdb::OwnedTransaction,
    ids: TableIds,
    key: &[Value],
    row: Vec<Value>,
) -> Result<Option<u64>, DiskError> {
    if let Some(row_id) = find_row_id(txn, ids, key)? {
        let updates: Vec<(usize, Value)> = row.into_iter().enumerate().skip(key.len()).collect();
        txn.update(ids.table, row_id, &updates)?;
        Ok(Some(0))
    } else {
        txn.insert(ids.table, row)?;
        Ok(None)
    }
}

/// Returns how large the contents were, which is in the column `size`, or `None` without such a row.
fn delete_row(
    txn: &mut fdb::OwnedTransaction,
    ids: TableIds,
    key: &[Value],
    size: Option<usize>,
) -> Result<Option<u64>, DiskError> {
    let Some(row_id) = find_row_id(txn, ids, key)? else {
        return Ok(None);
    };
    let row = match size {
        Some(column) => txn.get_projected(ids.table, row_id, Some(&[column]))?,
        None => None,
    };
    txn.delete(ids.table, row_id)?;
    Ok(Some(match row.as_ref().map(|row| &row.values[..]) {
        Some([Value::UInt64(size)]) => *size,
        _ => 0,
    }))
}

fn piece_key_values(
    tag: SpaceTag,
    stream: StreamRef,
    number: u64,
    sender: ConnectionKey,
) -> [Value; 4] {
    [
        Value::VarBytes(tag.0.to_vec()),
        Value::VarBytes(encode_stream_ref(stream)),
        Value::UInt64(number),
        Value::VarBytes(sender.0.to_vec()),
    ]
}

fn encode_stream_ref(stream: StreamRef) -> Vec<u8> {
    match stream.kind {
        StreamKind::Numbered => {
            let mut out = Vec::with_capacity(33);
            out.extend_from_slice(&stream.id.0);
            out.push(0);
            out
        }
        StreamKind::Latest => {
            let mut out = Vec::with_capacity(33);
            out.extend_from_slice(&stream.id.0);
            out.push(1);
            out
        }
        StreamKind::ForDevice(target) => {
            let mut out = Vec::with_capacity(65);
            out.extend_from_slice(&stream.id.0);
            out.push(2);
            out.extend_from_slice(&target.0);
            out
        }
    }
}

fn decode_stream_ref(bytes: &[u8]) -> Result<StreamRef, DiskError> {
    if bytes.len() < 33 {
        return Err(DiskError::CorruptRow {
            table: TABLE_PIECES,
            detail: "stream_ref shorter than 33 bytes".into(),
        });
    }
    let id = StreamId(bytes[..32].try_into().unwrap());
    let kind = match (bytes[32], bytes.len()) {
        (0, 33) => StreamKind::Numbered,
        (1, 33) => StreamKind::Latest,
        (2, 65) => StreamKind::ForDevice(ConnectionKey(bytes[33..65].try_into().unwrap())),
        _ => {
            return Err(DiskError::CorruptRow {
                table: TABLE_PIECES,
                detail: format!(
                    "invalid stream kind tag {} with len {}",
                    bytes[32],
                    bytes.len()
                ),
            });
        }
    };
    Ok(StreamRef { id, kind })
}

fn encode_keys(keys: &[ConnectionKey]) -> Vec<u8> {
    let mut out = Vec::with_capacity(keys.len() * 32);
    for k in keys {
        out.extend_from_slice(&k.0);
    }
    out
}

fn decode_keys(table: &'static str, bytes: &[u8]) -> Result<Vec<ConnectionKey>, DiskError> {
    if !bytes.len().is_multiple_of(32) {
        return Err(DiskError::CorruptRow {
            table,
            detail: format!("key blob length {} not divisible by 32", bytes.len()),
        });
    }
    let mut out = Vec::with_capacity(bytes.len() / 32);
    for &chunk in bytes.as_chunks::<32>().0 {
        out.push(ConnectionKey(chunk));
    }
    Ok(out)
}

fn bytes32(table: &'static str, bytes: &[u8]) -> Result<[u8; 32], DiskError> {
    bytes.try_into().map_err(|_| DiskError::CorruptRow {
        table,
        detail: format!("expected 32-byte key, got {} bytes", bytes.len()),
    })
}

/// One after the other: the first key of a chain, how far it has come, and the key there.
fn encode_signers(signers: &BTreeMap<AccountKey, CurrentSigner>) -> Vec<u8> {
    let mut out = Vec::with_capacity(signers.len() * SIGNER_BYTES);
    for (first, current) in signers {
        out.extend_from_slice(&first.0);
        out.extend_from_slice(&current.place.to_le_bytes());
        out.extend_from_slice(&current.key.0);
    }
    out
}

fn decode_signers(bytes: &[u8]) -> Result<BTreeMap<AccountKey, CurrentSigner>, DiskError> {
    let (signers, rest) = bytes.as_chunks::<SIGNER_BYTES>();
    let mut out = BTreeMap::new();
    for signer in signers {
        let (first, signer) = signer.split_first_chunk::<32>().expect("long enough");
        let (place, key) = signer.split_first_chunk::<4>().expect("long enough");
        let current = CurrentSigner {
            place: u32::from_le_bytes(*place),
            key: AccountKey(key.try_into().expect("the rest")),
        };
        if current.place > 0 {
            out.insert(AccountKey(*first), current);
        }
    }
    if !rest.is_empty() || out.len() != signers.len() {
        return Err(DiskError::CorruptRow {
            table: TABLE_ACCOUNTS,
            detail: "invalid signers column".into(),
        });
    }
    Ok(out)
}

fn encode_account_row(rec: &AccountRecord) -> Vec<Value> {
    let origin = match rec.origin {
        AccountOrigin::Admin => 0i32,
        AccountOrigin::OpenRegistration => 1i32,
    };
    vec![
        Value::VarBytes(rec.key.0.to_vec()),
        match &rec.contact {
            Some(c) => Value::VarChar(c.clone()),
            None => Value::Null,
        },
        Value::UInt64(rec.limits.max_bytes),
        Value::UInt64(rec.limits.max_space_bytes),
        Value::UInt64(u64::from(rec.limits.max_spaces)),
        Value::UInt64(u64::from(rec.limits.max_keys_per_space)),
        Value::UInt64(u64::from(rec.limits.max_streams_per_space)),
        Value::UInt64(u64::from(rec.limits.max_pieces_per_device_hour)),
        Value::UInt64(rec.limits.max_bytes_per_device_hour),
        Value::UInt64(rec.created_at_ms),
        Value::Int32(origin),
        Value::VarBytes(encode_signers(&rec.signers)),
    ]
}

fn decode_account_row(row: &[Value]) -> Result<AccountRecord, DiskError> {
    let [
        Value::VarBytes(key_b),
        contact_v,
        Value::UInt64(max_bytes),
        Value::UInt64(max_space_bytes),
        Value::UInt64(max_spaces),
        Value::UInt64(max_keys_per_space),
        Value::UInt64(max_streams_per_space),
        Value::UInt64(max_pieces_per_device_hour),
        Value::UInt64(max_bytes_per_device_hour),
        Value::UInt64(created_at_ms),
        Value::Int32(origin_i),
        Value::VarBytes(signers),
    ] = row
    else {
        return Err(DiskError::CorruptRow {
            table: TABLE_ACCOUNTS,
            detail: "unexpected column types".into(),
        });
    };
    let contact = match contact_v {
        Value::Null => None,
        Value::VarChar(s) => Some(s.clone()),
        _ => {
            return Err(DiskError::CorruptRow {
                table: TABLE_ACCOUNTS,
                detail: "invalid contact column".into(),
            });
        }
    };
    let origin = match *origin_i {
        0 => AccountOrigin::Admin,
        1 => AccountOrigin::OpenRegistration,
        other => {
            return Err(DiskError::CorruptRow {
                table: TABLE_ACCOUNTS,
                detail: format!("unknown account origin {other}"),
            });
        }
    };
    let to_u32 = |v: u64| {
        u32::try_from(v).map_err(|_| DiskError::CorruptRow {
            table: TABLE_ACCOUNTS,
            detail: format!("u32 limit overflow: {v}"),
        })
    };
    Ok(AccountRecord {
        key: AccountKey(bytes32(TABLE_ACCOUNTS, key_b)?),
        contact,
        limits: AccountLimits {
            max_bytes: *max_bytes,
            max_space_bytes: *max_space_bytes,
            max_spaces: to_u32(*max_spaces)?,
            max_keys_per_space: to_u32(*max_keys_per_space)?,
            max_streams_per_space: to_u32(*max_streams_per_space)?,
            max_pieces_per_device_hour: to_u32(*max_pieces_per_device_hour)?,
            max_bytes_per_device_hour: *max_bytes_per_device_hour,
        },
        created_at_ms: *created_at_ms,
        origin,
        signers: decode_signers(signers)?,
    })
}

fn encode_space_row(rec: &SpaceRecord) -> Vec<Value> {
    vec![
        Value::VarBytes(rec.tag.0.to_vec()),
        Value::UInt64(rec.space_id),
        Value::VarBytes(rec.account.0.to_vec()),
        Value::UInt64(rec.list_number),
        Value::VarBytes(encode_keys(&rec.keys)),
        match rec.replaced_by {
            Some(next) => Value::VarBytes(next.0.to_vec()),
            None => Value::Null,
        },
        match rec.expires_at_ms {
            Some(ts) => Value::UInt64(ts),
            None => Value::Null,
        },
        Value::Bool(rec.retired),
        Value::UInt64(rec.began_ms),
        match rec.chain {
            Some(first) => Value::VarBytes(first.0.to_vec()),
            None => Value::Null,
        },
        Value::UInt64(rec.signer_place.into()),
    ]
}

fn decode_space_row(row: &[Value]) -> Result<SpaceRecord, DiskError> {
    let [
        Value::VarBytes(tag_b),
        Value::UInt64(space_id),
        Value::VarBytes(acct_b),
        Value::UInt64(list_number),
        Value::VarBytes(keys_b),
        replaced_v,
        expires_v,
        Value::Bool(retired),
        Value::UInt64(began_ms),
        chain_v,
        Value::UInt64(signer_place),
    ] = row
    else {
        return Err(DiskError::CorruptRow {
            table: TABLE_SPACES,
            detail: "unexpected column types".into(),
        });
    };
    let replaced_by = match replaced_v {
        Value::Null => None,
        Value::VarBytes(b) => Some(SpaceTag(bytes32(TABLE_SPACES, b)?)),
        _ => {
            return Err(DiskError::CorruptRow {
                table: TABLE_SPACES,
                detail: "invalid replaced_by column".into(),
            });
        }
    };
    let expires_at_ms = match expires_v {
        Value::Null => None,
        Value::UInt64(ts) => Some(*ts),
        _ => {
            return Err(DiskError::CorruptRow {
                table: TABLE_SPACES,
                detail: "invalid expires_at_ms column".into(),
            });
        }
    };
    let wrong = |detail: &str| DiskError::CorruptRow {
        table: TABLE_SPACES,
        detail: detail.into(),
    };
    let chain = match chain_v {
        Value::Null => None,
        Value::VarBytes(b) => Some(AccountKey(bytes32(TABLE_SPACES, b)?)),
        _ => return Err(wrong("invalid chain column")),
    };
    Ok(SpaceRecord {
        space_id: *space_id,
        account: AccountKey(bytes32(TABLE_SPACES, acct_b)?),
        chain,
        signer_place: u32::try_from(*signer_place).map_err(|_| wrong("invalid signer_place"))?,
        tag: SpaceTag(bytes32(TABLE_SPACES, tag_b)?),
        list_number: *list_number,
        began_ms: *began_ms,
        keys: decode_keys(TABLE_SPACES, keys_b)?,
        replaced_by,
        expires_at_ms,
        retired: *retired,
    })
}

fn encode_piece_row(rec: &PieceRecord, bytes: &[u8]) -> Vec<Value> {
    vec![
        Value::VarBytes(rec.tag.0.to_vec()),
        Value::VarBytes(encode_stream_ref(rec.stream)),
        Value::UInt64(rec.number),
        Value::VarBytes(rec.sender.0.to_vec()),
        Value::UInt64(rec.size.into()),
        Value::VarBytes(rec.hash.to_vec()),
        Value::UInt64(rec.stored_at_ms),
        Value::UInt64(rec.insert_seq),
        Value::UInt64(rec.position),
        Value::VarBytes(bytes.to_vec()),
    ]
}

fn done_key_values(tag: SpaceTag, device: ConnectionKey) -> [Value; 2] {
    [
        Value::VarBytes(tag.0.to_vec()),
        Value::VarBytes(device.0.to_vec()),
    ]
}

fn decode_done_row(row: &[Value]) -> Result<DoneRecord, DiskError> {
    let [
        Value::VarBytes(tag),
        Value::VarBytes(device),
        Value::UInt64(position),
    ] = row
    else {
        return Err(DiskError::CorruptRow {
            table: TABLE_DONE,
            detail: "unexpected column types".into(),
        });
    };
    Ok(DoneRecord {
        tag: SpaceTag(bytes32(TABLE_DONE, tag)?),
        device: ConnectionKey(bytes32(TABLE_DONE, device)?),
        position: *position,
    })
}

/// Takes the columns [`PIECE_RECORD`].
fn decode_piece_row(row: &[Value]) -> Result<PieceRecord, DiskError> {
    let [
        Value::VarBytes(tag_b),
        Value::VarBytes(stream_b),
        Value::UInt64(number),
        Value::VarBytes(sender_b),
        Value::UInt64(size),
        Value::VarBytes(hash),
        Value::UInt64(stored_at_ms),
        Value::UInt64(insert_seq),
        Value::UInt64(position),
    ] = row
    else {
        return Err(DiskError::CorruptRow {
            table: TABLE_PIECES,
            detail: "unexpected column types".into(),
        });
    };
    Ok(PieceRecord {
        tag: SpaceTag(bytes32(TABLE_PIECES, tag_b)?),
        stream: decode_stream_ref(stream_b)?,
        number: *number,
        sender: ConnectionKey(bytes32(TABLE_PIECES, sender_b)?),
        size: u32::try_from(*size).map_err(|_| DiskError::CorruptRow {
            table: TABLE_PIECES,
            detail: format!("invalid size {size}"),
        })?,
        hash: bytes32(TABLE_PIECES, hash)?,
        stored_at_ms: *stored_at_ms,
        insert_seq: *insert_seq,
        position: *position,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use frt_box::{
        AccountSecret, ConnectionSecret, DoneOutcome, DoneRequest, GetOutcome, GetRequest,
        ListOutcome, ListRequest, MAX_MESSAGE_BYTES, NextSigner, PutOutcome, PutRequest,
        RegisterOutcome, SpaceList,
    };
    use std::fs;
    use std::path::PathBuf;

    fn fresh_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(format!(
            "/var/tmp/frt-srv-disk-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Otherwise the server would be busy with it forever.
    #[test]
    fn cleaning_comes_to_an_end() {
        let dir = fresh_dir("cleaning");
        let mut disk = MailboxDisk::open(&dir).unwrap();
        let rest = |disk: &mut MailboxDisk| {
            let mut steps = 0;
            while disk.wants_cleaning() {
                disk.clean_step().unwrap();
                steps += 1;
                assert!(steps < 1_000);
            }
            steps
        };
        assert!(rest(&mut disk) > 0, "nobody knows what was left");
        let device = ConnectionSecret::from_seed([2; 32]).public();
        let tag = SpaceTag([1; 32]);
        let piece = |number| PieceRecord {
            tag,
            stream: StreamRef::numbered(StreamId::derive(tag, "env", &[1])),
            number,
            sender: device,
            size: 1_000,
            hash: [0; 32],
            stored_at_ms: 1,
            insert_seq: number,
            position: number,
        };
        let put = (1..=2_000).map(|n| DiskOp::PutPiece(piece(n), vec![1; 1_000]));
        disk.commit_ops(&put.collect::<Vec<_>>()).unwrap();
        assert_eq!(rest(&mut disk), 0, "nothing was deleted");

        let delete = |number| DiskOp::DeletePiece {
            tag,
            stream: piece(number).stream,
            number,
            sender: device,
        };
        disk.commit_ops(&(1..=1_999).map(delete).collect::<Vec<_>>())
            .unwrap();
        assert!(rest(&mut disk) > 0);
        // There is not much left to look at, so a single row is worth it again.
        disk.commit_ops(&[delete(2_000)]).unwrap();
        assert!(rest(&mut disk) > 0);
        drop(disk);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_persists_all_tables_max_piece_and_reloads_exact_shelf() {
        let dir = fresh_dir("roundtrip");
        let acct = AccountSecret::from_seed([1; 32]);
        let ana = ConnectionSecret::from_seed([2; 32]).public();
        let bob = ConnectionSecret::from_seed([3; 32]).public();
        let eva = ConnectionSecret::from_seed([4; 32]).public();
        let tag1 = SpaceTag([0x11; 32]);
        let tag2 = SpaceTag([0x22; 32]);
        let stream_num = StreamRef::numbered(StreamId::derive(tag1, "env", &[1]));
        let stream_latest = StreamRef::latest(StreamId::derive(tag1, "contacts", &[2]));
        let stream_wrap = StreamRef::for_device(StreamId::derive(tag1, "wrap", &[3]), eva);

        let big_payload = vec![0xab; MAX_MESSAGE_BYTES];
        // A chain that has come to its second key.
        let secrets = [5, 6].map(|n| AccountSecret::from_seed([n; 32]));
        let chain = [
            NextSigner::first(&acct, secrets[0].public()),
            NextSigner::after(&secrets[0], secrets[1].public()),
        ];
        let sign = |place: usize, tag, number, keys, before| {
            let (signers, secret) = (chain[..place].to_vec(), &secrets[place - 1]);
            let id = acct.public();
            SpaceList::sign_as(id, signers, secret, tag, number, keys, before, false).unwrap()
        };

        {
            let mut disk = MailboxDisk::open(&dir).unwrap();
            let mut shelf = disk.load_shelf(RegistrationPolicy::default()).unwrap();

            let ops = shelf
                .add_account(acct.public(), None, AccountLimits::default(), 1_000)
                .unwrap();
            disk.commit_ops(&ops).unwrap();

            let list = sign(1, tag1, 1, vec![ana, bob, eva], None);
            let reg = shelf.register(list, 1_100);
            assert_eq!(reg.outcome, RegisterOutcome::Ok);
            disk.commit_ops(&reg.disk_ops).unwrap();

            // Batch three puts + one confirmation into a single transaction.
            let mut batch_ops = Vec::new();
            let r1 = shelf.put(
                ana,
                PutRequest {
                    tag: tag1,
                    stream: stream_num,
                    number: 1,
                    bytes: big_payload.clone(),
                },
                1_200,
            );
            assert_eq!(r1.outcome, PutOutcome::Ok);
            batch_ops.extend(r1.disk_ops);

            let r2 = shelf.put(
                ana,
                PutRequest {
                    tag: tag1,
                    stream: stream_latest,
                    number: 5,
                    bytes: b"contacts-v5".to_vec(),
                },
                1_201,
            );
            assert_eq!(r2.outcome, PutOutcome::Ok);
            batch_ops.extend(r2.disk_ops);

            let r3 = shelf.put(
                ana,
                PutRequest {
                    tag: tag1,
                    stream: stream_wrap,
                    number: 1,
                    bytes: b"wrapped-epoch-key".to_vec(),
                },
                1_202,
            );
            assert_eq!(r3.outcome, PutOutcome::Ok);
            batch_ops.extend(r3.disk_ops);

            // Ana and Bob have everything, and only Eva does not.
            for device in [ana, bob] {
                let d = shelf.done(
                    device,
                    DoneRequest {
                        tag: tag1,
                        position: 3,
                    },
                    1_203,
                );
                assert_eq!(d.outcome, DoneOutcome::Ok);
                batch_ops.extend(d.disk_ops);
            }
            assert!(disk.commit_ops(&batch_ops).unwrap());
            assert_eq!(disk.total_commits(), 3);

            // Epoch rotation replacing tag1 with tag2 (removes bob, keeps ana & eva).
            let list2 = sign(2, tag2, 2, vec![ana, eva], Some(tag1));
            let reg2 = shelf.register(list2, 1_300);
            assert_eq!(reg2.outcome, RegisterOutcome::Ok);
            disk.commit_ops(&reg2.disk_ops).unwrap();
            disk.checkpoint().unwrap();
        }

        // Reopen fresh from disk and verify exact state!
        let mut disk = MailboxDisk::open(&dir).unwrap();
        let mut shelf = disk.load_shelf(RegistrationPolicy::default()).unwrap();
        assert_eq!(shelf.list_accounts().len(), 1);
        assert!(shelf.is_key_registered(ana));
        assert!(shelf.is_key_registered(eva));
        assert!(!shelf.is_key_registered(bob));

        // Bob is immediately unknown on both tags.
        assert_eq!(
            shelf
                .list(
                    bob,
                    ListRequest {
                        tag: tag1,
                        have: vec![]
                    },
                    2_000
                )
                .outcome,
            ListOutcome::Unknown
        );

        // Eva reads her wrap and the 4.5 MB piece from tag1!
        let got = shelf.get(
            eva,
            GetRequest {
                tag: tag1,
                stream: stream_num,
                from: 1,
                max_bytes: MAX_MESSAGE_BYTES as u32,
            },
            2_000,
        );
        let reader = disk.reader();
        let got = got.outcome.read(|piece| reader.read_piece(piece)).unwrap();
        // It keeps the database open.
        drop(reader);
        let expected = GetOutcome::Pieces(vec![Piece {
            number: 1,
            bytes: big_payload,
        }]);
        assert!(got == expected);

        // Her position did not get lost either. She confirms only the first piece, which nobody else
        // waits for: what Ana has confirmed was saved, and Bob is no longer on the list.
        let done_eva = shelf.done(
            eva,
            DoneRequest {
                tag: tag1,
                position: 1,
            },
            2_001,
        );
        disk.commit_ops(&done_eva.disk_ops).unwrap();
        disk.commit_ops(&shelf.tidy(9)).unwrap();
        assert_eq!(shelf.total_pieces(), 2);

        // Reopen again and verify deletion persisted.
        drop(disk);
        let disk2 = MailboxDisk::open(&dir).unwrap();
        let shelf2 = disk2.load_shelf(RegistrationPolicy::default()).unwrap();
        assert_eq!(shelf2.total_pieces(), 2);

        let _ = fs::remove_dir_all(&dir);
    }
}
