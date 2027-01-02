//! Single-writer batching mailbox engine combining `frt_box::Shelf`, `MailboxDisk`, and `ConnLog`.
//!
//! Guarantees:
//! - **Single commit per concurrent batch:** `Put`s and other mutations arriving together are
//!   drained from the channel and committed in ONE durable `fdb` transaction (`sync_on_commit`).
//! - **Never reply before commit:** `Ok` (and every other response), `News` delivery,
//!   and relay/connection evictions are emitted ONLY AFTER `MailboxDisk::commit_ops` succeeds.
//! - **One authorization gate:** Every device call (`Hello`, `List`, `Put`, `Get`, `Done`) is
//!   authorized exclusively through `Shelf::authorize` / `Shelf::authorize_tag`.
//! - **Account-fair batching:** Queued requests are ordered round-robin across accounts when
//!   forming a commit batch so one busy account cannot monopolize the writer.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use frt_box::{
    AccountError, AccountKey, AccountLimits, AccountOrigin, AccountRecord, AccountSummary,
    ConnectionKey, CutOff, DiskOp, DoneRecord, Found, GetOutcome, HelloOutcome, ListOutcome,
    MAX_RETENTION_MS, NewsNotice, PieceRecord, PutOutcome, RegistrationPolicy, Request, Response,
    Shelf, SpaceRecord, SpaceTag, StreamKind, StreamRange, StreamRef,
};
use tokio::sync::{mpsc, oneshot};

use crate::connlog::{ConnEvent, ConnEventKind, ConnLog, DailyAccountCounters};
use crate::disk::{DiskError, MailboxDisk, MailboxReader};

/// Maximum number of queued commands batched into a single `fdb` commit transaction.
const MAX_BATCH_COMMANDS: usize = 64;
/// Maximum combined piece payload bytes batched into a single `fdb` commit transaction.
const MAX_BATCH_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;

/// So many pieces that nobody waits for any more are deleted with each batch. That takes a few
/// milliseconds, and the calls that have arrived meanwhile come next.
const MAX_BATCH_LEFTOVERS: usize = 100;

/// Current wall-clock time in milliseconds since UNIX epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug, Clone)]
struct CommittedTag {
    space_id: u64,
    account: AccountKey,
    list_number: u64,
    keys: BTreeSet<ConnectionKey>,
    replaced_by: Option<SpaceTag>,
    expires_at_ms: Option<u64>,
    /// Per stream: piece_number -> distinct senders currently committed (no payload bytes stored).
    streams: BTreeMap<StreamRef, BTreeMap<u64, BTreeSet<ConnectionKey>>>,
}

/// Read-only committed view updated atomically by `ShelfEngine` ONLY AFTER `fdb` commit succeeds.
///
/// Serves both transport fair-use attribution and fast non-blocking `Hello`/`List`/`Get` reads
/// (paired with `MailboxReader`'s MVCC snapshot) without blocking on the writer's `fdatasync`.
/// Whenever expiry or a superseded ancestor transition is required, read calls fall back to the
/// mutable writer thread so all state transitions remain 100% exact.
#[derive(Debug, Default, Clone)]
pub struct AuthBindings {
    accounts: BTreeMap<AccountKey, AccountOrigin>,
    /// `tag -> CommittedTag` for non-retired tags only.
    active_tags: BTreeMap<SpaceTag, CommittedTag>,
    /// The position of the newest piece of each tag.
    newest: BTreeMap<SpaceTag, u64>,
    /// `space_id -> tags` (ordered oldest-to-newest by `list_number`) for superseded ancestor check.
    space_tags: BTreeMap<u64, Vec<(u64, SpaceTag)>>,
    /// `conn_key -> distinct authorizing accounts`.
    key_accounts: BTreeMap<ConnectionKey, Vec<(AccountKey, AccountOrigin)>>,
    /// Earliest timestamp (`ms`) when any committed piece or superseded tag expires.
    earliest_expiry_ms: Option<u64>,
    /// Piece timestamps tracked by `(stored_at_ms, tag, stream, number, sender)` for exact expiry.
    piece_times: BTreeMap<(SpaceTag, StreamRef, u64, ConnectionKey), u64>,
    piece_expiry_index: BTreeSet<(u64, SpaceTag, StreamRef, u64, ConnectionKey)>,
}

impl AuthBindings {
    /// Look up the owning `(AccountKey, AccountOrigin)` iff `caller` is authorized on `tag`.
    ///
    /// Returns `None` identically for both unknown tags and foreign tags (never leaks existence).
    pub fn authorized_account(
        &self,
        caller: ConnectionKey,
        tag: SpaceTag,
    ) -> Option<(AccountKey, AccountOrigin)> {
        let entry = self.active_tags.get(&tag)?;
        if !entry.keys.contains(&caller) {
            return None;
        }
        let &origin = self.accounts.get(&entry.account)?;
        Some((entry.account, origin))
    }

    /// Look up an existing account's origin (for `Register` fair-use attribution).
    pub fn account_origin(&self, account: AccountKey) -> Option<AccountOrigin> {
        self.accounts.get(&account).copied()
    }

    /// Distinct accounts whose non-retired space tags authorize `key`.
    pub fn accounts_for_key(&self, key: ConnectionKey) -> Vec<(AccountKey, AccountOrigin)> {
        self.key_accounts.get(&key).cloned().unwrap_or_default()
    }

    /// How many devices are on the list of at least one space.
    pub fn registered_devices(&self) -> usize {
        self.key_accounts.len()
    }

    /// Whether any committed piece or superseded tag has reached expiry at `now_ms`.
    fn needs_expiry(&self, now_ms: u64) -> bool {
        self.earliest_expiry_ms.is_some_and(|exp| now_ms >= exp)
    }

    /// Whether `caller` on `target_tag` still sits on any strictly older superseded tag of the
    /// same logical space (requiring `transition_ancestors` on the writer thread).
    fn has_ancestor_transition(&self, caller: ConnectionKey, target_tag: SpaceTag) -> bool {
        let Some(target) = self.active_tags.get(&target_tag) else {
            return false;
        };
        let Some(chain) = self.space_tags.get(&target.space_id) else {
            return false;
        };
        for &(list_num, anc_tag) in chain {
            if list_num >= target.list_number {
                break;
            }
            if let Some(anc) = self.active_tags.get(&anc_tag)
                && anc.replaced_by.is_some()
                && anc.keys.contains(&caller)
            {
                return true;
            }
        }
        false
    }

    fn list_ranges(
        &self,
        caller: ConnectionKey,
        tag: SpaceTag,
        have: &[(StreamRef, u64)],
    ) -> Option<(u64, Vec<StreamRange>)> {
        let entry = self.active_tags.get(&tag)?;
        if !entry.keys.contains(&caller) {
            return None;
        }
        let have_map: BTreeMap<StreamRef, u64> = have.iter().copied().collect();
        let mut ranges = Vec::new();
        for (&stream_ref, nums) in &entry.streams {
            if let StreamKind::ForDevice(target) = stream_ref.kind
                && target != caller
            {
                continue;
            }
            let Some(&first) = nums.keys().next() else {
                continue;
            };
            let &last = nums.keys().next_back().unwrap();
            let caller_have = have_map.get(&stream_ref).copied().unwrap_or(0);
            if last > caller_have {
                ranges.push(StreamRange {
                    stream: stream_ref,
                    first,
                    last,
                });
            }
        }
        Some((self.newest.get(&tag).copied().unwrap_or(0), ranges))
    }

    fn apply_disk_ops(&mut self, ops: &[DiskOp]) {
        let mut changed_keys = false;
        for op in ops {
            match op {
                DiskOp::PutAccount(rec) => {
                    self.accounts.insert(rec.key, rec.origin);
                    changed_keys = true;
                }
                DiskOp::DeleteAccount(key) => {
                    self.accounts.remove(key);
                    self.active_tags.retain(|_, t| t.account != *key);
                    changed_keys = true;
                }
                DiskOp::PutSpace(rec) => {
                    if rec.retired || rec.keys.is_empty() {
                        self.active_tags.remove(&rec.tag);
                    } else {
                        let keys: BTreeSet<ConnectionKey> = rec.keys.iter().copied().collect();
                        let existing_streams = self
                            .active_tags
                            .remove(&rec.tag)
                            .map(|t| t.streams)
                            .unwrap_or_default();
                        self.active_tags.insert(
                            rec.tag,
                            CommittedTag {
                                space_id: rec.space_id,
                                account: rec.account,
                                list_number: rec.list_number,
                                keys,
                                replaced_by: rec.replaced_by,
                                expires_at_ms: rec.expires_at_ms,
                                streams: existing_streams,
                            },
                        );
                    }
                    changed_keys = true;
                }
                DiskOp::DeleteSpace(tag) => {
                    self.active_tags.remove(tag);
                    self.newest.remove(tag);
                    changed_keys = true;
                }
                DiskOp::PutPiece(rec, _) => {
                    self.raise_newest(rec.tag, rec.position);
                    if let Some(tag_entry) = self.active_tags.get_mut(&rec.tag) {
                        tag_entry
                            .streams
                            .entry(rec.stream)
                            .or_default()
                            .entry(rec.number)
                            .or_default()
                            .insert(rec.sender);
                    }
                    let pk = (rec.tag, rec.stream, rec.number, rec.sender);
                    if let Some(old_ts) = self.piece_times.insert(pk, rec.stored_at_ms) {
                        self.piece_expiry_index
                            .remove(&(old_ts, rec.tag, rec.stream, rec.number, rec.sender));
                    }
                    self.piece_expiry_index.insert((
                        rec.stored_at_ms,
                        rec.tag,
                        rec.stream,
                        rec.number,
                        rec.sender,
                    ));
                }
                // `newest` is at least as high already.
                DiskOp::PutDone(_) | DiskOp::DeleteDone { .. } => {}
                DiskOp::DeletePiece {
                    tag,
                    stream,
                    number,
                    sender,
                } => {
                    if let Some(tag_entry) = self.active_tags.get_mut(tag)
                        && let Some(nums) = tag_entry.streams.get_mut(stream)
                    {
                        if let Some(senders) = nums.get_mut(number) {
                            senders.remove(sender);
                            if senders.is_empty() {
                                nums.remove(number);
                            }
                        }
                        if nums.is_empty() {
                            tag_entry.streams.remove(stream);
                        }
                    }
                    let pk = (*tag, *stream, *number, *sender);
                    if let Some(old_ts) = self.piece_times.remove(&pk) {
                        self.piece_expiry_index
                            .remove(&(old_ts, *tag, *stream, *number, *sender));
                    }
                }
            }
        }
        if changed_keys {
            self.rebuild_derived_indexes();
        }
        self.recompute_earliest_expiry();
    }

    fn from_records(
        accounts: &[AccountRecord],
        spaces: &[SpaceRecord],
        pieces: &[PieceRecord],
        done: &[DoneRecord],
    ) -> Self {
        let mut out = Self::default();
        for rec in done {
            out.raise_newest(rec.tag, rec.position);
        }
        for rec in accounts {
            out.accounts.insert(rec.key, rec.origin);
        }
        for rec in spaces {
            if !rec.retired && !rec.keys.is_empty() {
                let keys: BTreeSet<ConnectionKey> = rec.keys.iter().copied().collect();
                out.active_tags.insert(
                    rec.tag,
                    CommittedTag {
                        space_id: rec.space_id,
                        account: rec.account,
                        list_number: rec.list_number,
                        keys,
                        replaced_by: rec.replaced_by,
                        expires_at_ms: rec.expires_at_ms,
                        streams: BTreeMap::new(),
                    },
                );
            }
        }
        for rec in pieces {
            out.raise_newest(rec.tag, rec.position);
            if let Some(tag_entry) = out.active_tags.get_mut(&rec.tag) {
                tag_entry
                    .streams
                    .entry(rec.stream)
                    .or_default()
                    .entry(rec.number)
                    .or_default()
                    .insert(rec.sender);
            }
            let pk = (rec.tag, rec.stream, rec.number, rec.sender);
            out.piece_times.insert(pk, rec.stored_at_ms);
            out.piece_expiry_index.insert((
                rec.stored_at_ms,
                rec.tag,
                rec.stream,
                rec.number,
                rec.sender,
            ));
        }
        out.rebuild_derived_indexes();
        out.recompute_earliest_expiry();
        out
    }

    fn raise_newest(&mut self, tag: SpaceTag, position: u64) {
        let newest = self.newest.entry(tag).or_default();
        *newest = position.max(*newest);
    }

    fn rebuild_derived_indexes(&mut self) {
        let mut by_key: BTreeMap<ConnectionKey, BTreeSet<AccountKey>> = BTreeMap::new();
        let mut by_space: BTreeMap<u64, Vec<(u64, SpaceTag)>> = BTreeMap::new();
        for (&tag, entry) in &self.active_tags {
            by_space
                .entry(entry.space_id)
                .or_default()
                .push((entry.list_number, tag));
            for &k in &entry.keys {
                by_key.entry(k).or_default().insert(entry.account);
            }
        }
        for chain in by_space.values_mut() {
            chain.sort_by_key(|(n, _)| *n);
        }
        self.space_tags = by_space;

        self.key_accounts.clear();
        for (k, accts) in by_key {
            let list: Vec<(AccountKey, AccountOrigin)> = accts
                .into_iter()
                .filter_map(|a| self.accounts.get(&a).map(|&o| (a, o)))
                .collect();
            if !list.is_empty() {
                self.key_accounts.insert(k, list);
            }
        }
    }

    fn recompute_earliest_expiry(&mut self) {
        let piece_exp = self
            .piece_expiry_index
            .first()
            .map(|(ts, _, _, _, _)| ts.saturating_add(MAX_RETENTION_MS));
        let tag_exp = self
            .active_tags
            .values()
            .filter_map(|t| t.expires_at_ms)
            .min();
        self.earliest_expiry_ms = match (piece_exp, tag_exp) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
}

/// Callback sink for post-commit side effects: news, and devices that were taken off a list.
pub trait SideEffectSink: Send + Sync + 'static {
    fn on_news(&self, notice: NewsNotice);
    fn on_cut_off(&self, cut_off: &CutOff);
    /// The shelf was read from disk again, so positions that devices know may be used twice. All
    /// have to connect again and begin with a `List`.
    fn on_disconnect_all(&self);
}

/// No-op sink for unit tests or offline CLI usage.
pub struct NoopSink;

impl SideEffectSink for NoopSink {
    fn on_news(&self, _notice: NewsNotice) {}
    fn on_cut_off(&self, _cut_off: &CutOff) {}
    fn on_disconnect_all(&self) {}
}

/// Snapshot of runtime engine and storage metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineStats {
    pub total_commits: u64,
    pub total_ops_committed: u64,
    pub total_pieces: usize,
    pub total_bytes_used: u64,
    pub total_active_spaces: u32,
    pub oldest_piece_ms: Option<u64>,
    pub account_count: usize,
}

/// Output of one wire protocol call executed through [`ShelfEngine`].
#[derive(Debug, Clone)]
pub struct CallOutput {
    pub response: Response,
    /// Owning account iff the request was authorized (for outbound byte accounting).
    pub account: Option<(AccountKey, AccountOrigin)>,
    /// Outbound payload bytes (non-zero for `Get` responses carrying pieces).
    pub outbound_bytes: u64,
}

enum EngineCmd {
    Protocol {
        caller: ConnectionKey,
        peer_addr: SocketAddr,
        request: Box<Request>,
        wire_in_bytes: u64,
        fair_key: Option<AccountKey>,
        reply: oneshot::Sender<Result<Answer, String>>,
    },
    AddAccount {
        key: AccountKey,
        contact: Option<String>,
        limits: AccountLimits,
        reply: oneshot::Sender<Result<(), AccountError>>,
    },
    ListAccounts {
        reply: oneshot::Sender<Vec<AccountSummary>>,
    },
    AccountSummary {
        key: AccountKey,
        reply: oneshot::Sender<Option<AccountSummary>>,
    },
    SetAccountLimits {
        key: AccountKey,
        limits: AccountLimits,
        reply: oneshot::Sender<Result<(), AccountError>>,
    },
    RemoveAccount {
        key: AccountKey,
        reply: oneshot::Sender<Result<(), AccountError>>,
    },
    RecordConnEvent {
        event: ConnEvent,
    },
    RecordRateLimited {
        account: AccountKey,
    },
    RecordAccountDelta {
        account: AccountKey,
        delta: DailyAccountCounters,
    },
    Maintenance {
        now_ms_override: Option<u64>,
        reply: oneshot::Sender<Result<(usize, usize), String>>,
    },
    Stats {
        reply: oneshot::Sender<EngineStats>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// Handle to the single-writer [`ShelfEngine`] thread plus lock-free MVCC read handle.
#[derive(Clone)]
pub struct ShelfEngine {
    tx: mpsc::Sender<EngineCmd>,
    failure: Arc<OnceLock<String>>,
    bindings: Arc<RwLock<AuthBindings>>,
    reader: MailboxReader,
}

/// Owns the engine worker thread so callers can join cleanly on shutdown.
pub struct ShelfEngineHandle {
    pub engine: ShelfEngine,
    join: Option<JoinHandle<()>>,
}

impl ShelfEngineHandle {
    /// Start the durable single-writer mailbox engine on a dedicated OS thread.
    pub fn start(
        disk: MailboxDisk,
        mut connlog: ConnLog,
        policy: RegistrationPolicy,
        checkpoint_every_commits: u64,
        sink: Arc<dyn SideEffectSink>,
    ) -> Result<Self, DiskError> {
        let (shelf, initial_bindings) = load(&disk, policy)?;
        // Prune any already-expired connection-log entries immediately on startup (D9).
        let _ = connlog.prune(now_ms());
        let reader = disk.reader();
        let bindings = Arc::new(RwLock::new(initial_bindings));
        let bindings_worker = Arc::clone(&bindings);
        let failure = Arc::new(OnceLock::new());
        let noticed = FailureNotice(Arc::clone(&failure));

        let (tx, rx) = mpsc::channel::<EngineCmd>(4_096);
        let join = thread::Builder::new()
            .name("frt-box-writer".into())
            .spawn(move || {
                run_writer_loop(
                    rx,
                    shelf,
                    disk,
                    connlog,
                    policy,
                    checkpoint_every_commits,
                    bindings_worker,
                    sink,
                    &noticed,
                );
            })
            .expect("spawn frt-box-writer thread");

        Ok(Self {
            engine: ShelfEngine {
                tx,
                failure,
                bindings,
                reader,
            },
            join: Some(join),
        })
    }

    /// Gracefully flush, checkpoint, prune expired connection logs, and join the writer thread.
    pub async fn shutdown(mut self) {
        let (tx, rx) = oneshot::channel();
        if self
            .engine
            .tx
            .send(EngineCmd::Shutdown { reply: tx })
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for ShelfEngineHandle {
    fn drop(&mut self) {
        if let Some(j) = self.join.take() {
            let (tx, _rx) = oneshot::channel();
            // Never call `blocking_send` inside Drop (it panics if dropped inside a tokio runtime).
            // `try_send` signals graceful shutdown if capacity is available; otherwise the worker
            // exits once all `ShelfEngine` senders drop.
            let _ = self.engine.tx.try_send(EngineCmd::Shutdown { reply: tx });
            if tokio::runtime::Handle::try_current().is_err() {
                let _ = j.join();
            }
        }
    }
}

/// Says why the writer has ended, also if it panics.
struct FailureNotice(Arc<OnceLock<String>>);

impl FailureNotice {
    fn give(&self, reason: String) {
        let _ = self.0.set(reason);
    }
}

impl Drop for FailureNotice {
    fn drop(&mut self) {
        if thread::panicking() {
            self.give("the writer has panicked".into());
        }
    }
}

impl ShelfEngine {
    /// Why the server can no longer save anything, if that has happened. Then it has to end, and
    /// begins again with what is on disk. Until then, nobody gets an answer.
    pub fn failure(&self) -> Option<&str> {
        self.failure.get().map(String::as_str)
    }

    /// Shared read-only view of authorized `(caller, tag)` and `conn_key -> accounts` bindings
    /// for fair-use attribution and open-connection caps.
    pub fn bindings(&self) -> &Arc<RwLock<AuthBindings>> {
        &self.bindings
    }

    /// Execute one decoded wire [`Request`] through the fast non-blocking MVCC read path (when
    /// read-only and no expiry/ancestor transition is due) or through the batching writer thread
    /// (replying ONLY AFTER any `DiskOp`s have durably committed to `fdb`).
    pub async fn call(
        &self,
        caller: ConnectionKey,
        peer_addr: SocketAddr,
        request: Request,
        wire_in_bytes: u64,
        fair_key: Option<AccountKey>,
    ) -> Result<CallOutput, String> {
        let asked = self.ask(caller, peer_addr, request, wire_in_bytes, fair_key);
        self.read(asked.await?)
    }

    /// Like [`ShelfEngine::call`], but the contents that the answer has are still on disk.
    pub async fn ask(
        &self,
        caller: ConnectionKey,
        peer_addr: SocketAddr,
        request: Request,
        wire_in_bytes: u64,
        fair_key: Option<AccountKey>,
    ) -> Result<Answer, String> {
        if let Some(reason) = self.failure() {
            return Err(reason.to_owned());
        }
        if let Some(fast) = self.try_fast_readonly(caller, &request, wire_in_bytes)? {
            return Ok(fast);
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::Protocol {
                caller,
                peer_addr,
                request: Box::new(request),
                wire_in_bytes,
                fair_key,
                reply,
            })
            .await
            .map_err(|_| "mailbox engine shut down".to_owned())?;
        rx.await
            .map_err(|_| "mailbox engine dropped reply".to_owned())?
    }

    /// Read the contents. What was deleted since [`ShelfEngine::ask`] is left out.
    pub fn read(&self, answer: Answer) -> Result<CallOutput, String> {
        let (found, account) = match answer {
            Answer::Ready(output) => return Ok(output),
            Answer::Get { found, account } => (found, account),
        };
        let outbound_bytes = found.size();
        let outcome = found
            .read(|piece| self.reader.read_piece(piece))
            .map_err(|e| format!("get failed: {e}"))?;
        Ok(CallOutput {
            response: Response::Get(outcome),
            account,
            outbound_bytes,
        })
    }

    /// Serve read-only `Hello`, `List`, and `Get` calls directly from committed `AuthBindings` +
    /// `fdb` MVCC snapshots without waiting on the writer thread's `fdatasync`.
    ///
    /// Returns `Ok(None)` if the call is a mutation or if expiry / superseded ancestor transition
    /// is due, seamlessly falling back to the single writer thread.
    fn try_fast_readonly(
        &self,
        caller: ConnectionKey,
        request: &Request,
        wire_in_bytes: u64,
    ) -> Result<Option<Answer>, String> {
        let ts = now_ms();
        match request {
            Request::Hello(req) => {
                let guard = self.bindings.read().unwrap();
                if guard.needs_expiry(ts) || guard.authorized_account(caller, req.tag).is_some() {
                    // Only the shelf knows how much is stored.
                    return Ok(None);
                }
                Ok(Some(Answer::Ready(CallOutput {
                    response: Response::Hello(HelloOutcome::Unknown),
                    account: None,
                    outbound_bytes: 0,
                })))
            }
            Request::List(req) => {
                let guard = self.bindings.read().unwrap();
                if guard.needs_expiry(ts) || guard.has_ancestor_transition(caller, req.tag) {
                    return Ok(None);
                }
                let Some((acct, origin)) = guard.authorized_account(caller, req.tag) else {
                    return Ok(Some(Answer::Ready(CallOutput {
                        response: Response::List(ListOutcome::Unknown),
                        account: None,
                        outbound_bytes: 0,
                    })));
                };
                let Some((position, streams)) = guard.list_ranges(caller, req.tag, &req.have)
                else {
                    return Ok(Some(Answer::Ready(CallOutput {
                        response: Response::List(ListOutcome::Unknown),
                        account: None,
                        outbound_bytes: 0,
                    })));
                };
                drop(guard);
                let _ = self.tx.try_send(EngineCmd::RecordAccountDelta {
                    account: acct,
                    delta: DailyAccountCounters {
                        requests: 1,
                        bytes_in: wire_in_bytes,
                        ..Default::default()
                    },
                });
                Ok(Some(Answer::Ready(CallOutput {
                    response: Response::List(ListOutcome::Streams { position, streams }),
                    account: Some((acct, origin)),
                    outbound_bytes: 0,
                })))
            }
            Request::Get(req) => {
                let auth = {
                    let guard = self.bindings.read().unwrap();
                    if guard.needs_expiry(ts) || guard.has_ancestor_transition(caller, req.tag) {
                        return Ok(None);
                    }
                    guard.authorized_account(caller, req.tag)
                };
                let Some((acct, origin)) = auth else {
                    return Ok(Some(Answer::Ready(CallOutput {
                        response: Response::Get(GetOutcome::Unknown),
                        account: None,
                        outbound_bytes: 0,
                    })));
                };
                if let StreamKind::ForDevice(target) = req.stream.kind
                    && target != caller
                {
                    let _ = self.tx.try_send(EngineCmd::RecordAccountDelta {
                        account: acct,
                        delta: DailyAccountCounters {
                            requests: 1,
                            gets: 1,
                            bytes_in: wire_in_bytes,
                            ..Default::default()
                        },
                    });
                    return Ok(Some(Answer::Ready(CallOutput {
                        response: Response::Get(GetOutcome::Pieces(Vec::new())),
                        account: Some((acct, origin)),
                        outbound_bytes: 0,
                    })));
                }
                let found = match self
                    .reader
                    .find_pieces(req.tag, req.stream, req.from, req.max_bytes, ts)
                    .map_err(|e| format!("mvcc get failed: {e}"))?
                {
                    Some(pieces) => Found::Pieces(pieces),
                    None => return Ok(None),
                };
                let outbound_bytes = found.size();
                let _ = self.tx.try_send(EngineCmd::RecordAccountDelta {
                    account: acct,
                    delta: DailyAccountCounters {
                        requests: 1,
                        gets: 1,
                        bytes_in: wire_in_bytes,
                        bytes_out: outbound_bytes,
                        ..Default::default()
                    },
                });
                Ok(Some(Answer::Get {
                    found,
                    account: Some((acct, origin)),
                }))
            }
            Request::CreateAccount(_)
            | Request::Register(_)
            | Request::Put(_)
            | Request::Done(_) => Ok(None),
        }
    }

    pub async fn add_account(
        &self,
        key: AccountKey,
        contact: Option<String>,
        limits: AccountLimits,
    ) -> Result<(), AccountError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::AddAccount {
                key,
                contact,
                limits,
                reply,
            })
            .await
            .map_err(|_| AccountError::NotFound)?;
        rx.await.map_err(|_| AccountError::NotFound)?
    }

    pub async fn list_accounts(&self) -> Result<Vec<AccountSummary>, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::ListAccounts { reply })
            .await
            .map_err(|_| "mailbox engine shut down".to_owned())?;
        rx.await
            .map_err(|_| "mailbox engine dropped reply".to_owned())
    }

    pub async fn account_summary(&self, key: AccountKey) -> Result<Option<AccountSummary>, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::AccountSummary { key, reply })
            .await
            .map_err(|_| "mailbox engine shut down".to_owned())?;
        rx.await
            .map_err(|_| "mailbox engine dropped reply".to_owned())
    }

    pub async fn set_account_limits(
        &self,
        key: AccountKey,
        limits: AccountLimits,
    ) -> Result<(), AccountError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::SetAccountLimits { key, limits, reply })
            .await
            .map_err(|_| AccountError::NotFound)?;
        rx.await.map_err(|_| AccountError::NotFound)?
    }

    pub async fn remove_account(&self, key: AccountKey) -> Result<(), AccountError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::RemoveAccount { key, reply })
            .await
            .map_err(|_| AccountError::NotFound)?;
        rx.await.map_err(|_| AccountError::NotFound)?
    }

    pub fn record_conn_event(&self, event: ConnEvent) {
        let _ = self.tx.try_send(EngineCmd::RecordConnEvent { event });
    }

    pub fn record_rate_limited(&self, account: AccountKey) {
        let _ = self.tx.try_send(EngineCmd::RecordRateLimited { account });
    }

    /// Trigger expiry of 30-day shelf items and pruning of expired connection logs + daily counters.
    pub async fn run_maintenance(
        &self,
        now_ms_override: Option<u64>,
    ) -> Result<(usize, usize), String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::Maintenance {
                now_ms_override,
                reply,
            })
            .await
            .map_err(|_| "mailbox engine shut down".to_owned())?;
        rx.await
            .map_err(|_| "mailbox engine dropped reply".to_owned())?
    }

    pub async fn stats(&self) -> Result<EngineStats, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(EngineCmd::Stats { reply })
            .await
            .map_err(|_| "mailbox engine shut down".to_owned())?;
        rx.await
            .map_err(|_| "mailbox engine dropped reply".to_owned())
    }
}

/// What is really on disk, for the writer and for those who only read.
fn load(
    disk: &MailboxDisk,
    policy: RegistrationPolicy,
) -> Result<(Shelf, AuthBindings), DiskError> {
    let (accounts, spaces, pieces, done) = disk.load_records()?;
    let bindings = AuthBindings::from_records(&accounts, &spaces, &pieces, &done);
    let shelf = Shelf::from_records(policy, accounts, spaces, pieces, done);
    Ok((shelf.map_err(DiskError::Load)?, bindings))
}

struct PendingBatchReply {
    send: Box<dyn FnOnce() + Send>,
}

#[allow(clippy::too_many_arguments)]
fn run_writer_loop(
    mut rx: mpsc::Receiver<EngineCmd>,
    mut shelf: Shelf,
    mut disk: MailboxDisk,
    mut connlog: ConnLog,
    policy: RegistrationPolicy,
    checkpoint_every_commits: u64,
    bindings: Arc<RwLock<AuthBindings>>,
    sink: Arc<dyn SideEffectSink>,
    notice: &FailureNotice,
) {
    let mut deferred: VecDeque<EngineCmd> = VecDeque::new();

    loop {
        let first = match deferred.pop_front() {
            Some(cmd) => Some(cmd),
            // Nobody has to wait for anything, so there is time to delete more and to clean.
            None if shelf.has_leftovers() || disk.wants_cleaning() => match rx.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(mpsc::error::TryRecvError::Empty) => None,
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            },
            None => match rx.blocking_recv() {
                Some(cmd) => Some(cmd),
                None => break,
            },
        };

        // Drain all currently queued commands so concurrent Puts share a single fdb transaction!
        let mut raw_batch = Vec::with_capacity(MAX_BATCH_COMMANDS);
        let mut batch_payload_bytes = first.as_ref().map_or(0, cmd_payload_bytes);
        let mut shutdown_reply: Option<oneshot::Sender<()>> = None;

        if let Some(EngineCmd::Shutdown { reply }) = first {
            shutdown_reply = Some(reply);
        } else if let Some(first) = first {
            raw_batch.push(first);
            while raw_batch.len() < MAX_BATCH_COMMANDS
                && batch_payload_bytes < MAX_BATCH_PAYLOAD_BYTES
            {
                let next = match deferred.pop_front() {
                    Some(c) => Some(c),
                    None => rx.try_recv().ok(),
                };
                let Some(cmd) = next else {
                    break;
                };
                if let EngineCmd::Shutdown { reply } = cmd {
                    shutdown_reply = Some(reply);
                    break;
                }
                let extra = cmd_payload_bytes(&cmd);
                if !raw_batch.is_empty() && batch_payload_bytes + extra > MAX_BATCH_PAYLOAD_BYTES {
                    deferred.push_back(cmd);
                    break;
                }
                batch_payload_bytes += extra;
                raw_batch.push(cmd);
            }
        }

        // Round-robin interleave protocol calls across accounts so one account cannot starve others.
        let ordered = interleave_fair(raw_batch);

        let ts = now_ms();
        let mut batch_disk_ops: Vec<DiskOp> = Vec::new();
        let mut batch_cut_off = CutOff::default();
        let mut batch_news: Vec<NewsNotice> = Vec::new();
        let mut replies: Vec<PendingBatchReply> = Vec::with_capacity(ordered.len());
        let mut error_senders: Vec<Box<dyn FnOnce(String) + Send>> = Vec::new();
        let mut conn_events: Vec<ConnEvent> = Vec::new();

        for cmd in ordered {
            match cmd {
                EngineCmd::Protocol {
                    caller,
                    peer_addr,
                    request,
                    wire_in_bytes,
                    fair_key: _,
                    reply,
                } => {
                    let (out, ops, cut_off, news, event_opt, acct_delta) =
                        exec_protocol(&mut shelf, caller, peer_addr, *request, wire_in_bytes, ts);
                    batch_disk_ops.extend(ops);
                    batch_cut_off.add(cut_off);
                    if let Some(n) = news {
                        batch_news.push(n);
                    }
                    if let Some(ev) = event_opt {
                        conn_events.push(ev);
                    }
                    if let Some((acct, delta)) = acct_delta {
                        connlog.record_account_delta(ts, acct, &delta);
                    }
                    // Keep an error fallback closure only if needed; wrap reply in Arc<Mutex<Option>>
                    // or handle cleanly via a small enum.
                    let slot = Arc::new(std::sync::Mutex::new(Some(reply)));
                    let slot_err = Arc::clone(&slot);
                    replies.push(PendingBatchReply {
                        send: Box::new(move || {
                            if let Some(tx) = slot.lock().unwrap().take() {
                                let _ = tx.send(Ok(out));
                            }
                        }),
                    });
                    error_senders.push(Box::new(move |msg: String| {
                        if let Some(tx) = slot_err.lock().unwrap().take() {
                            let _ = tx.send(Err(msg));
                        }
                    }));
                }
                EngineCmd::AddAccount {
                    key,
                    contact,
                    limits,
                    reply,
                } => match shelf.add_account(key, contact, limits, ts) {
                    Ok(ops) => {
                        batch_disk_ops.extend(ops);
                        let slot = Arc::new(std::sync::Mutex::new(Some(reply)));
                        let slot_err = Arc::clone(&slot);
                        replies.push(PendingBatchReply {
                            send: Box::new(move || {
                                if let Some(tx) = slot.lock().unwrap().take() {
                                    let _ = tx.send(Ok(()));
                                }
                            }),
                        });
                        error_senders.push(Box::new(move |_| {
                            if let Some(tx) = slot_err.lock().unwrap().take() {
                                let _ = tx.send(Err(AccountError::InvalidLimits));
                            }
                        }));
                    }
                    Err(e) => {
                        replies.push(PendingBatchReply {
                            send: Box::new(move || {
                                let _ = reply.send(Err(e));
                            }),
                        });
                    }
                },
                EngineCmd::ListAccounts { reply } => {
                    let list = shelf.list_accounts();
                    replies.push(PendingBatchReply {
                        send: Box::new(move || {
                            let _ = reply.send(list);
                        }),
                    });
                }
                EngineCmd::AccountSummary { key, reply } => {
                    let summary = shelf.account_summary(key);
                    replies.push(PendingBatchReply {
                        send: Box::new(move || {
                            let _ = reply.send(summary);
                        }),
                    });
                }
                EngineCmd::SetAccountLimits { key, limits, reply } => {
                    match shelf.set_account_limits(key, limits, ts) {
                        Ok(res) => {
                            batch_disk_ops.extend(res.disk_ops);
                            batch_cut_off.add(res.cut_off);
                            let slot = Arc::new(std::sync::Mutex::new(Some(reply)));
                            let slot_err = Arc::clone(&slot);
                            replies.push(PendingBatchReply {
                                send: Box::new(move || {
                                    if let Some(tx) = slot.lock().unwrap().take() {
                                        let _ = tx.send(Ok(()));
                                    }
                                }),
                            });
                            error_senders.push(Box::new(move |_| {
                                if let Some(tx) = slot_err.lock().unwrap().take() {
                                    let _ = tx.send(Err(AccountError::InvalidLimits));
                                }
                            }));
                        }
                        Err(e) => {
                            replies.push(PendingBatchReply {
                                send: Box::new(move || {
                                    let _ = reply.send(Err(e));
                                }),
                            });
                        }
                    }
                }
                EngineCmd::RemoveAccount { key, reply } => match shelf.remove_account(key) {
                    Ok(res) => {
                        batch_disk_ops.extend(res.disk_ops);
                        batch_cut_off.add(res.cut_off);
                        let slot = Arc::new(std::sync::Mutex::new(Some(reply)));
                        let slot_err = Arc::clone(&slot);
                        replies.push(PendingBatchReply {
                            send: Box::new(move || {
                                if let Some(tx) = slot.lock().unwrap().take() {
                                    let _ = tx.send(Ok(()));
                                }
                            }),
                        });
                        error_senders.push(Box::new(move |_| {
                            if let Some(tx) = slot_err.lock().unwrap().take() {
                                let _ = tx.send(Err(AccountError::NotFound));
                            }
                        }));
                    }
                    Err(e) => {
                        replies.push(PendingBatchReply {
                            send: Box::new(move || {
                                let _ = reply.send(Err(e));
                            }),
                        });
                    }
                },
                EngineCmd::RecordConnEvent { event } => {
                    conn_events.push(event);
                }
                EngineCmd::RecordRateLimited { account } => {
                    connlog.record_account_delta(
                        ts,
                        account,
                        &DailyAccountCounters {
                            rate_limited: 1,
                            ..Default::default()
                        },
                    );
                }
                EngineCmd::RecordAccountDelta { account, delta } => {
                    connlog.record_account_delta(ts, account, &delta);
                }
                EngineCmd::Maintenance {
                    now_ms_override,
                    reply,
                } => {
                    let effective_now = now_ms_override.unwrap_or(ts);
                    let exp = shelf.expire(effective_now);
                    batch_disk_ops.extend(exp.disk_ops);
                    batch_cut_off.add(exp.cut_off);
                    let prune_res = connlog
                        .prune(effective_now)
                        .map_err(|e| format!("connlog prune failed: {e}"));
                    replies.push(PendingBatchReply {
                        send: Box::new(move || {
                            let _ = reply.send(prune_res);
                        }),
                    });
                }
                EngineCmd::Stats { reply } => {
                    let stats = EngineStats {
                        total_commits: disk.total_commits(),
                        total_ops_committed: disk.total_ops_committed(),
                        total_pieces: shelf.total_pieces(),
                        total_bytes_used: shelf.total_bytes_used(),
                        total_active_spaces: shelf.total_active_spaces(),
                        oldest_piece_ms: shelf.oldest_piece_ms(),
                        account_count: shelf.list_accounts().len(),
                    };
                    replies.push(PendingBatchReply {
                        send: Box::new(move || {
                            let _ = reply.send(stats);
                        }),
                    });
                }
                EngineCmd::Shutdown { reply } => {
                    shutdown_reply = Some(reply);
                }
            }
        }

        batch_disk_ops.extend(shelf.tidy(MAX_BATCH_LEFTOVERS));

        // COMMIT POINT: commit all DiskOps of the entire batch in ONE durable fdb transaction
        // BEFORE sending a single `Ok`, `News`, or key eviction!
        let commit_result = disk.commit_ops(&batch_disk_ops);

        match commit_result {
            Ok(_) => {
                // Update committed read view right after durable commit.
                if !batch_disk_ops.is_empty()
                    && let Ok(mut guard) = bindings.write()
                {
                    guard.apply_disk_ops(&batch_disk_ops);
                }

                // Append connection-log events to the separate connlog directory (never mailbox/).
                for ev in &conn_events {
                    let _ = connlog.record_event(ev);
                }

                // Now it is safe to reply to every caller in the batch!
                for r in replies {
                    (r.send)();
                }

                // Everything that others notice comes AFTER the durable commit. Who was cut off comes
                // before the news: a device can be back on the list already, and would take a piece
                // behind a gap for the next one.
                if !batch_cut_off.is_empty() {
                    sink.on_cut_off(&batch_cut_off);
                }
                for notice in batch_news {
                    sink.on_news(notice);
                }

                // Also while there is always somebody who waits, or the files would only grow.
                let cleaned = disk.clean_step();
                // Periodically checkpoint fdb to bound WAL recovery time.
                let checkpointed = disk.maybe_checkpoint(checkpoint_every_commits).map(|_| ());
                for err in [cleaned, checkpointed].into_iter().filter_map(Result::err) {
                    eprintln!("frt-server: cleaning the mailbox failed: {err}");
                }
                if disk.must_reopen() {
                    notice.give("the mailbox can no longer be written".into());
                    return;
                }
            }
            Err(err) => {
                let msg = format!("durable commit failed: {err}");
                eprintln!("frt-server: {msg}");
                // The shelf has what was not saved. With it, the next call would get `Ok` for a
                // piece that is not on disk. So the server goes on only with what it reads again,
                // and only if it can still write.
                let reloaded = match disk.must_reopen() {
                    true => Err("it has to be opened again".to_owned()),
                    false => load(&disk, policy).map_err(|err| err.to_string()),
                };
                match reloaded {
                    Ok((saved, rebuilt)) => {
                        shelf = saved;
                        *bindings.write().unwrap() = rebuilt;
                        sink.on_disconnect_all();
                    }
                    Err(reason) => notice.give(format!("{msg}, and {reason}")),
                }
                for send_err in error_senders {
                    send_err(msg.clone());
                }
                if notice.0.get().is_some() {
                    return;
                }
            }
        }

        if let Some(reply) = shutdown_reply {
            let _ = connlog.flush_daily();
            let _ = connlog.prune(now_ms());
            let _ = disk.checkpoint();
            let _ = reply.send(());
            break;
        }
    }
}

fn cmd_payload_bytes(cmd: &EngineCmd) -> usize {
    match cmd {
        EngineCmd::Protocol { request, .. } => match &**request {
            Request::Put(put) => put.bytes.len(),
            _ => 0,
        },
        _ => 0,
    }
}

/// Round-robin interleave protocol calls across distinct accounts within a drained batch so one
/// account's burst cannot sit ahead of another account's calls.
fn interleave_fair(batch: Vec<EngineCmd>) -> Vec<EngineCmd> {
    if batch.len() <= 2 {
        return batch;
    }
    let mut non_proto = Vec::new();
    let mut by_acct: BTreeMap<Option<AccountKey>, VecDeque<EngineCmd>> = BTreeMap::new();
    for cmd in batch {
        match &cmd {
            EngineCmd::Protocol { fair_key, .. } => {
                by_acct.entry(*fair_key).or_default().push_back(cmd);
            }
            _ => non_proto.push(cmd),
        }
    }
    let mut out =
        Vec::with_capacity(non_proto.len() + by_acct.values().map(VecDeque::len).sum::<usize>());
    out.extend(non_proto);
    while !by_acct.is_empty() {
        let keys: Vec<Option<AccountKey>> = by_acct.keys().copied().collect();
        for k in keys {
            if let Some(q) = by_acct.get_mut(&k)
                && let Some(cmd) = q.pop_front()
            {
                out.push(cmd);
            }
            if by_acct.get(&k).is_some_and(VecDeque::is_empty) {
                by_acct.remove(&k);
            }
        }
    }
    out
}

/// What a call gets once the batch is committed.
pub enum Answer {
    Ready(CallOutput),
    /// The contents are still on disk, so that nobody has to hold them in memory before it is known
    /// how large they are.
    Get {
        found: Found,
        account: Option<(AccountKey, AccountOrigin)>,
    },
}

impl Answer {
    /// Whose contents this has, and how many bytes.
    pub fn contents(&self) -> Option<(AccountKey, AccountOrigin, u64)> {
        match self {
            Self::Get {
                found,
                account: Some((account, origin)),
            } if found.size() > 0 => Some((*account, *origin, found.size())),
            _ => None,
        }
    }
}

#[allow(clippy::type_complexity)]
fn exec_protocol(
    shelf: &mut Shelf,
    caller: ConnectionKey,
    peer_addr: SocketAddr,
    request: Request,
    wire_in_bytes: u64,
    ts: u64,
) -> (
    Answer,
    Vec<DiskOp>,
    CutOff,
    Option<NewsNotice>,
    Option<ConnEvent>,
    Option<(AccountKey, DailyAccountCounters)>,
) {
    match request {
        Request::CreateAccount(req) => {
            let acct_key = req.account_key;
            let res = shelf.create_account(req, peer_addr.ip(), ts);
            let event = Some(ConnEvent {
                ts_ms: ts,
                kind: ConnEventKind::CreateAccount,
                peer_addr,
                conn_key: Some(caller),
                account: Some(acct_key),
                detail: format!("{:?}", res.outcome),
            });
            let out = CallOutput {
                response: Response::CreateAccount(res.outcome),
                account: None,
                outbound_bytes: 0,
            };
            (
                Answer::Ready(out),
                res.disk_ops,
                res.cut_off,
                None,
                event,
                None,
            )
        }
        Request::Register(list) => {
            let acct_key = list.account;
            let origin = shelf.account_origin(acct_key);
            let res = shelf.register(list, ts);
            let event = Some(ConnEvent {
                ts_ms: ts,
                kind: ConnEventKind::Register,
                peer_addr,
                conn_key: Some(caller),
                account: Some(acct_key),
                detail: format!("{:?}", res.outcome),
            });
            let delta = origin.map(|_| {
                let mut d = DailyAccountCounters {
                    requests: 1,
                    bytes_in: wire_in_bytes,
                    ..Default::default()
                };
                if res.outcome != frt_box::RegisterOutcome::Ok {
                    d.refused = 1;
                }
                (acct_key, d)
            });
            let out = CallOutput {
                response: Response::Register(res.outcome),
                account: origin.map(|o| (acct_key, o)),
                outbound_bytes: 0,
            };
            (
                Answer::Ready(out),
                res.disk_ops,
                res.cut_off,
                None,
                event,
                delta,
            )
        }
        Request::Hello(req) => {
            let auth = shelf
                .authorize_tag(caller, req.tag)
                .and_then(|a| shelf.account_origin(a).map(|o| (a, o)));
            let res = shelf.hello(caller, req, peer_addr, ts);
            let delta = auth.map(|(a, _)| {
                (
                    a,
                    DailyAccountCounters {
                        requests: 1,
                        bytes_in: wire_in_bytes,
                        ..Default::default()
                    },
                )
            });
            let out = CallOutput {
                response: Response::Hello(res.outcome),
                account: auth,
                outbound_bytes: 0,
            };
            (
                Answer::Ready(out),
                res.disk_ops,
                res.cut_off,
                None,
                None,
                delta,
            )
        }
        Request::List(req) => {
            let auth = shelf
                .authorize_tag(caller, req.tag)
                .and_then(|a| shelf.account_origin(a).map(|o| (a, o)));
            let res = shelf.list(caller, req, ts);
            let delta = auth.map(|(a, _)| {
                (
                    a,
                    DailyAccountCounters {
                        requests: 1,
                        bytes_in: wire_in_bytes,
                        ..Default::default()
                    },
                )
            });
            let out = CallOutput {
                response: Response::List(res.outcome),
                account: auth,
                outbound_bytes: 0,
            };
            (
                Answer::Ready(out),
                res.disk_ops,
                res.cut_off,
                None,
                None,
                delta,
            )
        }
        Request::Put(req) => {
            let auth = shelf
                .authorize_tag(caller, req.tag)
                .and_then(|a| shelf.account_origin(a).map(|o| (a, o)));
            let res = shelf.put(caller, req, ts);
            let delta = auth.map(|(a, _)| {
                let mut d = DailyAccountCounters {
                    requests: 1,
                    puts: 1,
                    bytes_in: wire_in_bytes,
                    ..Default::default()
                };
                match res.outcome {
                    PutOutcome::Ok => {}
                    PutOutcome::RateLimited => d.rate_limited = 1,
                    _ => d.refused = 1,
                }
                (a, d)
            });
            let out = CallOutput {
                response: Response::Put(res.outcome),
                account: auth,
                outbound_bytes: 0,
            };
            (
                Answer::Ready(out),
                res.disk_ops,
                res.cut_off,
                res.notify,
                None,
                delta,
            )
        }
        Request::Get(req) => {
            let auth = shelf
                .authorize_tag(caller, req.tag)
                .and_then(|a| shelf.account_origin(a).map(|o| (a, o)));
            let res = shelf.get(caller, req, ts);
            let outbound_bytes = res.outcome.size();
            let delta = auth.map(|(a, _)| {
                (
                    a,
                    DailyAccountCounters {
                        requests: 1,
                        gets: 1,
                        bytes_in: wire_in_bytes,
                        bytes_out: outbound_bytes,
                        ..Default::default()
                    },
                )
            });
            let out = Answer::Get {
                found: res.outcome,
                account: auth,
            };
            (out, res.disk_ops, res.cut_off, None, None, delta)
        }
        Request::Done(req) => {
            let auth = shelf
                .authorize_tag(caller, req.tag)
                .and_then(|a| shelf.account_origin(a).map(|o| (a, o)));
            let res = shelf.done(caller, req, ts);
            let delta = auth.map(|(a, _)| {
                (
                    a,
                    DailyAccountCounters {
                        requests: 1,
                        bytes_in: wire_in_bytes,
                        ..Default::default()
                    },
                )
            });
            let out = CallOutput {
                response: Response::Done(res.outcome),
                account: auth,
                outbound_bytes: 0,
            };
            (
                Answer::Ready(out),
                res.disk_ops,
                res.cut_off,
                None,
                None,
                delta,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;

    use frt_box::{
        AccountSecret, ConnectionSecret, PutRequest, RegisterOutcome, SpaceList, StreamId,
    };

    use super::*;
    use crate::disk::Faults;

    struct Server {
        dir: PathBuf,
        faults: Arc<Faults>,
        handle: ShelfEngineHandle,
    }

    const TAG: SpaceTag = SpaceTag([1; 32]);

    fn key(seed: u8) -> ConnectionKey {
        ConnectionSecret::from_seed([seed; 32]).public()
    }

    fn start(dir: PathBuf) -> Server {
        let disk = MailboxDisk::open(&dir.join("mailbox")).unwrap();
        let log = ConnLog::open(&dir.join("connlog"), 1_000_000).unwrap();
        let faults = Arc::clone(&disk.faults);
        let policy = RegistrationPolicy::default();
        let handle = ShelfEngineHandle::start(disk, log, policy, 16, Arc::new(NoopSink)).unwrap();
        Server {
            dir,
            faults,
            handle,
        }
    }

    /// Ana and Bob have a space.
    async fn new_server(name: &str) -> Server {
        let id = std::process::id();
        let dir = PathBuf::from(format!("/var/tmp/frt-srv-engine-{name}-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let server = start(dir);
        let account = AccountSecret::from_seed([9; 32]);
        let limits = AccountLimits::default();
        let added = (server.handle.engine).add_account(account.public(), None, limits);
        added.await.unwrap();
        let list = SpaceList::sign(&account, TAG, 1, vec![key(1), key(2)], None).unwrap();
        let answer = server.call(Request::Register(list)).await;
        assert_eq!(answer, Ok(Response::Register(RegisterOutcome::Ok)));
        server
    }

    impl Server {
        async fn call(&self, request: Request) -> Result<Response, String> {
            let address = "127.0.0.1:1".parse().unwrap();
            let call = (self.handle.engine).call(key(1), address, request, 100, None);
            call.await.map(|output| output.response)
        }

        async fn put(&self) -> Result<Response, String> {
            self.call(Request::Put(PutRequest {
                tag: TAG,
                stream: StreamRef::numbered(StreamId::derive(TAG, "log", &[])),
                number: 1,
                bytes: vec![7; 100],
            }))
            .await
        }

        async fn restart(self) -> Self {
            self.handle.shutdown().await;
            start(self.dir)
        }

        async fn pieces(&self) -> usize {
            self.handle.engine.stats().await.unwrap().total_pieces
        }

        async fn remove(self) {
            self.handle.shutdown().await;
            let _ = std::fs::remove_dir_all(self.dir);
        }
    }

    const OK: Result<Response, String> = Ok(Response::Put(PutOutcome::Ok));

    #[tokio::test]
    async fn a_piece_that_was_not_saved_gets_no_ok() {
        let server = new_server("again").await;
        server.faults.commits.store(1, Ordering::Relaxed);
        assert!(server.put().await.is_err());
        assert_eq!(server.pieces().await, 0);
        assert_eq!(server.handle.engine.failure(), None);
        assert_eq!(server.put().await, OK);
        let server = server.restart().await;
        assert_eq!(server.pieces().await, 1);
        server.remove().await;
    }

    #[tokio::test]
    async fn a_server_that_cannot_read_or_write_any_more_ends() {
        for (name, loads, must_reopen) in [("read", 1, 0), ("write", 0, 1)] {
            let server = new_server(name).await;
            server.faults.loads.store(loads, Ordering::Relaxed);
            server
                .faults
                .must_reopen
                .store(must_reopen, Ordering::Relaxed);
            server.faults.commits.store(1, Ordering::Relaxed);
            assert!(server.put().await.is_err());
            assert!(server.handle.engine.failure().is_some(), "{name}");
            // The same piece again, and something that needs no writer.
            assert!(server.put().await.is_err(), "{name}");
            let list = frt_box::ListRequest {
                tag: TAG,
                have: vec![],
            };
            assert!(server.call(Request::List(list)).await.is_err(), "{name}");

            let server = server.restart().await;
            assert_eq!(server.pieces().await, 0, "{name}");
            assert_eq!(server.put().await, OK, "{name}");
            server.remove().await;
        }
    }
}
