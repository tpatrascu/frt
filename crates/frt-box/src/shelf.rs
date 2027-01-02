//! Pure mailbox shelf state machine: no clock, no disk I/O, no network.
//!
//! Every operation takes explicit inputs (caller identity, request, and `now_ms`) and returns an
//! answer together with the exact [`DiskOp`] mutations to persist before replying, plus any
//! devices that were cut off or a piece to tell the others about.
//!
//! Each stored piece has a position in its tag. A device confirms with one number that it has
//! everything up to there, and a piece goes when everybody who needs it has confirmed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use crate::account::{
    AccountError, AccountLimits, AccountOrigin, AccountRecord, CurrentSigner, RegistrationPolicy,
    SpaceList, validate_contact, validate_ed25519_public,
};
use crate::feed::NewsItem;
use crate::message::{
    CreateAccountOutcome, CreateAccountRequest, DoneOutcome, DoneRequest, GetOutcome, GetRequest,
    HelloOutcome, HelloRequest, ListOutcome, ListRequest, Piece, PutOutcome, PutRequest,
    RegisterOutcome, StreamRange,
};
use crate::{
    AccountKey, ConnectionKey, HOUR_MS, MAX_CHAINS, MAX_GET_BYTES, MAX_GET_PIECES,
    MAX_MESSAGE_BYTES, MAX_NEWS_PIECE_BYTES, MAX_RETENTION_MS, MAX_SUPERSEDED_PER_SPACE,
    MAX_VARIANTS_PER_NUMBER, SpaceTag, StreamKind, StreamRef,
};

/// Maximum per-IP signup buckets tracked simultaneously in memory.
const MAX_IP_SIGNUP_BUCKETS: usize = 65_536;

/// Persistent record of one space tag (active, superseded, or retired).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceRecord {
    pub space_id: u64,
    pub account: AccountKey,
    /// The first key that could sign its lists, if it was not the account itself.
    pub chain: Option<AccountKey>,
    /// The place in that chain of the key that has signed the last list, 0 for the account. A list of
    /// a later key is always newer, whatever its number says.
    pub signer_place: u32,
    pub tag: SpaceTag,
    pub list_number: u64,
    /// When the server has first heard of this name.
    pub began_ms: u64,
    pub keys: Vec<ConnectionKey>,
    pub replaced_by: Option<SpaceTag>,
    pub expires_at_ms: Option<u64>,
    pub retired: bool,
}

/// Persistent record of one stored piece variant, without its contents. Only the disk has those: an
/// account may store far more than fits into memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PieceRecord {
    pub tag: SpaceTag,
    pub stream: StreamRef,
    pub number: u64,
    pub sender: ConnectionKey,
    /// In bytes, never 0.
    pub size: u32,
    /// BLAKE3 of the contents. Tells whether a piece that comes again is the same.
    pub hash: [u8; 32],
    pub stored_at_ms: u64,
    /// Counts over all accounts, so it never leaves the server.
    pub insert_seq: u64,
    /// Counts the pieces of this tag, from 1.
    pub position: u64,
}

/// The answer to a [`Shelf::get`], still without the contents of the pieces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Unknown,
    Pieces(Vec<PieceRecord>),
}

impl Found {
    /// How many bytes the contents have.
    pub fn size(&self) -> u64 {
        match self {
            Self::Unknown => 0,
            Self::Pieces(pieces) => pieces.iter().map(|piece| u64::from(piece.size)).sum(),
        }
    }

    /// Get the contents of each piece. `None` leaves out one that was deleted meanwhile.
    pub fn read<E>(
        self,
        mut read: impl FnMut(&PieceRecord) -> Result<Option<Vec<u8>>, E>,
    ) -> Result<GetOutcome, E> {
        let Self::Pieces(found) = self else {
            return Ok(GetOutcome::Unknown);
        };
        let mut pieces = Vec::with_capacity(found.len());
        for piece in found {
            let number = piece.number;
            pieces.extend(read(&piece)?.map(|bytes| Piece { number, bytes }));
        }
        Ok(GetOutcome::Pieces(pieces))
    }
}

/// The contents of all pieces, for tests and simulators that have no disk.
#[derive(Debug, Default, Clone)]
pub struct Contents(BTreeMap<PieceId, Vec<u8>>);

impl Contents {
    pub fn apply(&mut self, ops: &[DiskOp]) {
        for op in ops {
            match op {
                DiskOp::PutPiece(piece, bytes) => {
                    self.0.insert(piece.id(), bytes.clone());
                }
                &DiskOp::DeletePiece {
                    tag,
                    stream,
                    number,
                    sender,
                } => {
                    self.0.remove(&PieceId {
                        tag,
                        stream,
                        number,
                        sender,
                    });
                }
                _ => {}
            }
        }
    }

    /// # Panics
    ///
    /// If the contents of a piece are missing or are not the ones that were stored.
    pub fn read(&self, found: Found) -> GetOutcome {
        let read = found.read(|piece| {
            let bytes = &self.0[&piece.id()];
            assert_eq!(*blake3::hash(bytes).as_bytes(), piece.hash);
            Ok::<_, std::convert::Infallible>(Some(bytes.clone()))
        });
        read.unwrap_or_else(|never| match never {})
    }
}

/// Persistent record of how far one device has confirmed a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoneRecord {
    pub tag: SpaceTag,
    pub device: ConnectionKey,
    pub position: u64,
}

/// Persistent mutation emitted by [`Shelf`] to be committed atomically by `disk.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskOp {
    PutAccount(AccountRecord),
    DeleteAccount(AccountKey),
    PutSpace(SpaceRecord),
    DeleteSpace(SpaceTag),
    /// With its contents.
    PutPiece(PieceRecord, Vec<u8>),
    DeletePiece {
        tag: SpaceTag,
        stream: StreamRef,
        number: u64,
        sender: ConnectionKey,
    },
    PutDone(DoneRecord),
    DeleteDone {
        tag: SpaceTag,
        device: ConnectionKey,
    },
}

/// Who has lost something, and has to notice it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CutOff {
    /// Devices that are in no space any more. Their connections have to end.
    pub devices: Vec<ConnectionKey>,
    /// Devices that were taken off the newest list of a space and are still in another one. If such a
    /// device comes back to this list later, nobody has told it about the pieces in between. So its
    /// news of this tag have to end, and it begins with a `List` again.
    ///
    /// Its connection stays. Any account can put any device on a list of its own, and take it off
    /// again, which must not disturb the spaces of others.
    pub news: Vec<(ConnectionKey, SpaceTag)>,
}

impl CutOff {
    pub fn is_empty(&self) -> bool {
        self.devices.is_empty() && self.news.is_empty()
    }

    pub fn add(&mut self, other: Self) {
        self.devices.extend(other.devices);
        self.news.extend(other.news);
    }
}

/// Standard return value for shelf calls that may expire data or transition superseded tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallResult<T> {
    pub outcome: T,
    pub disk_ops: Vec<DiskOp>,
    pub cut_off: CutOff,
}

/// Return value for [`Shelf::register`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterResult {
    pub outcome: RegisterOutcome,
    pub disk_ops: Vec<DiskOp>,
    pub cut_off: CutOff,
}

/// A new piece, and who has to be told once it is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsNotice {
    pub item: Arc<NewsItem>,
    /// With the sender, who has to know the position of the own piece.
    pub recipients: Vec<ConnectionKey>,
}

/// Return value for [`Shelf::put`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutResult {
    pub outcome: PutOutcome,
    pub disk_ops: Vec<DiskOp>,
    pub cut_off: CutOff,
    pub notify: Option<NewsNotice>,
}

/// Read-only summary of an account's current usage (for CLI `account list` / `remove`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub key: AccountKey,
    pub contact: Option<String>,
    pub limits: AccountLimits,
    pub origin: AccountOrigin,
    pub created_at_ms: u64,
    pub active_spaces: u32,
    pub bytes_used: u64,
    pub numbered_bytes: u64,
    pub protected_bytes: u64,
}

/// Errors when reconstructing a [`Shelf`] from persisted records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfLoadError {
    DuplicateAccount,
    DuplicateSpaceTag,
    UnknownAccount,
    UnknownSpaceTag,
    DuplicatePiece,
    DuplicatePosition,
    InvalidRecord,
}

impl fmt::Display for ShelfLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed to load mailbox shelf: {self:?}")
    }
}

impl std::error::Error for ShelfLoadError {}

/// Exact integer token bucket with refill measured per hour (`HOUR_MS` scaling, zero rounding loss).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HourlyBucket {
    scaled_tokens: u128,
    limit_per_hour: u64,
    last_ms: u64,
}

impl HourlyBucket {
    fn new(limit_per_hour: u64, now_ms: u64) -> Self {
        let capacity = Self::capacity_for(limit_per_hour);
        Self {
            scaled_tokens: capacity,
            limit_per_hour,
            last_ms: now_ms,
        }
    }

    fn capacity_for(limit_per_hour: u64) -> u128 {
        u128::from(limit_per_hour) * u128::from(HOUR_MS)
    }

    fn refill(&mut self, limit_per_hour: u64, now_ms: u64) {
        let capacity = Self::capacity_for(limit_per_hour);
        if self.limit_per_hour != limit_per_hour {
            self.limit_per_hour = limit_per_hour;
            self.scaled_tokens = self.scaled_tokens.min(capacity);
        }
        if now_ms > self.last_ms {
            let elapsed = u128::from(now_ms - self.last_ms);
            let added = elapsed.saturating_mul(u128::from(limit_per_hour));
            self.scaled_tokens = self.scaled_tokens.saturating_add(added).min(capacity);
            self.last_ms = now_ms;
        }
    }

    fn can_take(&mut self, amount: u64, limit_per_hour: u64, now_ms: u64) -> bool {
        self.refill(limit_per_hour, now_ms);
        let cost = u128::from(amount).saturating_mul(u128::from(HOUR_MS));
        self.scaled_tokens >= cost
    }

    fn take(&mut self, amount: u64, limit_per_hour: u64, now_ms: u64) {
        self.refill(limit_per_hour, now_ms);
        let cost = u128::from(amount).saturating_mul(u128::from(HOUR_MS));
        self.scaled_tokens = self.scaled_tokens.saturating_sub(cost);
    }

    fn is_full(&mut self, limit_per_hour: u64, now_ms: u64) -> bool {
        self.refill(limit_per_hour, now_ms);
        self.scaled_tokens >= Self::capacity_for(limit_per_hour)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DeviceUploadBuckets {
    pieces: HourlyBucket,
    bytes: HourlyBucket,
}

impl DeviceUploadBuckets {
    fn new(limits: AccountLimits, now_ms: u64) -> Self {
        Self {
            pieces: HourlyBucket::new(u64::from(limits.max_pieces_per_device_hour), now_ms),
            bytes: HourlyBucket::new(limits.max_bytes_per_device_hour, now_ms),
        }
    }

    fn can_take(&mut self, piece_bytes: u64, limits: AccountLimits, now_ms: u64) -> bool {
        self.pieces
            .can_take(1, u64::from(limits.max_pieces_per_device_hour), now_ms)
            && self
                .bytes
                .can_take(piece_bytes, limits.max_bytes_per_device_hour, now_ms)
    }

    fn take(&mut self, piece_bytes: u64, limits: AccountLimits, now_ms: u64) {
        self.pieces
            .take(1, u64::from(limits.max_pieces_per_device_hour), now_ms);
        self.bytes
            .take(piece_bytes, limits.max_bytes_per_device_hour, now_ms);
    }
}

/// Normalized IP bucket key: full `/32` for IPv4, `/64` network prefix for IPv6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum IpBucketKey {
    V4([u8; 4]),
    V6Prefix([u8; 8]),
}

impl From<IpAddr> for IpBucketKey {
    fn from(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => IpBucketKey::V4(v4.octets()),
            IpAddr::V6(v6) => {
                let octets = v6.octets();
                let mut prefix = [0u8; 8];
                prefix.copy_from_slice(&octets[..8]);
                IpBucketKey::V6Prefix(prefix)
            }
        }
    }
}

impl PieceRecord {
    fn id(&self) -> PieceId {
        PieceId {
            tag: self.tag,
            stream: self.stream,
            number: self.number,
            sender: self.sender,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PieceId {
    tag: SpaceTag,
    stream: StreamRef,
    number: u64,
    sender: ConnectionKey,
}

#[derive(Debug, Clone)]
struct Variant {
    sender: ConnectionKey,
    size: u32,
    hash: [u8; 32],
    stored_at_ms: u64,
    insert_seq: u64,
    position: u64,
}

impl Variant {
    fn record(&self, tag: SpaceTag, stream: StreamRef, number: u64) -> PieceRecord {
        PieceRecord {
            tag,
            stream,
            number,
            sender: self.sender,
            size: self.size,
            hash: self.hash,
            stored_at_ms: self.stored_at_ms,
            insert_seq: self.insert_seq,
            position: self.position,
        }
    }
}

#[derive(Debug, Default, Clone)]
struct StreamEntry {
    /// Piece number -> variants sorted by `sender` (at most `MAX_VARIANTS_PER_NUMBER`).
    pieces: BTreeMap<u64, Vec<Variant>>,
    /// How many of them each device has brought.
    senders: BTreeMap<ConnectionKey, u32>,
}

/// What one device has brought to a space and is still there.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Share {
    /// The streams with a piece of it.
    streams: u32,
    /// In streams that are never evicted.
    protected_bytes: u64,
}

/// One piece that comes or goes, for the counters of its space and its account.
struct Counted {
    pid: PieceId,
    size: u64,
    stored_at_ms: u64,
    insert_seq: u64,
    /// No other piece is in its stream.
    is_only: bool,
    /// Its sender has no other piece there.
    is_only_of_sender: bool,
}

/// The most streams that one device may bring to a space. Enough for the home of a large one, which
/// brings a few for each member. Without a limit, a single member could take all of them, and the
/// others would get no keys any more.
fn most_streams_of_one(limits: &AccountLimits) -> u32 {
    (limits.max_streams_per_space / 2).max(1)
}

/// Streams for single devices may use all. They carry the keys.
fn most_streams_for_all(limits: &AccountLimits) -> u32 {
    limits.max_streams_per_space - limits.max_streams_per_space / 4
}

/// The most bytes that one device may have in streams that are never evicted. There is enough left
/// for the others, and for numbered pieces.
fn most_protected_bytes_of_one(limit: u64) -> u64 {
    limit / 4
}

#[derive(Debug, Clone)]
struct TagEntry {
    space_id: u64,
    account: AccountKey,
    /// See [`SpaceRecord::chain`].
    chain: Option<AccountKey>,
    signer_place: u32,
    tag: SpaceTag,
    list_number: u64,
    began_ms: u64,
    keys: BTreeSet<ConnectionKey>,
    replaced_by: Option<SpaceTag>,
    expires_at_ms: Option<u64>,
    retired: bool,
    streams: BTreeMap<StreamRef, StreamEntry>,
    /// The position of the newest piece there ever was. After a start of the server it is only as
    /// high as the pieces and the confirmations that are left. That is enough: no connection
    /// survives a start, and nobody has confirmed more.
    newest: u64,
    /// How far each device has confirmed. Only devices on the list, and nobody with 0.
    done: BTreeMap<ConnectionKey, u64>,
    /// Pieces that wait for all devices, by position.
    for_all: BTreeMap<u64, PieceId>,
    /// Pieces that wait for one device.
    for_one: BTreeMap<(ConnectionKey, u64), PieceId>,
}

impl TagEntry {
    fn is_same_space(&self, list: &SpaceList) -> bool {
        self.account == list.account && self.chain == list.signers.first().map(|first| first.key)
    }

    fn is_older_than(&self, list: &SpaceList) -> bool {
        (list.signers.len() as u32, list.number) > (self.signer_place, self.list_number)
    }

    /// Up to where every device on the list has confirmed.
    fn done_by_all(&self) -> u64 {
        if self.done.len() < self.keys.len() {
            return 0;
        }
        self.done.values().copied().min().unwrap_or(0)
    }

    /// The first pieces that nobody waits for any more: those for `device`, or those for all.
    fn leftovers(&self, device: Option<ConnectionKey>, most: usize) -> Vec<PieceId> {
        match device {
            None => {
                let end = if self.retired {
                    u64::MAX
                } else {
                    self.done_by_all()
                };
                let pieces = self.for_all.range(..=end);
                pieces.take(most).map(|(_, &pid)| pid).collect()
            }
            Some(device) => {
                let end = if self.keys.contains(&device) {
                    self.done.get(&device).copied().unwrap_or(0)
                } else {
                    u64::MAX
                };
                let pieces = self.for_one.range((device, 0)..=(device, end));
                pieces.take(most).map(|(_, &pid)| pid).collect()
            }
        }
    }

    /// The devices that single pieces are for.
    fn targets(&self) -> BTreeSet<ConnectionKey> {
        self.for_one.keys().map(|&(device, _)| device).collect()
    }

    fn index(&mut self, position: u64, pid: PieceId) -> bool {
        self.newest = self.newest.max(position);
        match pid.stream.kind {
            StreamKind::ForDevice(target) => self.for_one.insert((target, position), pid).is_none(),
            StreamKind::Numbered | StreamKind::Latest => {
                self.for_all.insert(position, pid).is_none()
            }
        }
    }

    fn to_record(&self) -> SpaceRecord {
        SpaceRecord {
            space_id: self.space_id,
            account: self.account,
            chain: self.chain,
            signer_place: self.signer_place,
            tag: self.tag,
            list_number: self.list_number,
            began_ms: self.began_ms,
            keys: self.keys.iter().copied().collect(),
            replaced_by: self.replaced_by,
            expires_at_ms: self.expires_at_ms,
            retired: self.retired,
        }
    }
}

#[derive(Debug, Clone)]
struct LogicalSpace {
    account: AccountKey,
    head_tag: SpaceTag,
    active: bool,
    /// Unexpired superseded tags ordered oldest-to-newest.
    superseded_tags: Vec<SpaceTag>,
    bytes_used: u64,
    numbered_bytes: u64,
    stream_count: u32,
    /// Of these, the ones that are not for a single device.
    streams_for_all: u32,
    /// Only devices that have something here.
    shares: BTreeMap<ConnectionKey, Share>,
    /// Evictable (`StreamKind::Numbered`) pieces across all tags of this space.
    evict_index: BTreeSet<(u64, u64, PieceId)>,
    device_buckets: BTreeMap<ConnectionKey, DeviceUploadBuckets>,
}

#[derive(Debug, Clone)]
struct AccountEntry {
    record: AccountRecord,
    active_spaces: u32,
    bytes_used: u64,
    numbered_bytes: u64,
    /// The rest, by the device that has brought it.
    protected_by: BTreeMap<ConnectionKey, u64>,
    /// Evictable (`StreamKind::Numbered`) pieces across all spaces of this account.
    evict_index: BTreeSet<(u64, u64, PieceId)>,
}

impl LogicalSpace {
    fn add(&mut self, piece: &Counted) {
        let Counted { pid, size, .. } = *piece;
        let share = self.shares.entry(pid.sender).or_default();
        share.streams += u32::from(piece.is_only_of_sender);
        self.stream_count += u32::from(piece.is_only);
        if pid.stream.kind.recipient().is_none() {
            self.streams_for_all += u32::from(piece.is_only);
        }
        self.bytes_used += size;
        if pid.stream.kind == StreamKind::Numbered {
            self.numbered_bytes += size;
            self.evict_index
                .insert((piece.stored_at_ms, piece.insert_seq, pid));
        } else {
            share.protected_bytes += size;
        }
    }

    fn remove(&mut self, piece: &Counted) {
        let Counted { pid, size, .. } = *piece;
        let share = self.shares.get_mut(&pid.sender).expect("has brought this");
        share.streams -= u32::from(piece.is_only_of_sender);
        self.stream_count -= u32::from(piece.is_only);
        if pid.stream.kind.recipient().is_none() {
            self.streams_for_all -= u32::from(piece.is_only);
        }
        self.bytes_used -= size;
        if pid.stream.kind == StreamKind::Numbered {
            self.numbered_bytes -= size;
            self.evict_index
                .remove(&(piece.stored_at_ms, piece.insert_seq, pid));
        } else {
            share.protected_bytes -= size;
        }
        if *share == Share::default() {
            self.shares.remove(&pid.sender);
        }
    }
}

impl AccountEntry {
    fn add(&mut self, piece: &Counted) {
        let Counted { pid, size, .. } = *piece;
        self.bytes_used += size;
        if pid.stream.kind == StreamKind::Numbered {
            self.numbered_bytes += size;
            self.evict_index
                .insert((piece.stored_at_ms, piece.insert_seq, pid));
        } else {
            *self.protected_by.entry(pid.sender).or_default() += size;
        }
    }

    fn remove(&mut self, piece: &Counted) {
        let Counted { pid, size, .. } = *piece;
        self.bytes_used -= size;
        if pid.stream.kind == StreamKind::Numbered {
            self.numbered_bytes -= size;
            self.evict_index
                .remove(&(piece.stored_at_ms, piece.insert_seq, pid));
            return;
        }
        let of_sender = (self.protected_by.get_mut(&pid.sender)).expect("has brought this");
        *of_sender -= size;
        if *of_sender == 0 {
            self.protected_by.remove(&pid.sender);
        }
    }
}

/// Pure in-memory mailbox shelf enforcing authorization, quotas, eviction, expiry, and limits.
#[derive(Debug, Clone)]
pub struct Shelf {
    policy: RegistrationPolicy,
    next_space_id: u64,
    next_insert_seq: u64,
    accounts: BTreeMap<AccountKey, AccountEntry>,
    open_account_count: u32,
    spaces: BTreeMap<u64, LogicalSpace>,
    tags: BTreeMap<SpaceTag, TagEntry>,
    /// Global `(stored_at_ms, insert_seq, PieceId)` index for 30-day expiry.
    expiry_index: BTreeSet<(u64, u64, PieceId)>,
    /// Global `(expires_at_ms, SpaceTag)` index for superseded tag expiry.
    tag_expiry_index: BTreeSet<(u64, SpaceTag)>,
    /// Where pieces may be that nobody waits for any more: those of a tag for all devices, or those
    /// for one. [`Shelf::tidy`] deletes them.
    leftovers: BTreeSet<(SpaceTag, Option<ConnectionKey>)>,
    /// Reference count of non-retired tags authorizing each connection key.
    key_refcounts: BTreeMap<ConnectionKey, u32>,
    /// Per-IP hourly signup buckets for `CreateAccount`.
    ip_signup_buckets: BTreeMap<IpBucketKey, HourlyBucket>,
}

impl Default for Shelf {
    fn default() -> Self {
        Self::new(RegistrationPolicy::default())
    }
}

impl Shelf {
    pub fn new(policy: RegistrationPolicy) -> Self {
        Self {
            policy,
            next_space_id: 1,
            next_insert_seq: 1,
            accounts: BTreeMap::new(),
            open_account_count: 0,
            spaces: BTreeMap::new(),
            tags: BTreeMap::new(),
            expiry_index: BTreeSet::new(),
            tag_expiry_index: BTreeSet::new(),
            leftovers: BTreeSet::new(),
            key_refcounts: BTreeMap::new(),
            ip_signup_buckets: BTreeMap::new(),
        }
    }

    pub fn policy(&self) -> RegistrationPolicy {
        self.policy
    }

    pub fn set_policy(&mut self, policy: RegistrationPolicy) {
        self.policy = policy;
    }

    /// Reconstruct a [`Shelf`] from persisted `accounts`, `spaces`, `pieces`, and `done` records.
    pub fn from_records(
        policy: RegistrationPolicy,
        accounts: Vec<AccountRecord>,
        spaces: Vec<SpaceRecord>,
        pieces: Vec<PieceRecord>,
        done: Vec<DoneRecord>,
    ) -> Result<Self, ShelfLoadError> {
        let mut shelf = Self::new(policy);

        for rec in accounts {
            if validate_ed25519_public(&rec.key.0).is_err()
                || validate_contact(rec.contact.as_deref()).is_err()
                || rec.limits.validate().is_err()
                || rec.signers.len() > MAX_CHAINS
            {
                return Err(ShelfLoadError::InvalidRecord);
            }
            if shelf.accounts.contains_key(&rec.key) {
                return Err(ShelfLoadError::DuplicateAccount);
            }
            if rec.origin == AccountOrigin::OpenRegistration {
                shelf.open_account_count = shelf
                    .open_account_count
                    .checked_add(1)
                    .ok_or(ShelfLoadError::InvalidRecord)?;
            }
            shelf.accounts.insert(
                rec.key,
                AccountEntry {
                    record: rec,
                    active_spaces: 0,
                    bytes_used: 0,
                    numbered_bytes: 0,
                    protected_by: BTreeMap::new(),
                    evict_index: BTreeSet::new(),
                },
            );
        }

        let mut per_space_tags: BTreeMap<u64, Vec<SpaceRecord>> = BTreeMap::new();
        for rec in spaces {
            if rec.space_id == 0
                || rec.list_number == 0
                || rec.list_number == u64::MAX
                || !shelf.accounts.contains_key(&rec.account)
            {
                return Err(ShelfLoadError::InvalidRecord);
            }
            if shelf.tags.contains_key(&rec.tag) {
                return Err(ShelfLoadError::DuplicateSpaceTag);
            }
            shelf.next_space_id = shelf.next_space_id.max(rec.space_id.saturating_add(1));
            per_space_tags.entry(rec.space_id).or_default().push(rec);
        }

        for (space_id, mut recs) in per_space_tags {
            recs.sort_by_key(|r| (r.signer_place, r.list_number));
            let (account, chain) = (recs[0].account, recs[0].chain);
            if recs
                .iter()
                .any(|r| r.account != account || r.chain != chain)
            {
                return Err(ShelfLoadError::InvalidRecord);
            }
            let head_rec = recs
                .iter()
                .rev()
                .find(|r| r.replaced_by.is_none())
                .or_else(|| recs.last())
                .ok_or(ShelfLoadError::InvalidRecord)?;
            let head_tag = head_rec.tag;
            let active = !head_rec.retired && head_rec.replaced_by.is_none();
            let mut superseded_tags = Vec::new();

            for rec in recs {
                let mut keys = BTreeSet::new();
                for k in rec.keys {
                    if !keys.insert(k) {
                        return Err(ShelfLoadError::InvalidRecord);
                    }
                }
                if !rec.retired {
                    for &k in &keys {
                        *shelf.key_refcounts.entry(k).or_insert(0) += 1;
                    }
                    if rec.replaced_by.is_some() {
                        superseded_tags.push(rec.tag);
                        if let Some(exp) = rec.expires_at_ms {
                            shelf.tag_expiry_index.insert((exp, rec.tag));
                        }
                    }
                } else if !keys.is_empty() {
                    return Err(ShelfLoadError::InvalidRecord);
                }

                let tag = rec.tag;
                shelf.tags.insert(
                    tag,
                    TagEntry {
                        space_id,
                        account,
                        chain,
                        signer_place: rec.signer_place,
                        tag,
                        list_number: rec.list_number,
                        began_ms: rec.began_ms,
                        keys,
                        replaced_by: rec.replaced_by,
                        expires_at_ms: rec.expires_at_ms,
                        retired: rec.retired,
                        streams: BTreeMap::new(),
                        newest: 0,
                        done: BTreeMap::new(),
                        for_all: BTreeMap::new(),
                        for_one: BTreeMap::new(),
                    },
                );
            }

            if active {
                shelf.accounts.get_mut(&account).unwrap().active_spaces += 1;
            }
            shelf.spaces.insert(
                space_id,
                LogicalSpace {
                    account,
                    head_tag,
                    active,
                    superseded_tags,
                    bytes_used: 0,
                    numbered_bytes: 0,
                    stream_count: 0,
                    streams_for_all: 0,
                    shares: BTreeMap::new(),
                    evict_index: BTreeSet::new(),
                    device_buckets: BTreeMap::new(),
                },
            );
        }

        for rec in pieces {
            if rec.number == 0
                || rec.number == u64::MAX
                || rec.size == 0
                || rec.size as usize > MAX_MESSAGE_BYTES
                || rec.insert_seq == 0
                || rec.position == 0
                || rec.position == u64::MAX
            {
                return Err(ShelfLoadError::InvalidRecord);
            }
            let Some(tag_entry) = shelf.tags.get(&rec.tag) else {
                return Err(ShelfLoadError::UnknownSpaceTag);
            };
            let space_id = tag_entry.space_id;
            let account = tag_entry.account;
            let piece_len = u64::from(rec.size);
            let pid = PieceId {
                tag: rec.tag,
                stream: rec.stream,
                number: rec.number,
                sender: rec.sender,
            };

            let tag_entry = shelf.tags.get_mut(&rec.tag).unwrap();
            let stream_entry = tag_entry.streams.entry(rec.stream).or_default();
            let is_only = stream_entry.pieces.is_empty();
            let variants = stream_entry.pieces.entry(rec.number).or_default();
            if variants.iter().any(|v| v.sender == rec.sender)
                || variants.len() >= MAX_VARIANTS_PER_NUMBER
            {
                return Err(ShelfLoadError::DuplicatePiece);
            }
            variants.push(Variant {
                sender: rec.sender,
                size: rec.size,
                hash: rec.hash,
                stored_at_ms: rec.stored_at_ms,
                insert_seq: rec.insert_seq,
                position: rec.position,
            });
            variants.sort_by_key(|v| v.sender);
            let of_sender = stream_entry.senders.entry(rec.sender).or_default();
            *of_sender += 1;
            let is_only_of_sender = *of_sender == 1;
            if !tag_entry.index(rec.position, pid) {
                return Err(ShelfLoadError::DuplicatePosition);
            }

            shelf.next_insert_seq = shelf.next_insert_seq.max(rec.insert_seq.saturating_add(1));
            shelf
                .expiry_index
                .insert((rec.stored_at_ms, rec.insert_seq, pid));

            let counted = Counted {
                pid,
                size: piece_len,
                stored_at_ms: rec.stored_at_ms,
                insert_seq: rec.insert_seq,
                is_only,
                is_only_of_sender,
            };
            shelf.spaces.get_mut(&space_id).unwrap().add(&counted);
            shelf.accounts.get_mut(&account).unwrap().add(&counted);
        }

        for rec in done {
            let Some(tag_entry) = shelf.tags.get_mut(&rec.tag) else {
                return Err(ShelfLoadError::UnknownSpaceTag);
            };
            if rec.position == 0
                || rec.position == u64::MAX
                || !tag_entry.keys.contains(&rec.device)
                || tag_entry.done.insert(rec.device, rec.position).is_some()
            {
                return Err(ShelfLoadError::InvalidRecord);
            }
            tag_entry.newest = tag_entry.newest.max(rec.position);
        }

        // The server may have stopped before it had deleted everything.
        let tags: Vec<SpaceTag> = shelf.tags.keys().copied().collect();
        for tag in tags {
            let targets = shelf.tags[&tag].targets();
            shelf.note_leftovers(tag, targets);
        }

        Ok(shelf)
    }

    // -------------------------------------------------------------------------
    // Admin / inspection API (used by `frt-server` CLI, relay, and monitoring)
    // -------------------------------------------------------------------------

    /// Create an account administratively (`frt-server account new`).
    pub fn add_account(
        &mut self,
        key: AccountKey,
        contact: Option<String>,
        limits: AccountLimits,
        now_ms: u64,
    ) -> Result<Vec<DiskOp>, AccountError> {
        validate_ed25519_public(&key.0).map_err(AccountError::InvalidKey)?;
        validate_contact(contact.as_deref())?;
        limits.validate()?;
        if self.accounts.contains_key(&key) {
            return Err(AccountError::AlreadyExists);
        }
        let record = AccountRecord {
            key,
            contact,
            limits,
            created_at_ms: now_ms,
            origin: AccountOrigin::Admin,
            signers: BTreeMap::new(),
        };
        self.accounts.insert(
            key,
            AccountEntry {
                record: record.clone(),
                active_spaces: 0,
                bytes_used: 0,
                numbered_bytes: 0,
                protected_by: BTreeMap::new(),
                evict_index: BTreeSet::new(),
            },
        );
        Ok(vec![DiskOp::PutAccount(record)])
    }

    /// Update limits for an existing account (`frt-server account limit`).
    ///
    /// If the new limits are lower than current usage, oldest numbered pieces are evicted down to
    /// the new space/account byte limits immediately; protected streams are never evicted.
    pub fn set_account_limits(
        &mut self,
        key: AccountKey,
        limits: AccountLimits,
        now_ms: u64,
    ) -> Result<CallResult<()>, AccountError> {
        limits.validate()?;
        if !self.accounts.contains_key(&key) {
            return Err(AccountError::NotFound);
        }
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        let record = {
            let acct = self.accounts.get_mut(&key).unwrap();
            acct.record.limits = limits;
            acct.record.clone()
        };
        disk_ops.push(DiskOp::PutAccount(record));

        let space_limit = limits.effective_space_bytes();
        let account_limit = limits.max_bytes;
        self.remove_leftovers_while(key, &mut disk_ops, |shelf, space_id| {
            shelf.spaces[&space_id].bytes_used > space_limit
                || shelf.accounts[&key].bytes_used > account_limit
        });
        let space_ids: Vec<u64> = self
            .spaces
            .iter()
            .filter(|(_, s)| s.account == key)
            .map(|(&id, _)| id)
            .collect();
        for space_id in space_ids {
            while self.spaces[&space_id].bytes_used > space_limit {
                let Some(entry) = self.spaces[&space_id].evict_index.first().copied() else {
                    break;
                };
                self.remove_variant(entry.2, &mut disk_ops);
            }
        }
        while self.accounts[&key].bytes_used > account_limit {
            let Some(entry) = self.accounts[&key].evict_index.first().copied() else {
                break;
            };
            self.remove_variant(entry.2, &mut disk_ops);
        }

        Ok(CallResult {
            outcome: (),
            disk_ops,
            cut_off,
        })
    }

    /// Delete an account and all of its spaces and pieces (`frt-server account remove`).
    pub fn remove_account(&mut self, key: AccountKey) -> Result<CallResult<()>, AccountError> {
        let Some(acct) = self.accounts.remove(&key) else {
            return Err(AccountError::NotFound);
        };
        if acct.record.origin == AccountOrigin::OpenRegistration {
            self.open_account_count -= 1;
        }
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();

        let tags_to_delete: Vec<SpaceTag> = self
            .tags
            .iter()
            .filter(|(_, t)| t.account == key)
            .map(|(&tag, _)| tag)
            .collect();
        for tag in tags_to_delete {
            let piece_ids = self.collect_tag_piece_ids(tag);
            for pid in piece_ids {
                self.remove_variant_inner(pid, false, &mut disk_ops);
            }
            if let Some(tag_entry) = self.tags.remove(&tag) {
                for &device in tag_entry.done.keys() {
                    disk_ops.push(DiskOp::DeleteDone { tag, device });
                }
                if !tag_entry.retired {
                    if let Some(exp) = tag_entry.expires_at_ms {
                        self.tag_expiry_index.remove(&(exp, tag));
                    }
                    let is_head = tag_entry.replaced_by.is_none();
                    for k in tag_entry.keys {
                        self.dec_key_ref(k, &mut cut_off);
                        if is_head {
                            self.end_news(k, tag, &mut cut_off);
                        }
                    }
                }
                disk_ops.push(DiskOp::DeleteSpace(tag));
            }
        }
        self.spaces.retain(|_, s| s.account != key);
        disk_ops.push(DiskOp::DeleteAccount(key));

        Ok(CallResult {
            outcome: (),
            disk_ops,
            cut_off,
        })
    }

    /// Inspect one account's current summary.
    pub fn account_summary(&self, key: AccountKey) -> Option<AccountSummary> {
        let acct = self.accounts.get(&key)?;
        Some(AccountSummary {
            key,
            contact: acct.record.contact.clone(),
            limits: acct.record.limits,
            origin: acct.record.origin,
            created_at_ms: acct.record.created_at_ms,
            active_spaces: acct.active_spaces,
            bytes_used: acct.bytes_used,
            numbered_bytes: acct.numbered_bytes,
            protected_bytes: acct.bytes_used - acct.numbered_bytes,
        })
    }

    /// Summaries of all accounts, ordered by account key.
    pub fn list_accounts(&self) -> Vec<AccountSummary> {
        self.accounts
            .keys()
            .filter_map(|&k| self.account_summary(k))
            .collect()
    }

    /// Whether `key` is a registered account.
    pub fn has_account(&self, key: AccountKey) -> bool {
        self.accounts.contains_key(&key)
    }

    /// How `key` was created (`Admin` or `OpenRegistration`), if it exists.
    pub fn account_origin(&self, key: AccountKey) -> Option<AccountOrigin> {
        self.accounts.get(&key).map(|a| a.record.origin)
    }

    /// Single authorization gate exposed read-only for transport fair-use and counter attribution.
    ///
    /// Returns the owning account iff `tag` exists, is not retired, and `caller` is on its list.
    pub fn authorize_tag(&self, caller: ConnectionKey, tag: SpaceTag) -> Option<AccountKey> {
        self.authorize(caller, tag)
    }

    /// Distinct accounts whose non-retired space tags currently authorize `key`.
    pub fn accounts_for_key(&self, key: ConnectionKey) -> Vec<AccountKey> {
        if !self.key_refcounts.contains_key(&key) {
            return Vec::new();
        }
        let mut accounts = BTreeSet::new();
        for entry in self.tags.values() {
            if !entry.retired && entry.keys.contains(&key) {
                accounts.insert(entry.account);
            }
        }
        accounts.into_iter().collect()
    }

    /// Whether `key` is currently registered on at least one active or superseded space tag.
    pub fn is_key_registered(&self, key: ConnectionKey) -> bool {
        self.key_refcounts.contains_key(&key)
    }

    /// All connection keys currently registered on any space tag (for the relay allowlist).
    pub fn all_registered_keys(&self) -> BTreeSet<ConnectionKey> {
        self.key_refcounts.keys().copied().collect()
    }

    /// Total payload bytes currently stored across the entire shelf.
    pub fn total_bytes_used(&self) -> u64 {
        self.accounts.values().map(|a| a.bytes_used).sum()
    }

    /// Total payload bytes currently stored under one space tag's logical space.
    pub fn space_bytes_used(&self, tag: SpaceTag) -> Option<u64> {
        let tag_entry = self.tags.get(&tag)?;
        let space = self.spaces.get(&tag_entry.space_id)?;
        Some(space.bytes_used)
    }

    /// Oldest piece timestamp currently on the shelf (for monitoring).
    pub fn oldest_piece_ms(&self) -> Option<u64> {
        self.expiry_index.first().map(|(ts, _, _)| *ts)
    }

    /// Total number of stored piece variants currently on the shelf.
    pub fn total_pieces(&self) -> usize {
        self.expiry_index.len()
    }

    /// Total number of active logical spaces across all accounts.
    pub fn total_active_spaces(&self) -> u32 {
        self.accounts.values().map(|a| a.active_spaces).sum()
    }

    /// Explicitly expire pieces and superseded tags older than 30 days at `now_ms`.
    pub fn expire(&mut self, now_ms: u64) -> CallResult<()> {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);
        CallResult {
            outcome: (),
            disk_ops,
            cut_off,
        }
    }

    // -------------------------------------------------------------------------
    // Protocol calls (`CreateAccount`, `Register`, `Hello`, `List`, `Put`, `Get`, `Done`)
    // -------------------------------------------------------------------------

    /// Handle `CreateAccount(account_key, contact?)` under [`RegistrationPolicy`] (D5).
    pub fn create_account(
        &mut self,
        req: CreateAccountRequest,
        client_ip: IpAddr,
        now_ms: u64,
    ) -> CallResult<CreateAccountOutcome> {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        if !self.policy.open_registration {
            return CallResult {
                outcome: CreateAccountOutcome::Refused,
                disk_ops,
                cut_off,
            };
        }
        if validate_ed25519_public(&req.account_key.0).is_err()
            || validate_contact(req.contact.as_deref()).is_err()
            || self.policy.open_limits.validate().is_err()
            || self.accounts.contains_key(&req.account_key)
        {
            return CallResult {
                outcome: CreateAccountOutcome::Refused,
                disk_ops,
                cut_off,
            };
        }
        if self.open_account_count >= self.policy.max_open_accounts {
            return CallResult {
                outcome: CreateAccountOutcome::LimitReached,
                disk_ops,
                cut_off,
            };
        }

        let ip_limit = u64::from(self.policy.max_signups_per_ip_hour);
        if ip_limit == 0 {
            return CallResult {
                outcome: CreateAccountOutcome::LimitReached,
                disk_ops,
                cut_off,
            };
        }
        let ip_key = IpBucketKey::from(client_ip);
        if self.ip_signup_buckets.len() >= MAX_IP_SIGNUP_BUCKETS
            && !self.ip_signup_buckets.contains_key(&ip_key)
        {
            self.ip_signup_buckets
                .retain(|_, b| !b.is_full(ip_limit, now_ms));
            if self.ip_signup_buckets.len() >= MAX_IP_SIGNUP_BUCKETS
                && let Some(oldest_key) = self.ip_signup_buckets.keys().next().copied()
            {
                self.ip_signup_buckets.remove(&oldest_key);
            }
        }
        let bucket = self
            .ip_signup_buckets
            .entry(ip_key)
            .or_insert_with(|| HourlyBucket::new(ip_limit, now_ms));
        if !bucket.can_take(1, ip_limit, now_ms) {
            return CallResult {
                outcome: CreateAccountOutcome::LimitReached,
                disk_ops,
                cut_off,
            };
        }
        bucket.take(1, ip_limit, now_ms);

        let record = AccountRecord {
            key: req.account_key,
            contact: req.contact,
            limits: self.policy.open_limits,
            created_at_ms: now_ms,
            origin: AccountOrigin::OpenRegistration,
            signers: BTreeMap::new(),
        };
        self.open_account_count += 1;
        self.accounts.insert(
            req.account_key,
            AccountEntry {
                record: record.clone(),
                active_spaces: 0,
                bytes_used: 0,
                numbered_bytes: 0,
                protected_by: BTreeMap::new(),
                evict_index: BTreeSet::new(),
            },
        );
        disk_ops.push(DiskOp::PutAccount(record));
        CallResult {
            outcome: CreateAccountOutcome::Ok,
            disk_ops,
            cut_off,
        }
    }

    /// Handle `Register(list)`, verifying who has signed it, monotonic number, and limits.
    pub fn register(&mut self, list: SpaceList, now_ms: u64) -> RegisterResult {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        if list.verify().is_err() {
            return RegisterResult {
                outcome: RegisterOutcome::Refused,
                disk_ops,
                cut_off,
            };
        }
        let Some(acct) = self.accounts.get(&list.account) else {
            return RegisterResult {
                outcome: RegisterOutcome::Refused,
                disk_ops,
                cut_off,
            };
        };
        let limits = acct.record.limits;
        if list.keys.len() > limits.max_keys_per_space as usize {
            return RegisterResult {
                outcome: RegisterOutcome::LimitReached,
                disk_ops,
                cut_off,
            };
        }

        let signer = match self.signer_of(&list) {
            Ok(signer) => signer,
            Err(outcome) => {
                return RegisterResult {
                    outcome,
                    disk_ops,
                    cut_off,
                };
            }
        };
        let account = list.account;

        let outcome = match list.replaces {
            None => {
                self.register_without_replace(list, limits, now_ms, &mut disk_ops, &mut cut_off)
            }
            Some(old_tag) => {
                self.register_with_replace(list, old_tag, now_ms, &mut disk_ops, &mut cut_off)
            }
        };
        if let (RegisterOutcome::Ok | RegisterOutcome::Added, Some((chain, signer))) =
            (outcome, signer)
        {
            let record = &mut self.accounts.get_mut(&account).unwrap().record;
            if record.signers.insert(chain, signer) != Some(signer) {
                disk_ops.push(DiskOp::PutAccount(record.clone()));
            }
        }

        RegisterResult {
            outcome,
            disk_ops,
            cut_off,
        }
    }

    /// The chain of whoever has signed `list`, and how far it goes. `None` if it was the account.
    ///
    /// The chain has to go on from the last key that the server has seen. So nobody can sign who had an
    /// older one, and if one key names two that replace it, only the first one counts.
    fn signer_of(
        &self,
        list: &SpaceList,
    ) -> Result<Option<(AccountKey, CurrentSigner)>, RegisterOutcome> {
        let (Some(first), Some(last)) = (list.signers.first(), list.signers.last()) else {
            return Ok(None);
        };
        let known = &self.accounts[&list.account].record.signers;
        match known.get(&first.key) {
            Some(known) => {
                let same = list.signers.get(known.place as usize - 1);
                if same.is_none_or(|same| same.key != known.key) {
                    return Err(RegisterOutcome::Refused);
                }
            }
            None if known.len() >= MAX_CHAINS => return Err(RegisterOutcome::LimitReached),
            None => {}
        }
        let place = list.signers.len() as u32;
        let key = last.key;
        Ok(Some((first.key, CurrentSigner { place, key })))
    }

    /// Handle `Hello(tag)` from an authenticated device `caller`.
    pub fn hello(
        &mut self,
        caller: ConnectionKey,
        req: HelloRequest,
        caller_addr: SocketAddr,
        now_ms: u64,
    ) -> CallResult<HelloOutcome> {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        let Some(account) = self.authorize(caller, req.tag) else {
            return CallResult {
                outcome: HelloOutcome::Unknown,
                disk_ops,
                cut_off,
            };
        };
        self.transition_ancestors(caller, req.tag, &mut disk_ops, &mut cut_off);
        let limits = self.accounts[&account].record.limits.space_limits();
        CallResult {
            outcome: HelloOutcome::Welcome {
                your_addr: caller_addr,
                limits,
                used_bytes: self.space_bytes_used(req.tag).unwrap_or(0),
                began_ms: self.tags[&req.tag].began_ms,
            },
            disk_ops,
            cut_off,
        }
    }

    /// Handle `List(tag, have)` from an authenticated device `caller`.
    pub fn list(
        &mut self,
        caller: ConnectionKey,
        req: ListRequest,
        now_ms: u64,
    ) -> CallResult<ListOutcome> {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        if self.authorize(caller, req.tag).is_none() {
            return CallResult {
                outcome: ListOutcome::Unknown,
                disk_ops,
                cut_off,
            };
        }
        self.transition_ancestors(caller, req.tag, &mut disk_ops, &mut cut_off);

        let have_map: BTreeMap<StreamRef, u64> = req.have.into_iter().collect();
        let tag_entry = &self.tags[&req.tag];
        let mut ranges = Vec::new();
        for (&stream_ref, stream_entry) in &tag_entry.streams {
            if let StreamKind::ForDevice(target) = stream_ref.kind
                && target != caller
            {
                continue;
            }
            let Some(&first) = stream_entry.pieces.keys().next() else {
                continue;
            };
            let &last = stream_entry.pieces.keys().next_back().unwrap();
            let caller_have = have_map.get(&stream_ref).copied().unwrap_or(0);
            if last > caller_have {
                ranges.push(StreamRange {
                    stream: stream_ref,
                    first,
                    last,
                });
            }
        }
        CallResult {
            outcome: ListOutcome::Streams {
                position: self.tags[&req.tag].newest,
                streams: ranges,
            },
            disk_ops,
            cut_off,
        }
    }

    /// Handle `Put(tag, stream, number, bytes)` from an authenticated device `caller`.
    pub fn put(&mut self, caller: ConnectionKey, req: PutRequest, now_ms: u64) -> PutResult {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        let Some(account) = self.authorize(caller, req.tag) else {
            return PutResult {
                outcome: PutOutcome::Unknown,
                disk_ops,
                cut_off,
                notify: None,
            };
        };
        self.transition_ancestors(caller, req.tag, &mut disk_ops, &mut cut_off);

        let space_id = self.tags[&req.tag].space_id;
        // Superseded tags are read-only while surviving devices collect their new key.
        if self.tags[&req.tag].replaced_by.is_some() {
            return PutResult {
                outcome: PutOutcome::Refused,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        if req.number == 0 || req.number == u64::MAX || req.bytes.is_empty() {
            return PutResult {
                outcome: PutOutcome::Refused,
                disk_ops,
                cut_off,
                notify: None,
            };
        }
        if req.bytes.len() > MAX_MESSAGE_BYTES {
            return PutResult {
                outcome: PutOutcome::TooLarge,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        let limits = self.accounts[&account].record.limits;
        let space_limit = limits.effective_space_bytes();
        let account_limit = limits.max_bytes;
        let piece_len = req.bytes.len() as u64;
        if piece_len > space_limit || piece_len > account_limit {
            return PutResult {
                outcome: PutOutcome::TooLarge,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        if let StreamKind::ForDevice(target) = req.stream.kind
            && !self.tags[&req.tag].keys.contains(&target)
        {
            return PutResult {
                outcome: PutOutcome::Refused,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        // What nobody waits for any more must not get in the way of a new piece.
        self.remove_leftovers_at(req.tag, req.stream, req.number, &mut disk_ops);
        self.remove_leftovers_while(account, &mut disk_ops, |shelf, of| {
            let space = &shelf.spaces[&space_id];
            let is_full = space.bytes_used.saturating_add(piece_len) > space_limit
                || shelf.lacks_streams(space_id, caller, req.stream, &limits)
                || shelf.lacks_bytes(space_id, caller, req.stream, piece_len, &limits);
            (of == space_id && is_full)
                || (shelf.accounts[&account].bytes_used).saturating_add(piece_len) > account_limit
        });

        // Check for identical duplicate (idempotent retry / peer deduplication).
        let hash = *blake3::hash(&req.bytes).as_bytes();
        if self.has_identical_variant(req.tag, req.stream, req.number, &hash) {
            return PutResult {
                outcome: PutOutcome::Ok,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        // Check per-sender / variant-cap / Latest ordering rules.
        let mut replace_latest: Option<(u64, u64)> = None;
        let stream_exists = self.tags[&req.tag].streams.contains_key(&req.stream);
        if let Some(stream_entry) = self.tags[&req.tag].streams.get(&req.stream) {
            match req.stream.kind {
                StreamKind::Latest => {
                    let mut existing_for_caller = None;
                    let mut distinct_senders = BTreeSet::new();
                    for (&num, variants) in &stream_entry.pieces {
                        for v in variants {
                            distinct_senders.insert(v.sender);
                            if v.sender == caller {
                                existing_for_caller = Some((num, u64::from(v.size)));
                            }
                        }
                    }
                    if let Some((old_num, old_len)) = existing_for_caller {
                        if req.number <= old_num {
                            return PutResult {
                                outcome: PutOutcome::Refused,
                                disk_ops,
                                cut_off,
                                notify: None,
                            };
                        }
                        replace_latest = Some((old_num, old_len));
                    } else if distinct_senders.len() >= MAX_VARIANTS_PER_NUMBER {
                        return PutResult {
                            outcome: PutOutcome::Refused,
                            disk_ops,
                            cut_off,
                            notify: None,
                        };
                    }
                }
                StreamKind::Numbered | StreamKind::ForDevice(_) => {
                    if let Some(variants) = stream_entry.pieces.get(&req.number)
                        && (variants.iter().any(|v| v.sender == caller)
                            || variants.len() >= MAX_VARIANTS_PER_NUMBER)
                    {
                        return PutResult {
                            outcome: PutOutcome::Refused,
                            disk_ops,
                            cut_off,
                            notify: None,
                        };
                    }
                }
            }
        } else if self.lacks_streams(space_id, caller, req.stream, &limits) {
            // Not `Refused`, because then the device would never bring it again.
            return PutResult {
                outcome: PutOutcome::Full,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        // Enforce per-device hourly piece and byte limits before mutating state.
        {
            let space = self.spaces.get_mut(&space_id).unwrap();
            let bucket = space
                .device_buckets
                .entry(caller)
                .or_insert_with(|| DeviceUploadBuckets::new(limits, now_ms));
            if !bucket.can_take(piece_len, limits, now_ms) {
                return PutResult {
                    outcome: PutOutcome::RateLimited,
                    disk_ops,
                    cut_off,
                    notify: None,
                };
            }
        }

        // Check if this piece is already satisfied by all required recipients (1-device space or
        // `ForDevice(self)`).
        let already_complete = match req.stream.kind {
            StreamKind::ForDevice(target) => target == caller,
            StreamKind::Numbered | StreamKind::Latest => {
                let keys = &self.tags[&req.tag].keys;
                keys.len() == 1 && keys.contains(&caller)
            }
        };
        if already_complete {
            let space = self.spaces.get_mut(&space_id).unwrap();
            space
                .device_buckets
                .get_mut(&caller)
                .unwrap()
                .take(piece_len, limits, now_ms);
            if let Some((old_num, _)) = replace_latest {
                self.remove_variant(
                    PieceId {
                        tag: req.tag,
                        stream: req.stream,
                        number: old_num,
                        sender: caller,
                    },
                    &mut disk_ops,
                );
            }
            return PutResult {
                outcome: PutOutcome::Ok,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        // Atomically check whether protected streams alone would exceed space or account quota.
        let replaced_bytes = replace_latest.map_or(0, |(_, len)| len);
        let space = &self.spaces[&space_id];
        let acct = &self.accounts[&account];
        let space_protected_after = (space.bytes_used - space.numbered_bytes) - replaced_bytes;
        let account_protected_after = (acct.bytes_used - acct.numbered_bytes) - replaced_bytes;
        // The older piece makes room for the new one.
        let more_bytes = piece_len.saturating_sub(replaced_bytes);
        if space_protected_after.saturating_add(piece_len) > space_limit
            || account_protected_after.saturating_add(piece_len) > account_limit
            || self.lacks_bytes(space_id, caller, req.stream, more_bytes, &limits)
        {
            return PutResult {
                outcome: PutOutcome::Full,
                disk_ops,
                cut_off,
                notify: None,
            };
        }

        // All checks passed: commit rate-limit debit, replace older Latest piece if any, evict
        // oldest Numbered pieces as needed, and insert the new variant.
        self.spaces
            .get_mut(&space_id)
            .unwrap()
            .device_buckets
            .get_mut(&caller)
            .unwrap()
            .take(piece_len, limits, now_ms);

        if let Some((old_num, _)) = replace_latest {
            self.remove_variant(
                PieceId {
                    tag: req.tag,
                    stream: req.stream,
                    number: old_num,
                    sender: caller,
                },
                &mut disk_ops,
            );
        }

        while self.spaces[&space_id].bytes_used.saturating_add(piece_len) > space_limit {
            let victim = self.spaces[&space_id]
                .evict_index
                .first()
                .copied()
                .expect("space protected-quota check guarantees enough evictable bytes");
            self.remove_variant(victim.2, &mut disk_ops);
        }

        while self.accounts[&account].bytes_used.saturating_add(piece_len) > account_limit {
            let victim = self.accounts[&account]
                .evict_index
                .first()
                .copied()
                .expect("account protected-quota check guarantees enough evictable bytes");
            self.remove_variant(victim.2, &mut disk_ops);
        }

        // If `stream_exists` was false, `stream_count` might have decreased due to eviction,
        // so insertion always fits within `max_streams_per_space`.
        let _ = stream_exists;
        let insert_seq = self.next_insert_seq;
        self.next_insert_seq = self.next_insert_seq.checked_add(1).expect("insert_seq");
        let position = self.tags[&req.tag].newest + 1;
        let item = Arc::new(NewsItem {
            tag: req.tag,
            position,
            stream: req.stream,
            number: req.number,
            sender: caller,
            size: req.bytes.len() as u32,
            bytes: (req.bytes.len() <= MAX_NEWS_PIECE_BYTES).then(|| req.bytes.clone()),
        });
        self.insert_variant(
            req.tag,
            req.stream,
            req.number,
            Variant {
                sender: caller,
                size: req.bytes.len() as u32,
                hash,
                stored_at_ms: now_ms,
                insert_seq,
                position,
            },
            req.bytes,
            &mut disk_ops,
        );

        let recipients = match req.stream.kind {
            StreamKind::ForDevice(target) => vec![target],
            StreamKind::Numbered | StreamKind::Latest => {
                self.tags[&req.tag].keys.iter().copied().collect()
            }
        };

        PutResult {
            outcome: PutOutcome::Ok,
            disk_ops,
            cut_off,
            notify: Some(NewsNotice { item, recipients }),
        }
    }

    /// Handle `Get(tag, stream, from, max_bytes)` from an authenticated device `caller`. Says which
    /// pieces belong to the answer, and [`Found::read`] adds their contents.
    pub fn get(
        &mut self,
        caller: ConnectionKey,
        req: GetRequest,
        now_ms: u64,
    ) -> CallResult<Found> {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        if self.authorize(caller, req.tag).is_none() {
            return CallResult {
                outcome: Found::Unknown,
                disk_ops,
                cut_off,
            };
        }
        self.transition_ancestors(caller, req.tag, &mut disk_ops, &mut cut_off);

        if req.from == 0 || req.from == u64::MAX || req.max_bytes == 0 {
            return CallResult {
                outcome: Found::Pieces(Vec::new()),
                disk_ops,
                cut_off,
            };
        }
        if let StreamKind::ForDevice(target) = req.stream.kind
            && target != caller
        {
            return CallResult {
                outcome: Found::Pieces(Vec::new()),
                disk_ops,
                cut_off,
            };
        }

        let budget = (req.max_bytes as usize).min(MAX_GET_BYTES);
        let (tag, stream) = (req.tag, req.stream);
        let mut pieces = Vec::new();
        let mut used = 0usize;
        if let Some(stream_entry) = self.tags[&tag].streams.get(&stream) {
            for (&number, variants) in stream_entry.pieces.range(req.from..) {
                let group_bytes: usize = variants.iter().map(|v| v.size as usize).sum();
                if used.saturating_add(group_bytes) > budget
                    || pieces.len() + variants.len() > MAX_GET_PIECES
                {
                    break;
                }
                pieces.extend(variants.iter().map(|v| v.record(tag, stream, number)));
                used += group_bytes;
            }
        }

        CallResult {
            outcome: Found::Pieces(pieces),
            disk_ops,
            cut_off,
        }
    }

    /// Handle `Done(tag, position)` from an authenticated device `caller`: it has everything up to
    /// `position`. [`Shelf::tidy`] deletes what nobody waits for any more.
    pub fn done(
        &mut self,
        caller: ConnectionKey,
        req: DoneRequest,
        now_ms: u64,
    ) -> CallResult<DoneOutcome> {
        let mut disk_ops = Vec::new();
        let mut cut_off = CutOff::default();
        self.expire_inner(now_ms, &mut disk_ops, &mut cut_off);

        if self.authorize(caller, req.tag).is_none() {
            return CallResult {
                outcome: DoneOutcome::Unknown,
                disk_ops,
                cut_off,
            };
        }
        self.transition_ancestors(caller, req.tag, &mut disk_ops, &mut cut_off);

        let tag_entry = self.tags.get_mut(&req.tag).unwrap();
        if req.position > tag_entry.newest {
            return CallResult {
                outcome: DoneOutcome::Refused,
                disk_ops,
                cut_off,
            };
        }
        // An older confirmation may arrive after a newer one.
        if req.position > tag_entry.done.get(&caller).copied().unwrap_or(0) {
            tag_entry.done.insert(caller, req.position);
            disk_ops.push(DiskOp::PutDone(DoneRecord {
                tag: req.tag,
                device: caller,
                position: req.position,
            }));
            self.note_leftovers(req.tag, [caller]);
        }

        CallResult {
            outcome: DoneOutcome::Ok,
            disk_ops,
            cut_off,
        }
    }

    // -------------------------------------------------------------------------
    // Internal authorization & state helpers
    // -------------------------------------------------------------------------

    /// Single authorization gate used by every device call (`Hello`, `List`, `Put`, `Get`, `Done`).
    ///
    /// Returns the owning account key iff `tag` exists, is not retired, and `caller` is on its
    /// current key list. Foreign tags, unknown tags, retired tags, and removed devices all return
    /// `None` identically so callers always receive `Unknown`.
    fn authorize(&self, caller: ConnectionKey, tag: SpaceTag) -> Option<AccountKey> {
        let entry = self.tags.get(&tag)?;
        if entry.retired || !entry.keys.contains(&caller) {
            return None;
        }
        Some(entry.account)
    }

    fn register_without_replace(
        &mut self,
        list: SpaceList,
        limits: AccountLimits,
        now_ms: u64,
        disk_ops: &mut Vec<DiskOp>,
        cut_off: &mut CutOff,
    ) -> RegisterOutcome {
        if let Some(existing) = self.tags.get(&list.tag) {
            if !existing.is_same_space(&list) || existing.replaced_by.is_some() {
                return RegisterOutcome::Refused;
            }
            if !existing.is_older_than(&list) {
                return RegisterOutcome::Outdated(existing.list_number);
            }
            let mut new_keys: BTreeSet<ConnectionKey> = list.keys.iter().copied().collect();
            if list.adds_only {
                new_keys.extend(&existing.keys);
                if new_keys.len() > limits.max_keys_per_space as usize {
                    return RegisterOutcome::LimitReached;
                }
            }
            let active = self.accounts[&list.account].active_spaces;
            if existing.retired && !new_keys.is_empty() && active >= limits.max_spaces {
                return RegisterOutcome::LimitReached;
            }
            self.tags.get_mut(&list.tag).unwrap().signer_place = list.signers.len() as u32;
            let existing = &self.tags[&list.tag];
            let space_id = existing.space_id;
            let was_retired = existing.retired;

            if new_keys.is_empty() {
                if was_retired {
                    let tag_entry = self.tags.get_mut(&list.tag).unwrap();
                    tag_entry.list_number = list.number;
                    disk_ops.push(DiskOp::PutSpace(tag_entry.to_record()));
                    return RegisterOutcome::Ok;
                }
                // Deleting an active space: delete all pieces on head and superseded tags,
                // retire all tags of this space, and decrement `active_spaces`.
                let tags_of_space: Vec<SpaceTag> = {
                    let space = &self.spaces[&space_id];
                    let mut all = space.superseded_tags.clone();
                    all.push(list.tag);
                    all
                };
                for tag in tags_of_space {
                    let is_head = tag == list.tag;
                    self.retire_tag(
                        tag,
                        if is_head { Some(list.number) } else { None },
                        disk_ops,
                        cut_off,
                    );
                }
                let space = self.spaces.get_mut(&space_id).unwrap();
                space.active = false;
                space.superseded_tags.clear();
                space.device_buckets.clear();
                self.accounts.get_mut(&list.account).unwrap().active_spaces -= 1;
                return RegisterOutcome::Ok;
            }

            if was_retired {
                self.tidy_tag(list.tag, disk_ops);
                for &k in &new_keys {
                    self.inc_key_ref(k);
                }
                let record = {
                    let tag_entry = self.tags.get_mut(&list.tag).unwrap();
                    tag_entry.retired = false;
                    tag_entry.list_number = list.number;
                    tag_entry.keys = new_keys;
                    tag_entry.to_record()
                };
                self.spaces.get_mut(&space_id).unwrap().active = true;
                self.accounts.get_mut(&list.account).unwrap().active_spaces += 1;
                disk_ops.push(DiskOp::PutSpace(record));
                return RegisterOutcome::Ok;
            }

            // Updating an active space tag in place (same tag, higher list_number, non-empty keys).
            let has_new = self.update_tag_keys(list.tag, list.number, &new_keys, disk_ops, cut_off);

            // Intersect all superseded predecessor tags of this space with `new_keys` so removed
            // devices lose access to predecessor tags immediately too.
            let predecessors = self.spaces[&space_id].superseded_tags.clone();
            for pred_tag in predecessors {
                self.intersect_superseded_tag(pred_tag, &new_keys, disk_ops, cut_off);
            }
            // Drop rate-limit buckets for devices no longer on the active head.
            self.spaces
                .get_mut(&space_id)
                .unwrap()
                .device_buckets
                .retain(|k, _| new_keys.contains(k));

            if has_new {
                RegisterOutcome::Added
            } else {
                RegisterOutcome::Ok
            }
        } else {
            // Brand new space tag.
            if list.keys.is_empty() {
                return RegisterOutcome::Refused;
            }
            if self.accounts[&list.account].active_spaces >= limits.max_spaces {
                return RegisterOutcome::LimitReached;
            }
            let space_id = self.next_space_id;
            self.next_space_id = self.next_space_id.checked_add(1).expect("space_id");
            let new_keys: BTreeSet<ConnectionKey> = list.keys.into_iter().collect();
            for &k in &new_keys {
                self.inc_key_ref(k);
            }
            let tag_entry = TagEntry {
                space_id,
                account: list.account,
                chain: list.signers.first().map(|first| first.key),
                signer_place: list.signers.len() as u32,
                tag: list.tag,
                list_number: list.number,
                began_ms: now_ms,
                keys: new_keys,
                replaced_by: None,
                expires_at_ms: None,
                retired: false,
                streams: BTreeMap::new(),
                newest: 0,
                done: BTreeMap::new(),
                for_all: BTreeMap::new(),
                for_one: BTreeMap::new(),
            };
            let record = tag_entry.to_record();
            self.tags.insert(list.tag, tag_entry);
            self.spaces.insert(
                space_id,
                LogicalSpace {
                    account: list.account,
                    head_tag: list.tag,
                    active: true,
                    superseded_tags: Vec::new(),
                    bytes_used: 0,
                    numbered_bytes: 0,
                    stream_count: 0,
                    streams_for_all: 0,
                    shares: BTreeMap::new(),
                    evict_index: BTreeSet::new(),
                    device_buckets: BTreeMap::new(),
                },
            );
            self.accounts.get_mut(&list.account).unwrap().active_spaces += 1;
            disk_ops.push(DiskOp::PutSpace(record));
            RegisterOutcome::Ok
        }
    }

    fn register_with_replace(
        &mut self,
        list: SpaceList,
        old_tag: SpaceTag,
        now_ms: u64,
        disk_ops: &mut Vec<DiskOp>,
        cut_off: &mut CutOff,
    ) -> RegisterOutcome {
        if list.keys.is_empty() {
            return RegisterOutcome::Refused;
        }
        // New tag must never have been used before on any account.
        if self.tags.contains_key(&list.tag) {
            return RegisterOutcome::Refused;
        }
        let Some(old_entry) = self.tags.get(&old_tag) else {
            return RegisterOutcome::Refused;
        };
        if !old_entry.is_same_space(&list) || old_entry.retired || old_entry.replaced_by.is_some() {
            return RegisterOutcome::Refused;
        }
        if !old_entry.is_older_than(&list) {
            return RegisterOutcome::Outdated(old_entry.list_number);
        }
        // From now on, nobody can be added to the old name.
        if list.keys.iter().any(|key| !old_entry.keys.contains(key)) {
            return RegisterOutcome::Unlisted;
        }
        let space_id = old_entry.space_id;
        if self.spaces[&space_id].superseded_tags.len() >= MAX_SUPERSEDED_PER_SPACE {
            return RegisterOutcome::LimitReached;
        }

        let new_keys: BTreeSet<ConnectionKey> = list.keys.into_iter().collect();

        // Register the new active head tag first (incrementing key refcounts before removing
        // keys from old tags so surviving keys never dip to refcount 0).
        for &k in &new_keys {
            self.inc_key_ref(k);
        }
        let new_tag_entry = TagEntry {
            space_id,
            account: list.account,
            chain: list.signers.first().map(|first| first.key),
            signer_place: list.signers.len() as u32,
            tag: list.tag,
            list_number: list.number,
            began_ms: now_ms,
            keys: new_keys.clone(),
            replaced_by: None,
            expires_at_ms: None,
            retired: false,
            streams: BTreeMap::new(),
            newest: 0,
            done: BTreeMap::new(),
            for_all: BTreeMap::new(),
            for_one: BTreeMap::new(),
        };
        let new_record = new_tag_entry.to_record();
        self.tags.insert(list.tag, new_tag_entry);
        disk_ops.push(DiskOp::PutSpace(new_record));

        // Transition `old_tag` to superseded, keeping only the intersection of old and new keys.
        let expires_at = now_ms.saturating_add(MAX_RETENTION_MS);
        {
            let old_mut = self.tags.get_mut(&old_tag).unwrap();
            old_mut.replaced_by = Some(list.tag);
            old_mut.expires_at_ms = Some(expires_at);
        }
        self.tag_expiry_index.insert((expires_at, old_tag));
        self.spaces
            .get_mut(&space_id)
            .unwrap()
            .superseded_tags
            .push(old_tag);
        self.spaces.get_mut(&space_id).unwrap().head_tag = list.tag;

        // Intersect every superseded tag (including `old_tag`) with `new_keys`.
        let predecessors = self.spaces[&space_id].superseded_tags.clone();
        for pred_tag in predecessors {
            self.intersect_superseded_tag(pred_tag, &new_keys, disk_ops, cut_off);
        }

        self.spaces
            .get_mut(&space_id)
            .unwrap()
            .device_buckets
            .retain(|k, _| new_keys.contains(k));

        RegisterOutcome::Ok
    }

    /// Returns whether there are new ones.
    fn update_tag_keys(
        &mut self,
        tag: SpaceTag,
        new_number: u64,
        new_keys: &BTreeSet<ConnectionKey>,
        disk_ops: &mut Vec<DiskOp>,
        cut_off: &mut CutOff,
    ) -> bool {
        let old_keys = self.tags[&tag].keys.clone();
        let added: Vec<ConnectionKey> = new_keys.difference(&old_keys).copied().collect();
        let removed: Vec<ConnectionKey> = old_keys.difference(new_keys).copied().collect();

        let has_new = !added.is_empty();
        if has_new {
            self.tidy_tag(tag, disk_ops);
        }
        for k in added {
            self.inc_key_ref(k);
        }
        let record = {
            let entry = self.tags.get_mut(&tag).unwrap();
            entry.list_number = new_number;
            entry.keys = new_keys.clone();
            entry.to_record()
        };
        for &k in &removed {
            self.dec_key_ref(k, cut_off);
            self.end_news(k, tag, cut_off);
        }
        disk_ops.push(DiskOp::PutSpace(record));

        if !removed.is_empty() {
            self.cleanup_after_removed_keys(tag, &removed, disk_ops);
        }
        has_new
    }

    fn intersect_superseded_tag(
        &mut self,
        tag: SpaceTag,
        allowed: &BTreeSet<ConnectionKey>,
        disk_ops: &mut Vec<DiskOp>,
        cut_off: &mut CutOff,
    ) {
        let old_keys = self.tags[&tag].keys.clone();
        let kept: BTreeSet<ConnectionKey> = old_keys.intersection(allowed).copied().collect();
        let removed: Vec<ConnectionKey> = old_keys.difference(&kept).copied().collect();

        if kept.is_empty() {
            let space_id = self.tags[&tag].space_id;
            self.retire_tag(tag, None, disk_ops, cut_off);
            self.spaces
                .get_mut(&space_id)
                .unwrap()
                .superseded_tags
                .retain(|&t| t != tag);
            return;
        }

        let record = {
            let entry = self.tags.get_mut(&tag).unwrap();
            entry.keys = kept;
            entry.to_record()
        };
        for &k in &removed {
            self.dec_key_ref(k, cut_off);
        }
        disk_ops.push(DiskOp::PutSpace(record));

        if !removed.is_empty() {
            self.cleanup_after_removed_keys(tag, &removed, disk_ops);
        }
    }

    /// When `caller` performs any authorized call on `target_tag`, `caller` proves it possesses
    /// the key for `target_tag` and therefore no longer needs any strictly older superseded tag.
    fn transition_ancestors(
        &mut self,
        caller: ConnectionKey,
        target_tag: SpaceTag,
        disk_ops: &mut Vec<DiskOp>,
        cut_off: &mut CutOff,
    ) {
        let space_id = self.tags[&target_tag].space_id;
        let ancestors: Vec<SpaceTag> = {
            let space = &self.spaces[&space_id];
            if target_tag == space.head_tag {
                space.superseded_tags.clone()
            } else if let Some(pos) = space.superseded_tags.iter().position(|&t| t == target_tag) {
                space.superseded_tags[..pos].to_vec()
            } else {
                Vec::new()
            }
        };

        for anc in ancestors {
            if !self.tags[&anc].keys.contains(&caller) {
                continue;
            }
            let remaining_empty = {
                let entry = self.tags.get_mut(&anc).unwrap();
                entry.keys.remove(&caller);
                entry.keys.is_empty()
            };
            self.dec_key_ref(caller, cut_off);

            if remaining_empty {
                self.retire_tag(anc, None, disk_ops, cut_off);
                self.spaces
                    .get_mut(&space_id)
                    .unwrap()
                    .superseded_tags
                    .retain(|&t| t != anc);
            } else {
                let record = self.tags[&anc].to_record();
                disk_ops.push(DiskOp::PutSpace(record));
                self.cleanup_after_removed_keys(anc, &[caller], disk_ops);
            }
        }
    }

    /// Forget what `removed` devices have confirmed. Nobody waits any more for the pieces that waited
    /// only for them.
    fn cleanup_after_removed_keys(
        &mut self,
        tag: SpaceTag,
        removed: &[ConnectionKey],
        disk_ops: &mut Vec<DiskOp>,
    ) {
        let tag_entry = self.tags.get_mut(&tag).unwrap();
        for &device in removed {
            if tag_entry.done.remove(&device).is_some() {
                disk_ops.push(DiskOp::DeleteDone { tag, device });
            }
        }
        self.note_leftovers(tag, removed.iter().copied());
    }

    // -------------------------------------------------------------------------
    // Pieces that nobody waits for any more
    // -------------------------------------------------------------------------

    /// Remember which pieces of a tag can go: those for all, and those for each of `devices`.
    fn note_leftovers(&mut self, tag: SpaceTag, devices: impl IntoIterator<Item = ConnectionKey>) {
        let tag_entry = &self.tags[&tag];
        for device in devices.into_iter().map(Some).chain([None]) {
            if !tag_entry.leftovers(device, 1).is_empty() {
                self.leftovers.insert((tag, device));
            }
        }
    }

    /// Whether [`Shelf::tidy`] has something to do.
    pub fn has_leftovers(&self) -> bool {
        !self.leftovers.is_empty()
    }

    /// Delete at most so many pieces that nobody waits for any more.
    ///
    /// One confirmation can be the last one for a million pieces. If they all went at once, nobody
    /// else would be served meanwhile.
    pub fn tidy(&mut self, most: usize) -> Vec<DiskOp> {
        let mut disk_ops = Vec::new();
        while let Some(&(tag, device)) = self.leftovers.first()
            && disk_ops.len() < most
        {
            self.tidy_one(tag, device, most - disk_ops.len(), &mut disk_ops);
        }
        disk_ops
    }

    fn tidy_one(
        &mut self,
        tag: SpaceTag,
        device: Option<ConnectionKey>,
        most: usize,
        disk_ops: &mut Vec<DiskOp>,
    ) {
        let of = |shelf: &Self, most| {
            let tag_entry = shelf.tags.get(&tag);
            tag_entry.map_or(vec![], |entry| entry.leftovers(device, most))
        };
        for pid in of(self, most) {
            self.remove_variant(pid, disk_ops);
        }
        if of(self, 1).is_empty() {
            self.leftovers.remove(&(tag, device));
        }
    }

    /// Before a tag gets new keys. Otherwise the pieces would wait again, for the new devices.
    fn tidy_tag(&mut self, tag: SpaceTag, disk_ops: &mut Vec<DiskOp>) {
        let of_tag = (self.leftovers.iter()).filter(|(of, _)| *of == tag);
        let of_tag: Vec<_> = of_tag.map(|&(_, device)| device).collect();
        for device in of_tag {
            self.tidy_one(tag, device, usize::MAX, disk_ops);
        }
    }

    /// Delete leftovers of an account while `needed`, which gets the space of the next one.
    fn remove_leftovers_while(
        &mut self,
        account: AccountKey,
        disk_ops: &mut Vec<DiskOp>,
        needed: impl Fn(&Self, u64) -> bool,
    ) {
        if self.leftovers.is_empty() {
            return;
        }
        let of_account = self.leftovers.iter().filter_map(|&(tag, device)| {
            let tag_entry = self.tags.get(&tag)?;
            (tag_entry.account == account).then_some((tag, device, tag_entry.space_id))
        });
        let of_account: Vec<_> = of_account.collect();
        for (tag, device, space_id) in of_account {
            while self.leftovers.contains(&(tag, device)) && needed(self, space_id) {
                self.tidy_one(tag, device, 1, disk_ops);
            }
        }
    }

    /// Whether `sender` may not begin another stream like this one in the space for now.
    fn lacks_streams(
        &self,
        space_id: u64,
        sender: ConnectionKey,
        stream: StreamRef,
        limits: &AccountLimits,
    ) -> bool {
        let space = &self.spaces[&space_id];
        let of_sender = space.shares.get(&sender).map_or(0, |share| share.streams);
        let is_for_all = stream.kind.recipient().is_none();
        space.stream_count >= limits.max_streams_per_space
            || (is_for_all && space.streams_for_all >= most_streams_for_all(limits))
            || of_sender >= most_streams_of_one(limits)
    }

    /// Whether `sender` would have too many bytes in protected streams, with so many more.
    fn lacks_bytes(
        &self,
        space_id: u64,
        sender: ConnectionKey,
        stream: StreamRef,
        more: u64,
        limits: &AccountLimits,
    ) -> bool {
        if stream.kind == StreamKind::Numbered || more == 0 {
            return false;
        }
        let space = &self.spaces[&space_id];
        let in_space = (space.shares.get(&sender)).map_or(0, |share| share.protected_bytes);
        let in_account = (self.accounts[&space.account].protected_by.get(&sender)).copied();
        let most = most_protected_bytes_of_one;
        in_space.saturating_add(more) > most(limits.effective_space_bytes())
            || in_account.unwrap_or(0).saturating_add(more) > most(limits.max_bytes)
    }

    /// Delete the leftovers that a new piece would meet in its stream.
    fn remove_leftovers_at(
        &mut self,
        tag: SpaceTag,
        stream: StreamRef,
        number: u64,
        disk_ops: &mut Vec<DiskOp>,
    ) {
        let device = stream.kind.recipient();
        if !self.leftovers.contains(&(tag, device)) {
            return;
        }
        let tag_entry = &self.tags[&tag];
        let end = match device {
            Some(device) => tag_entry.done.get(&device).copied().unwrap_or(0),
            None => tag_entry.done_by_all(),
        };
        let Some(stream_entry) = tag_entry.streams.get(&stream) else {
            return;
        };
        let numbers = match stream.kind {
            StreamKind::Latest => 0..=u64::MAX,
            StreamKind::Numbered | StreamKind::ForDevice(_) => number..=number,
        };
        let mut gone = Vec::new();
        for (&number, variants) in stream_entry.pieces.range(numbers) {
            for v in variants.iter().filter(|v| v.position <= end) {
                let sender = v.sender;
                gone.push(PieceId {
                    tag,
                    stream,
                    number,
                    sender,
                });
            }
        }
        for pid in gone {
            self.remove_variant(pid, disk_ops);
        }
    }

    fn retire_tag(
        &mut self,
        tag: SpaceTag,
        new_list_number: Option<u64>,
        disk_ops: &mut Vec<DiskOp>,
        cut_off: &mut CutOff,
    ) {
        let (old_keys, old_exp, record) = {
            let entry = self.tags.get_mut(&tag).unwrap();
            for device in std::mem::take(&mut entry.done).into_keys() {
                disk_ops.push(DiskOp::DeleteDone { tag, device });
            }
            let old_keys: Vec<ConnectionKey> = entry.keys.iter().copied().collect();
            let old_exp = entry.expires_at_ms.take();
            entry.keys.clear();
            entry.retired = true;
            if let Some(n) = new_list_number {
                entry.list_number = n;
            }
            (old_keys, old_exp, entry.to_record())
        };
        if let Some(exp) = old_exp {
            self.tag_expiry_index.remove(&(exp, tag));
        }
        for k in old_keys {
            self.dec_key_ref(k, cut_off);
            // Only the newest tag of a space can get keys again.
            if record.replaced_by.is_none() {
                self.end_news(k, tag, cut_off);
            }
        }
        disk_ops.push(DiskOp::PutSpace(record));
        let targets = self.tags[&tag].targets();
        self.note_leftovers(tag, targets);
    }

    fn expire_inner(&mut self, now_ms: u64, disk_ops: &mut Vec<DiskOp>, cut_off: &mut CutOff) {
        // Expire pieces whose 30-day retention window has elapsed.
        while let Some(&(stored_at_ms, insert_seq, pid)) = self.expiry_index.first() {
            if now_ms < stored_at_ms.saturating_add(MAX_RETENTION_MS) {
                break;
            }
            let _ = insert_seq;
            self.remove_variant(pid, disk_ops);
        }

        // Expire superseded tags whose 30-day transition window has elapsed.
        while let Some(&(expires_at_ms, tag)) = self.tag_expiry_index.first() {
            if now_ms < expires_at_ms {
                break;
            }
            self.tag_expiry_index.remove(&(expires_at_ms, tag));
            if let Some(entry) = self.tags.get(&tag)
                && !entry.retired
            {
                let space_id = entry.space_id;
                self.retire_tag(tag, None, disk_ops, cut_off);
                self.spaces
                    .get_mut(&space_id)
                    .unwrap()
                    .superseded_tags
                    .retain(|&t| t != tag);
            }
        }
    }

    fn has_identical_variant(
        &self,
        tag: SpaceTag,
        stream: StreamRef,
        number: u64,
        hash: &[u8; 32],
    ) -> bool {
        self.tags
            .get(&tag)
            .and_then(|entry| entry.streams.get(&stream)?.pieces.get(&number))
            .is_some_and(|variants| variants.iter().any(|v| v.hash == *hash))
    }

    fn insert_variant(
        &mut self,
        tag: SpaceTag,
        stream: StreamRef,
        number: u64,
        variant: Variant,
        bytes: Vec<u8>,
        disk_ops: &mut Vec<DiskOp>,
    ) {
        let piece_len = u64::from(variant.size);
        let stored_at_ms = variant.stored_at_ms;
        let insert_seq = variant.insert_seq;
        let pid = PieceId {
            tag,
            stream,
            number,
            sender: variant.sender,
        };
        let record = variant.record(tag, stream, number);

        let tag_entry = self.tags.get_mut(&tag).unwrap();
        tag_entry.index(variant.position, pid);
        let space_id = tag_entry.space_id;
        let account = tag_entry.account;
        let stream_entry = tag_entry.streams.entry(stream).or_default();
        let is_only = stream_entry.pieces.is_empty();
        let variants = stream_entry.pieces.entry(number).or_default();
        variants.push(variant);
        variants.sort_by_key(|v| v.sender);
        let of_sender = stream_entry.senders.entry(pid.sender).or_default();
        *of_sender += 1;
        let is_only_of_sender = *of_sender == 1;

        self.expiry_index.insert((stored_at_ms, insert_seq, pid));

        let counted = Counted {
            pid,
            size: piece_len,
            stored_at_ms,
            insert_seq,
            is_only,
            is_only_of_sender,
        };
        self.spaces.get_mut(&space_id).unwrap().add(&counted);
        self.accounts.get_mut(&account).unwrap().add(&counted);

        disk_ops.push(DiskOp::PutPiece(record, bytes));
    }

    fn remove_variant(&mut self, pid: PieceId, disk_ops: &mut Vec<DiskOp>) {
        self.remove_variant_inner(pid, true, disk_ops);
    }

    fn remove_variant_inner(
        &mut self,
        pid: PieceId,
        update_account_and_space: bool,
        disk_ops: &mut Vec<DiskOp>,
    ) {
        let (space_id, account, counted) = {
            let Some(tag_entry) = self.tags.get_mut(&pid.tag) else {
                return;
            };
            let space_id = tag_entry.space_id;
            let account = tag_entry.account;
            let Some(stream_entry) = tag_entry.streams.get_mut(&pid.stream) else {
                return;
            };
            let Some(variants) = stream_entry.pieces.get_mut(&pid.number) else {
                return;
            };
            let Some(pos) = variants.iter().position(|v| v.sender == pid.sender) else {
                return;
            };
            let removed = variants.remove(pos);
            if variants.is_empty() {
                stream_entry.pieces.remove(&pid.number);
            }
            let of_sender = (stream_entry.senders.get_mut(&pid.sender)).expect("has brought this");
            *of_sender -= 1;
            let is_only_of_sender = *of_sender == 0;
            if is_only_of_sender {
                stream_entry.senders.remove(&pid.sender);
            }
            let is_only = stream_entry.pieces.is_empty();
            if is_only {
                tag_entry.streams.remove(&pid.stream);
            }
            match pid.stream.kind {
                StreamKind::ForDevice(target) => {
                    tag_entry.for_one.remove(&(target, removed.position));
                }
                StreamKind::Numbered | StreamKind::Latest => {
                    tag_entry.for_all.remove(&removed.position);
                }
            }
            let counted = Counted {
                pid,
                size: u64::from(removed.size),
                stored_at_ms: removed.stored_at_ms,
                insert_seq: removed.insert_seq,
                is_only,
                is_only_of_sender,
            };
            (space_id, account, counted)
        };

        self.expiry_index
            .remove(&(counted.stored_at_ms, counted.insert_seq, pid));

        if update_account_and_space {
            if let Some(space) = self.spaces.get_mut(&space_id) {
                space.remove(&counted);
            }
            if let Some(acct) = self.accounts.get_mut(&account) {
                acct.remove(&counted);
            }
        }

        disk_ops.push(DiskOp::DeletePiece {
            tag: pid.tag,
            stream: pid.stream,
            number: pid.number,
            sender: pid.sender,
        });
    }

    fn collect_tag_piece_ids(&self, tag: SpaceTag) -> Vec<PieceId> {
        let Some(tag_entry) = self.tags.get(&tag) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (&stream, stream_entry) in &tag_entry.streams {
            for (&number, variants) in &stream_entry.pieces {
                for v in variants {
                    out.push(PieceId {
                        tag,
                        stream,
                        number,
                        sender: v.sender,
                    });
                }
            }
        }
        out
    }

    fn inc_key_ref(&mut self, key: ConnectionKey) {
        *self.key_refcounts.entry(key).or_insert(0) += 1;
    }

    fn dec_key_ref(&mut self, key: ConnectionKey, cut_off: &mut CutOff) {
        if let Some(count) = self.key_refcounts.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                self.key_refcounts.remove(&key);
                cut_off.devices.push(key);
            }
        }
    }

    /// A device was taken off the list of a tag. Without a connection, it gets no news anyway.
    fn end_news(&self, key: ConnectionKey, tag: SpaceTag, cut_off: &mut CutOff) {
        if self.is_key_registered(key) {
            cut_off.news.push((key, tag));
        }
    }

    /// Assert every internal counter, index, and refcount matches the stored state from scratch.
    pub fn assert_invariants(&self) {
        let mut expected_refcounts: BTreeMap<ConnectionKey, u32> = BTreeMap::new();
        let mut expected_expiry: BTreeSet<(u64, u64, PieceId)> = BTreeSet::new();
        let mut expected_tag_expiry: BTreeSet<(u64, SpaceTag)> = BTreeSet::new();
        let mut expected_space_bytes: BTreeMap<u64, (u64, u64, u32)> = BTreeMap::new();
        let mut expected_acct_bytes: BTreeMap<AccountKey, (u64, u64, u32)> = BTreeMap::new();
        let mut expected_for_all_streams: BTreeMap<u64, u32> = BTreeMap::new();
        let mut expected_shares: BTreeMap<u64, BTreeMap<ConnectionKey, Share>> = BTreeMap::new();
        let mut expected_protected: BTreeMap<AccountKey, BTreeMap<ConnectionKey, u64>> =
            BTreeMap::new();

        for (&acct_key, acct) in &self.accounts {
            expected_acct_bytes.insert(acct_key, (0, 0, 0));
            let _ = acct;
        }
        for &space_id in self.spaces.keys() {
            expected_space_bytes.insert(space_id, (0, 0, 0));
        }

        for (&tag, tag_entry) in &self.tags {
            assert_eq!(tag_entry.tag, tag);
            if tag_entry.retired {
                assert!(tag_entry.keys.is_empty());
                assert!(tag_entry.expires_at_ms.is_none());
                assert!(tag_entry.done.is_empty());
            }
            for (device, &done) in &tag_entry.done {
                assert!(tag_entry.keys.contains(device));
                assert!(done > 0 && done <= tag_entry.newest);
            }
            for device in tag_entry.targets().into_iter().map(Some).chain([None]) {
                assert!(
                    tag_entry.leftovers(device, 1).is_empty()
                        || self.leftovers.contains(&(tag, device)),
                    "a piece that nobody waits for stays"
                );
            }
            let mut expected_for_all = BTreeMap::new();
            let mut expected_for_one = BTreeMap::new();
            for &k in &tag_entry.keys {
                *expected_refcounts.entry(k).or_insert(0) += 1;
            }
            if tag_entry.replaced_by.is_some() && !tag_entry.retired {
                let exp = tag_entry.expires_at_ms.expect("superseded tag has expiry");
                expected_tag_expiry.insert((exp, tag));
            }
            let space_entry = expected_space_bytes.get_mut(&tag_entry.space_id).unwrap();
            let acct_entry = expected_acct_bytes.get_mut(&tag_entry.account).unwrap();
            let shares = expected_shares.entry(tag_entry.space_id).or_default();
            for (&stream, stream_entry) in &tag_entry.streams {
                assert!(!stream_entry.pieces.is_empty());
                space_entry.2 += 1;
                if stream.kind.recipient().is_none() {
                    *expected_for_all_streams
                        .entry(tag_entry.space_id)
                        .or_default() += 1;
                }
                let mut by_sender = BTreeMap::new();
                for v in stream_entry.pieces.values().flatten() {
                    *by_sender.entry(v.sender).or_default() += 1;
                    let share = shares.entry(v.sender).or_default();
                    if stream.kind != StreamKind::Numbered {
                        share.protected_bytes += u64::from(v.size);
                        *expected_protected
                            .entry(tag_entry.account)
                            .or_default()
                            .entry(v.sender)
                            .or_default() += u64::from(v.size);
                    }
                }
                for sender in by_sender.keys() {
                    shares.get_mut(sender).unwrap().streams += 1;
                }
                assert_eq!(stream_entry.senders, by_sender);
                if stream.kind == StreamKind::Latest {
                    let mut senders = BTreeSet::new();
                    for variants in stream_entry.pieces.values() {
                        for v in variants {
                            assert!(senders.insert(v.sender));
                        }
                    }
                    assert!(senders.len() <= MAX_VARIANTS_PER_NUMBER);
                }
                for (&number, variants) in &stream_entry.pieces {
                    assert!(!variants.is_empty() && variants.len() <= MAX_VARIANTS_PER_NUMBER);
                    for pair in variants.windows(2) {
                        assert!(pair[0].sender < pair[1].sender);
                    }
                    for v in variants {
                        let len = u64::from(v.size);
                        space_entry.0 += len;
                        acct_entry.0 += len;
                        if stream.kind == StreamKind::Numbered {
                            space_entry.1 += len;
                            acct_entry.1 += len;
                        }
                        let pid = PieceId {
                            tag,
                            stream,
                            number,
                            sender: v.sender,
                        };
                        expected_expiry.insert((v.stored_at_ms, v.insert_seq, pid));
                        assert!(v.position > 0 && v.position <= tag_entry.newest);
                        if let StreamKind::ForDevice(target) = stream.kind {
                            expected_for_one.insert((target, v.position), pid);
                        } else {
                            expected_for_all.insert(v.position, pid);
                        }
                    }
                }
            }
            assert_eq!(tag_entry.for_all, expected_for_all);
            assert_eq!(tag_entry.for_one, expected_for_one);
        }

        for (&space_id, space) in &self.spaces {
            let (bytes, numbered, streams) = expected_space_bytes[&space_id];
            assert_eq!(space.bytes_used, bytes, "space {space_id} bytes_used");
            assert_eq!(
                space.numbered_bytes, numbered,
                "space {space_id} numbered_bytes"
            );
            assert_eq!(space.stream_count, streams, "space {space_id} stream_count");
            let for_all = expected_for_all_streams.remove(&space_id).unwrap_or(0);
            assert_eq!(space.streams_for_all, for_all, "space {space_id}");
            let shares = expected_shares.remove(&space_id).unwrap_or_default();
            assert_eq!(space.shares, shares, "space {space_id} shares");
            if space.active {
                expected_acct_bytes.get_mut(&space.account).unwrap().2 += 1;
            }
        }

        let mut open_count = 0u32;
        for (&acct_key, acct) in &self.accounts {
            if acct.record.origin == AccountOrigin::OpenRegistration {
                open_count += 1;
            }
            let (bytes, numbered, active_spaces) = expected_acct_bytes[&acct_key];
            assert_eq!(acct.bytes_used, bytes, "account bytes_used");
            assert_eq!(acct.numbered_bytes, numbered, "account numbered_bytes");
            let protected = expected_protected.remove(&acct_key).unwrap_or_default();
            assert_eq!(acct.protected_by, protected, "account protected_by");
            assert_eq!(acct.active_spaces, active_spaces, "account active_spaces");
        }
        assert_eq!(self.open_account_count, open_count);
        assert_eq!(self.key_refcounts, expected_refcounts);
        assert_eq!(self.expiry_index, expected_expiry);
        assert_eq!(self.tag_expiry_index, expected_tag_expiry);
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use super::*;
    use crate::StreamId;
    use crate::account::{AccountSecret, ConnectionSecret, NextSigner};

    fn addr(ip: [u8; 4]) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), 4433)
    }

    fn key(seed: u8) -> ConnectionKey {
        ConnectionSecret::from_seed([seed; 32]).public()
    }

    fn acct(seed: u8) -> AccountSecret {
        AccountSecret::from_seed([seed; 32])
    }

    /// Contents by their hash, because the shelf has no more than that.
    #[derive(Debug, PartialEq)]
    struct Hash([u8; 32]);

    impl<const N: usize> From<&[u8; N]> for Hash {
        fn from(bytes: &[u8; N]) -> Self {
            Self(*blake3::hash(bytes).as_bytes())
        }
    }

    fn found(outcome: Found) -> Vec<(u64, Hash)> {
        let Found::Pieces(pieces) = outcome else {
            panic!("unknown");
        };
        pieces.iter().map(|p| (p.number, Hash(p.hash))).collect()
    }

    fn setup_two_devices() -> (Shelf, AccountSecret, ConnectionKey, ConnectionKey, SpaceTag) {
        let mut shelf = Shelf::default();
        let account = acct(1);
        let ana = key(10);
        let bob = key(20);
        let tag = SpaceTag([7; 32]);
        shelf
            .add_account(account.public(), None, AccountLimits::default(), 0)
            .unwrap();
        let list = SpaceList::sign(&account, tag, 1, vec![ana, bob], None).unwrap();
        assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);
        (shelf, account, ana, bob, tag)
    }

    /// An owner does not know the connection of everybody yet.
    #[test]
    fn a_list_that_only_adds_takes_nobody_off() {
        use RegisterOutcome::{Added, LimitReached, Ok};
        let (mut shelf, account, ana, bob, tag) = setup_two_devices();
        let (eva, next) = (key(30), SpaceTag([8; 32]));
        let list = |tag, number, keys, before, adds_only| {
            let id = account.public();
            SpaceList::sign_as(id, vec![], &account, tag, number, keys, before, adds_only).unwrap()
        };
        let has = |shelf: &Shelf, key, tag| shelf.authorize_tag(key, tag).is_some();
        let result = shelf.register(list(tag, 2, vec![ana, eva], None, true), 0);
        assert_eq!(result.outcome, Added);
        assert!(result.cut_off.is_empty());
        assert!([ana, bob, eva].iter().all(|&key| has(&shelf, key, tag)));
        // Nothing new for the server, also if nobody is in it.
        let result = shelf.register(list(tag, 3, vec![], None, true), 0);
        assert_eq!(result.outcome, Ok);
        assert!([ana, bob, eva].iter().all(|&key| has(&shelf, key, tag)));

        // All of them together count.
        let most = AccountLimits {
            max_keys_per_space: 3,
            ..AccountLimits::default()
        };
        (shelf.set_account_limits(account.public(), most, 0)).unwrap();
        let result = shelf.register(list(tag, 4, vec![key(40)], None, true), 0);
        assert_eq!(result.outcome, LimitReached);
        assert!(!has(&shelf, key(40), tag));

        // For the next name only those count who are in the list, because somebody was removed.
        let result = shelf.register(list(next, 5, vec![ana, eva], Some(tag), true), 0);
        assert_eq!(result.outcome, Ok);
        assert!(has(&shelf, eva, next) && !has(&shelf, bob, next));
        // And whoever knows all can still take somebody off.
        let result = shelf.register(list(next, 6, vec![ana], None, false), 0);
        assert_eq!(result.outcome, Ok);
        assert!(!has(&shelf, eva, next));
        shelf.assert_invariants();
    }

    /// A space whose lists more than one key can sign, one after the other.
    #[test]
    fn a_key_that_was_replaced_signs_nothing_anymore() {
        use RegisterOutcome::{Added, Ok, Refused};
        let [account, first, second, third, fork] =
            [1, 2, 3, 4, 5].map(|n| AccountSecret::from_seed([n; 32]));
        let [ana, bob] = [11, 12].map(|n| ConnectionSecret::from_seed([n; 32]).public());
        let chain = [
            NextSigner::first(&account, first.public()),
            NextSigner::after(&first, second.public()),
            NextSigner::after(&second, third.public()),
        ];
        let [tag, next, other] = [21, 22, 23].map(|n| SpaceTag([n; 32]));
        let mut shelf = Shelf::new(RegistrationPolicy::default());
        let limits = AccountLimits::default();
        (shelf.add_account(account.public(), None, limits, 1)).unwrap();
        // With an even number, Bob is in it too.
        let sign = |signers: &[NextSigner], secret: &AccountSecret, tag, number, before| {
            let keys = match number % 2 {
                0 => vec![ana, bob],
                _ => vec![ana],
            };
            let (account, signers) = (account.public(), signers.to_vec());
            SpaceList::sign_as(account, signers, secret, tag, number, keys, before, false).unwrap()
        };
        let says = |shelf: &mut Shelf, list| shelf.register(list, 2).outcome;

        let list = sign(&chain[..1], &first, tag, 11, None);
        assert_eq!(says(&mut shelf, list), Ok);
        // The account pays for it, and has no other rights.
        assert_eq!(
            says(&mut shelf, sign(&[], &account, tag, 12, None)),
            Refused
        );
        // Whoever had the first key wants to stay the last one.
        let most = u64::MAX - 1;
        let list = sign(&chain[..1], &first, tag, most, None);
        assert_eq!(says(&mut shelf, list), Added);

        // A list that the server refuses for another reason changes nothing.
        let list = sign(&chain[..2], &second, next, 13, Some(other));
        assert_eq!(says(&mut shelf, list), Refused);
        let known = &shelf.accounts[&account.public()].record.signers;
        assert_eq!(known[&first.public()].place, 1);

        // The next key counts, whatever the number is, and for the next name too.
        let result = shelf.register(sign(&chain[..2], &second, tag, 1, None), 2);
        assert_eq!(result.outcome, Ok);
        assert_eq!(result.cut_off.devices, [bob]);
        let saved = |op: &DiskOp| matches!(op, DiskOp::PutAccount(it) if it.signers.len() == 1);
        assert!(result.disk_ops.iter().any(saved));
        let forked = [chain[0], NextSigner::after(&first, fork.public())];
        for has_third in [false, true] {
            if has_third {
                let list = sign(&chain, &third, next, 1, Some(tag));
                assert_eq!(says(&mut shelf, list), Ok);
                let list = sign(&chain[..2], &second, next, most, None);
                assert_eq!(says(&mut shelf, list), Refused);
            }
            for tag in [tag, next, other] {
                let old = sign(&chain[..1], &first, tag, most, None);
                let forked = sign(&forked, &fork, tag, most, None);
                assert_eq!(says(&mut shelf, old), Refused);
                assert_eq!(says(&mut shelf, forked), Refused);
            }
        }

        // Another space of the same account has nothing to do with it.
        let own = [NextSigner::first(&account, fork.public())];
        assert_eq!(
            says(&mut shelf, sign(&own, &fork, next, most, None)),
            Refused
        );
        assert_eq!(says(&mut shelf, sign(&own, &fork, other, 1, None)), Ok);
    }

    #[test]
    fn basic_put_list_get_done_and_delete() {
        let (mut shelf, _, ana, bob, tag) = setup_two_devices();
        let log = StreamRef::numbered(StreamId::derive(tag, "log", &[1]));

        let put = shelf.put(
            ana,
            PutRequest {
                tag,
                stream: log,
                number: 18,
                bytes: b"cipher18".to_vec(),
            },
            100,
        );
        assert_eq!(put.outcome, PutOutcome::Ok);
        let news = put.notify.unwrap();
        assert_eq!(news.recipients, vec![ana.min(bob), ana.max(bob)]);
        assert_eq!((news.item.position, news.item.number), (1, 18));
        assert_eq!(news.item.bytes.as_deref(), Some(&b"cipher18"[..]));
        assert_eq!(shelf.total_bytes_used(), 8);

        // Ana already has it, so List with have=0 still shows it (waiting for Bob), while List
        // with have=18 hides it.
        assert_eq!(
            shelf
                .list(bob, ListRequest { tag, have: vec![] }, 101)
                .outcome,
            ListOutcome::Streams {
                position: 1,
                streams: vec![StreamRange {
                    stream: log,
                    first: 18,
                    last: 18,
                }]
            }
        );
        assert_eq!(
            shelf
                .list(
                    bob,
                    ListRequest {
                        tag,
                        have: vec![(log, 18)]
                    },
                    101
                )
                .outcome,
            ListOutcome::Streams {
                position: 1,
                streams: vec![]
            }
        );

        let got = shelf.get(
            bob,
            GetRequest {
                tag,
                stream: log,
                from: 18,
                max_bytes: 1024,
            },
            102,
        );
        assert_eq!(found(got.outcome), [(18, b"cipher18".into())]);

        let done = |position| DoneRequest { tag, position };
        assert_eq!(shelf.done(bob, done(2), 103).outcome, DoneOutcome::Refused);
        assert_eq!(shelf.done(bob, done(1), 103).outcome, DoneOutcome::Ok);
        assert_eq!(shelf.total_bytes_used(), 8, "Ana has not confirmed");
        assert!(shelf.tidy(9).is_empty());
        assert_eq!(shelf.done(ana, done(1), 103).outcome, DoneOutcome::Ok);
        assert_eq!(shelf.tidy(9).len(), 1);
        assert_eq!(shelf.total_bytes_used(), 0);
        assert_eq!(
            shelf
                .list(bob, ListRequest { tag, have: vec![] }, 104)
                .outcome,
            ListOutcome::Streams {
                position: 1,
                streams: vec![]
            }
        );
        shelf.assert_invariants();
    }

    #[test]
    fn a_device_that_comes_back_to_the_list_has_confirmed_nothing() {
        let (mut shelf, account, ana, bob, tag) = setup_two_devices();
        let eva = key(30);
        // Bob is in another space too, so he would stay connected.
        let other = SpaceTag([8; 32]);
        let list = SpaceList::sign(&account, other, 1, vec![bob], None).unwrap();
        assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);

        let stream = StreamRef::numbered(StreamId::derive(tag, "log", &[1]));
        let put = |number| PutRequest {
            tag,
            stream,
            number,
            bytes: vec![number as u8; 10],
        };
        assert_eq!(shelf.put(ana, put(1), 1).outcome, PutOutcome::Ok);
        let done = |position| DoneRequest { tag, position };
        assert_eq!(shelf.done(bob, done(1), 2).outcome, DoneOutcome::Ok);

        let without_bob = SpaceList::sign(&account, tag, 2, vec![ana, eva], None).unwrap();
        let removed = shelf.register(without_bob, 3);
        let news = vec![(bob, tag)];
        let devices = vec![];
        assert_eq!(removed.cut_off, CutOff { devices, news });
        assert_eq!(shelf.put(ana, put(2), 4).outcome, PutOutcome::Ok);
        let with_bob = SpaceList::sign(&account, tag, 3, vec![ana, bob], None).unwrap();
        assert_eq!(shelf.register(with_bob, 5).outcome, RegisterOutcome::Added);

        assert_eq!(shelf.done(ana, done(2), 6).outcome, DoneOutcome::Ok);
        shelf.tidy(9);
        assert_eq!(shelf.total_pieces(), 2, "Bob needs both");
        assert_eq!(shelf.done(bob, done(2), 7).outcome, DoneOutcome::Ok);
        shelf.tidy(9);
        assert_eq!(shelf.total_pieces(), 0);
        shelf.assert_invariants();
    }

    #[test]
    fn a_second_content_has_its_own_position_and_is_told() {
        let (mut shelf, _, ana, bob, tag) = setup_two_devices();
        let stream = StreamRef::numbered(StreamId::derive(tag, "log", &[1]));
        for (position, device) in [(1, ana), (2, bob)] {
            let put = PutRequest {
                tag,
                stream,
                number: 5,
                bytes: vec![position as u8; 10],
            };
            let item = shelf.put(device, put, 1).notify.unwrap().item;
            assert_eq!((item.position, item.sender), (position, device));
        }
        let done = |position| DoneRequest { tag, position };
        for device in [ana, bob] {
            assert_eq!(shelf.done(device, done(1), 2).outcome, DoneOutcome::Ok);
        }
        shelf.tidy(9);
        assert_eq!(shelf.total_pieces(), 1, "the second one still waits");
        shelf.assert_invariants();
    }

    #[test]
    fn many_pieces_go_in_portions_and_never_come_back() {
        let (mut shelf, account, ana, bob, tag) = setup_two_devices();
        let eva = key(30);
        let log = StreamRef::numbered(StreamId::derive(tag, "log", &[1]));
        let wrap = StreamRef::for_device(StreamId::derive(tag, "wrap", &[1]), bob);
        let put = |stream, number| PutRequest {
            tag,
            stream,
            number,
            bytes: vec![number as u8; 10],
        };
        let fill = |shelf: &mut Shelf| {
            for number in 1..=10 {
                let stream = if number <= 7 { log } else { wrap };
                let outcome = shelf.put(ana, put(stream, number), 1).outcome;
                assert_eq!(outcome, PutOutcome::Ok);
            }
        };
        fill(&mut shelf);
        let done = |position| DoneRequest { tag, position };
        assert_eq!(shelf.done(ana, done(10), 2).outcome, DoneOutcome::Ok);
        assert!(!shelf.has_leftovers());
        let last = shelf.done(bob, done(10), 2);
        assert_eq!(last.outcome, DoneOutcome::Ok);
        assert_eq!(last.disk_ops.len(), 1, "only the confirmation itself");
        for left in [6, 2] {
            assert_eq!(shelf.tidy(4).len(), 4);
            assert_eq!(shelf.total_pieces(), left);
            assert!(shelf.has_leftovers());
            shelf.assert_invariants();
        }

        // Eva was not there then, so she gets nothing of it.
        let lists = |number, keys| SpaceList::sign(&account, tag, number, keys, None).unwrap();
        let with_eva = lists(2, vec![ana, bob, eva]);
        assert_eq!(shelf.register(with_eva, 3).outcome, RegisterOutcome::Added);
        assert_eq!(shelf.total_pieces(), 0);

        // The space is deleted, and then registered again.
        fill(&mut shelf);
        assert_eq!(
            shelf.register(lists(3, vec![]), 4).outcome,
            RegisterOutcome::Ok
        );
        assert_eq!(shelf.total_pieces(), 10);
        assert_eq!(shelf.tidy(4).len(), 4);
        shelf.assert_invariants();
        let again = lists(4, vec![ana, bob]);
        assert_eq!(shelf.register(again, 5).outcome, RegisterOutcome::Ok);
        assert_eq!(shelf.total_pieces(), 0);
        shelf.tidy(4);
        assert!(!shelf.has_leftovers());
        shelf.assert_invariants();
    }

    #[test]
    fn a_piece_that_nobody_waits_for_does_not_block_its_place() {
        let (mut shelf, _, ana, bob, tag) = setup_two_devices();
        let log = StreamRef::numbered(StreamId::derive(tag, "log", &[1]));
        let latest = StreamRef::latest(StreamId::derive(tag, "contacts", &[1]));
        for (stream, before, after) in [(log, 5, 5), (latest, 9, 3)] {
            let put = |number, byte| PutRequest {
                tag,
                stream,
                number,
                bytes: vec![byte; 10],
            };
            let position = shelf
                .put(ana, put(before, 1), 1)
                .notify
                .unwrap()
                .item
                .position;
            for device in [ana, bob] {
                let done = shelf.done(device, DoneRequest { tag, position }, 2);
                assert_eq!(done.outcome, DoneOutcome::Ok);
            }
            // The server had no time yet to delete it.
            assert!(shelf.has_leftovers());
            let again = shelf.put(ana, put(after, 2), 3);
            assert_eq!(again.outcome, PutOutcome::Ok);
            assert_eq!(again.notify.unwrap().item.position, position + 1);
            shelf.tidy(9);
            assert_eq!(shelf.total_pieces(), 1, "only the new one");
            shelf.assert_invariants();
        }
    }

    /// Mallory brings as much as she may, and much faster than a server would let her.
    #[test]
    fn one_member_cannot_take_the_room_of_the_others() {
        let account = acct(1);
        let [ana, bob, mallory] = [10, 20, 30].map(key);
        let tag = SpaceTag([7; 32]);
        let limits = AccountLimits {
            max_pieces_per_device_hour: u32::MAX,
            max_bytes_per_device_hour: u64::MAX,
            ..AccountLimits::open_registration()
        };
        let id = |what: &str, n: u32| StreamId::derive(tag, what, &n.to_le_bytes());
        let (log, for_bob) = (StreamRef::numbered(id("log", 0)), id("key", 0));
        for (what, size) in [("streams", 1), ("bytes", MAX_MESSAGE_BYTES)] {
            let mut shelf = Shelf::default();
            shelf
                .add_account(account.public(), None, limits, 0)
                .unwrap();
            let list = SpaceList::sign(&account, tag, 1, vec![ana, bob, mallory], None).unwrap();
            assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);
            let mut put = |sender, stream, number, size| {
                let request = PutRequest {
                    tag,
                    stream,
                    number,
                    bytes: vec![number as u8; size],
                };
                shelf.put(sender, request, 1).outcome
            };
            assert_eq!(put(ana, log, 1, 1_000), PutOutcome::Ok);

            let kinds = [StreamRef::latest, StreamRef::numbered, |id| {
                StreamRef::for_device(id, key(20))
            }];
            let mut taken = 0;
            for (n, kind) in (0..).zip(kinds) {
                // `Full`, and not `Refused`: she might be honest and have to try again later.
                let mut outcomes =
                    (0..1_000).map(|i| put(mallory, kind(id(what, 1_000 * n + i)), 1, size));
                let brought = outcomes
                    .by_ref()
                    .take_while(|&it| it == PutOutcome::Ok)
                    .count();
                taken += brought;
                if what == "streams" || n != 1 {
                    assert_eq!(outcomes.next(), Some(PutOutcome::Full), "{what} {n}");
                }
            }
            assert!(taken > 10, "{taken}");

            // The same piece is in the log still, unless newer ones have taken its place.
            assert_eq!(put(ana, log, 2, 1_000), PutOutcome::Ok, "{what}");
            let contact = StreamRef::latest(id("contact", 1));
            assert_eq!(put(ana, contact, 1, 200), PutOutcome::Ok, "{what}");
            let key_for_bob = StreamRef::for_device(for_bob, bob);
            assert_eq!(put(ana, key_for_bob, 1, 200), PutOutcome::Ok, "{what}");
            shelf.assert_invariants();
        }
    }

    /// Everybody together has brought so many streams that there is only room for keys.
    #[test]
    fn the_last_streams_are_for_keys() {
        let account = acct(1);
        let devices: Vec<_> = (10..14).map(key).collect();
        let tag = SpaceTag([7; 32]);
        let mut shelf = Shelf::default();
        let limits = AccountLimits {
            max_streams_per_space: 16,
            ..AccountLimits::default()
        };
        shelf
            .add_account(account.public(), None, limits, 0)
            .unwrap();
        let list = SpaceList::sign(&account, tag, 1, devices.clone(), None).unwrap();
        assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);
        let mut put = |sender, stream| {
            let request = PutRequest {
                tag,
                stream,
                number: 1,
                bytes: vec![1],
            };
            shelf.put(sender, request, 1).outcome
        };
        for n in 0..12u32 {
            let id = StreamId::derive(tag, "changes", &n.to_le_bytes());
            let outcome = put(devices[n as usize % 4], StreamRef::numbered(id));
            assert_eq!(outcome, PutOutcome::Ok, "{n}");
        }
        let id = StreamId::derive(tag, "card", &[]);
        assert_eq!(put(devices[0], StreamRef::latest(id)), PutOutcome::Full);
        // Each device for the one after it.
        for (n, target) in devices.iter().enumerate() {
            let id = StreamId::derive(tag, "key", &target.0);
            let outcome = put(devices[(n + 3) % 4], StreamRef::for_device(id, *target));
            assert_eq!(outcome, PutOutcome::Ok);
        }
        // Now there are 16.
        let id = StreamId::derive(tag, "offer", &[]);
        let outcome = put(devices[1], StreamRef::for_device(id, devices[2]));
        assert_eq!(outcome, PutOutcome::Full);
        shelf.assert_invariants();
    }

    #[test]
    fn eviction_protects_latest_and_for_device_streams() {
        let mut shelf = Shelf::default();
        let account = acct(1);
        let ana = key(10);
        let bob = key(20);
        let tag = SpaceTag([7; 32]);
        let limits = AccountLimits {
            max_bytes: 400,
            max_space_bytes: 400,
            ..AccountLimits::default()
        };
        shelf
            .add_account(account.public(), None, limits, 0)
            .unwrap();
        let list = SpaceList::sign(&account, tag, 1, vec![ana, bob], None).unwrap();
        assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);

        let numbered = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
        let latest = StreamRef::latest(StreamId::derive(tag, "contacts", &[1]));
        let wrap = StreamRef::for_device(StreamId::derive(tag, "wrap", &[1]), bob);

        // 40 bytes protected (`Latest`) + 20 bytes protected (`ForDevice`) = 60 bytes protected.
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream: latest,
                        number: 1,
                        bytes: vec![1; 40],
                    },
                    10
                )
                .outcome,
            PutOutcome::Ok
        );
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream: wrap,
                        number: 1,
                        bytes: vec![2; 20],
                    },
                    20
                )
                .outcome,
            PutOutcome::Ok
        );
        // 340 bytes numbered fills the remaining quota to 400.
        for n in 1..=4 {
            assert_eq!(
                shelf
                    .put(
                        ana,
                        PutRequest {
                            tag,
                            stream: numbered,
                            number: n,
                            bytes: vec![n as u8; 85],
                        },
                        20 + n
                    )
                    .outcome,
                PutOutcome::Ok
            );
        }
        assert_eq!(shelf.total_bytes_used(), 400);

        // Adding a 250-byte numbered piece evicts the oldest numbered pieces (1, 2, 3 = 255 bytes),
        // keeping piece 4 and both protected streams untouched.
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream: numbered,
                        number: 5,
                        bytes: vec![5; 250],
                    },
                    30
                )
                .outcome,
            PutOutcome::Ok
        );
        assert_eq!(shelf.total_bytes_used(), 395);
        // `List` reports `first = 4` so Bob sees pieces 1..=3 were evicted.
        let listed = shelf
            .list(bob, ListRequest { tag, have: vec![] }, 31)
            .outcome;
        let ListOutcome::Streams {
            streams: ranges, ..
        } = listed
        else {
            panic!("expected streams");
        };
        assert_eq!(ranges.len(), 3);
        let num_range = ranges.iter().find(|r| r.stream == numbered).unwrap();
        assert_eq!((num_range.first, num_range.last), (4, 5));

        // Adding 50 bytes of protected `ForDevice` would give Ana 60 + 50 = 110 > 400 / 4 -> `Full`,
        // without evicting numbered pieces 4 or 5!
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream: wrap,
                        number: 2,
                        bytes: vec![9; 50],
                    },
                    40
                )
                .outcome,
            PutOutcome::Full
        );
        assert_eq!(shelf.total_bytes_used(), 395);
        shelf.assert_invariants();
    }

    #[test]
    fn replaces_cuts_removed_device_immediately_and_keeps_old_tag_for_survivors() {
        let mut shelf = Shelf::default();
        let account = acct(1);
        let ana = key(10);
        let bob = key(20);
        let eva = key(30);
        let tag1 = SpaceTag([1; 32]);
        let tag2 = SpaceTag([2; 32]);

        shelf
            .add_account(account.public(), None, AccountLimits::default(), 0)
            .unwrap();
        let list1 = SpaceList::sign(&account, tag1, 1, vec![ana, bob, eva], None).unwrap();
        assert_eq!(shelf.register(list1, 0).outcome, RegisterOutcome::Ok);

        let log = StreamRef::numbered(StreamId::derive(tag1, "log", &[1]));
        let wrap_eva = StreamRef::for_device(StreamId::derive(tag1, "wrap", &[30]), eva);
        let wrap_bob = StreamRef::for_device(StreamId::derive(tag1, "wrap", &[20]), bob);

        // Piece 1 done by Ana and Eva (only waiting on Bob).
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag: tag1,
                        stream: log,
                        number: 1,
                        bytes: b"old-piece".to_vec(),
                    },
                    10
                )
                .outcome,
            PutOutcome::Ok
        );
        for device in [ana, eva] {
            let done = DoneRequest {
                tag: tag1,
                position: 1,
            };
            assert_eq!(shelf.done(device, done, 11).outcome, DoneOutcome::Ok);
        }
        // Ana wraps epoch-2 key for Eva under tag1, plus a leftover wrap for Bob.
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag: tag1,
                        stream: wrap_eva,
                        number: 2,
                        bytes: b"sealed-key-for-eva".to_vec(),
                    },
                    12
                )
                .outcome,
            PutOutcome::Ok
        );
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag: tag1,
                        stream: wrap_bob,
                        number: 2,
                        bytes: b"stale-bob".to_vec(),
                    },
                    13
                )
                .outcome,
            PutOutcome::Ok
        );

        // Rotate to tag2 removing Bob.
        let list2 = SpaceList::sign(&account, tag2, 2, vec![ana, eva], Some(tag1)).unwrap();
        let reg = shelf.register(list2, 20);
        assert_eq!(reg.outcome, RegisterOutcome::Ok);
        assert_eq!(reg.cut_off.devices, vec![bob]);
        assert!(!shelf.is_key_registered(bob));

        // Nobody waits for piece 1 (only waiting on Bob) and wrap_bob; wrap_eva remains.
        assert_eq!(shelf.tidy(9).len(), 2);
        assert_eq!(shelf.total_bytes_used(), b"sealed-key-for-eva".len() as u64);

        // Bob gets Unknown on BOTH tags immediately.
        assert_eq!(
            shelf
                .hello(bob, HelloRequest { tag: tag1 }, addr([1, 2, 3, 4]), 21)
                .outcome,
            HelloOutcome::Unknown
        );
        assert_eq!(
            shelf
                .hello(bob, HelloRequest { tag: tag2 }, addr([1, 2, 3, 4]), 21)
                .outcome,
            HelloOutcome::Unknown
        );

        // Eva (still on both) reads wrap_eva from tag1, says Done, then moves to tag2.
        let request = GetRequest {
            tag: tag1,
            stream: wrap_eva,
            from: 1,
            max_bytes: 1024,
        };
        assert_eq!(
            found(shelf.get(eva, request, 25).outcome),
            [(2, b"sealed-key-for-eva".into())]
        );
        assert_eq!(
            shelf
                .done(
                    eva,
                    DoneRequest {
                        tag: tag1,
                        position: 2,
                    },
                    26
                )
                .outcome,
            DoneOutcome::Ok
        );
        shelf.tidy(9);
        assert_eq!(shelf.total_bytes_used(), 0);

        // Once Eva contacts tag2, Eva transitions off tag1 and tag1 becomes Unknown for Eva.
        assert!(matches!(
            shelf
                .hello(eva, HelloRequest { tag: tag2 }, addr([1, 2, 3, 5]), 27)
                .outcome,
            HelloOutcome::Welcome { .. }
        ));
        assert_eq!(
            shelf
                .hello(eva, HelloRequest { tag: tag1 }, addr([1, 2, 3, 5]), 28)
                .outcome,
            HelloOutcome::Unknown
        );
        shelf.assert_invariants();
    }

    #[test]
    fn open_registration_respects_toggle_ip_rate_and_global_cap() {
        let mut shelf = Shelf::new(RegistrationPolicy::default());
        let a1 = acct(1).public();
        let ip = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, 1));
        let ip_same_64 = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0xffff, 0, 0, 99));

        // Invite-only by default.
        assert_eq!(
            shelf
                .create_account(
                    CreateAccountRequest {
                        account_key: a1,
                        contact: None,
                    },
                    ip,
                    0
                )
                .outcome,
            CreateAccountOutcome::Refused
        );

        shelf.set_policy(RegistrationPolicy {
            open_registration: true,
            open_limits: AccountLimits::open_registration(),
            max_open_accounts: 3,
            max_signups_per_ip_hour: 2,
        });

        assert_eq!(
            shelf
                .create_account(
                    CreateAccountRequest {
                        account_key: a1,
                        contact: Some("a1@example.com".into()),
                    },
                    ip,
                    0
                )
                .outcome,
            CreateAccountOutcome::Ok
        );
        assert_eq!(
            shelf
                .create_account(
                    CreateAccountRequest {
                        account_key: acct(2).public(),
                        contact: None,
                    },
                    ip_same_64,
                    1_000
                )
                .outcome,
            CreateAccountOutcome::Ok
        );
        // Third signup from the same IPv6 /64 within the hour hits the IP rate limit.
        assert_eq!(
            shelf
                .create_account(
                    CreateAccountRequest {
                        account_key: acct(3).public(),
                        contact: None,
                    },
                    ip_same_64,
                    2_000
                )
                .outcome,
            CreateAccountOutcome::LimitReached
        );
        // Another IP succeeds and hits the global cap of 3.
        let other_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));
        assert_eq!(
            shelf
                .create_account(
                    CreateAccountRequest {
                        account_key: acct(3).public(),
                        contact: None,
                    },
                    other_ip,
                    2_000
                )
                .outcome,
            CreateAccountOutcome::Ok
        );
        assert_eq!(
            shelf
                .create_account(
                    CreateAccountRequest {
                        account_key: acct(4).public(),
                        contact: None,
                    },
                    IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2)),
                    2_000
                )
                .outcome,
            CreateAccountOutcome::LimitReached
        );
        shelf.assert_invariants();
    }

    #[test]
    fn competing_variants_and_hostile_latest_cannot_block_honest_sender() {
        let mut shelf = Shelf::default();
        let account = acct(1);
        let ana = key(10);
        let bob = key(20);
        let mallory = key(30);
        let tag = SpaceTag([9; 32]);
        shelf
            .add_account(account.public(), None, AccountLimits::default(), 0)
            .unwrap();
        let list = SpaceList::sign(&account, tag, 1, vec![ana, bob, mallory], None).unwrap();
        assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);

        // Hostile member puts rubbish at numbered piece 5; Ana's real piece 5 is still accepted
        // alongside it, while Mallory cannot grab a second slot at piece 5.
        let env = StreamRef::numbered(StreamId::derive(tag, "env", &[10]));
        assert_eq!(
            shelf
                .put(
                    mallory,
                    PutRequest {
                        tag,
                        stream: env,
                        number: 5,
                        bytes: b"rubbish".to_vec(),
                    },
                    10
                )
                .outcome,
            PutOutcome::Ok
        );
        assert_eq!(
            shelf
                .put(
                    mallory,
                    PutRequest {
                        tag,
                        stream: env,
                        number: 5,
                        bytes: b"rubbish2".to_vec(),
                    },
                    11
                )
                .outcome,
            PutOutcome::Refused
        );
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream: env,
                        number: 5,
                        bytes: b"real-envelope".to_vec(),
                    },
                    12
                )
                .outcome,
            PutOutcome::Ok
        );
        let request = GetRequest {
            tag,
            stream: env,
            from: 5,
            max_bytes: 1024,
        };
        let got = found(shelf.get(bob, request, 13).outcome);
        assert_eq!(got.len(), 2);
        assert!(got.contains(&(5, b"real-envelope".into())));

        // Hostile member puts u64::MAX - 1 into Ana's Latest stream; Ana's own updates still work!
        let contacts = StreamRef::latest(StreamId::derive(tag, "contacts", &[10]));
        assert_eq!(
            shelf
                .put(
                    mallory,
                    PutRequest {
                        tag,
                        stream: contacts,
                        number: u64::MAX - 1,
                        bytes: b"spoof".to_vec(),
                    },
                    20
                )
                .outcome,
            PutOutcome::Ok
        );
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream: contacts,
                        number: 1,
                        bytes: b"contact-v1".to_vec(),
                    },
                    21
                )
                .outcome,
            PutOutcome::Ok
        );
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream: contacts,
                        number: 2,
                        bytes: b"contact-v2".to_vec(),
                    },
                    22
                )
                .outcome,
            PutOutcome::Ok
        );
        let request = GetRequest {
            tag,
            stream: contacts,
            from: 1,
            max_bytes: 1024,
        };
        let got = found(shelf.get(bob, request, 23).outcome);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], (2, b"contact-v2".into()));
        shelf.assert_invariants();
    }

    #[test]
    fn thirty_day_expiry_and_hourly_rate_limits_hold() {
        let mut shelf = Shelf::default();
        let account = acct(1);
        let ana = key(10);
        let bob = key(20);
        let tag = SpaceTag([3; 32]);
        let limits = AccountLimits {
            max_pieces_per_device_hour: 2,
            max_bytes_per_device_hour: 100,
            ..AccountLimits::default()
        };
        shelf
            .add_account(account.public(), None, limits, 0)
            .unwrap();
        let list = SpaceList::sign(&account, tag, 1, vec![ana, bob], None).unwrap();
        assert_eq!(shelf.register(list, 0).outcome, RegisterOutcome::Ok);

        let stream = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream,
                        number: 1,
                        bytes: vec![1; 40],
                    },
                    1_000
                )
                .outcome,
            PutOutcome::Ok
        );
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream,
                        number: 2,
                        bytes: vec![2; 40],
                    },
                    1_000
                )
                .outcome,
            PutOutcome::Ok
        );
        // 3rd piece in the same hour is rate-limited.
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream,
                        number: 3,
                        bytes: vec![3; 10],
                    },
                    1_000
                )
                .outcome,
            PutOutcome::RateLimited
        );
        // Half an hour later: 1 piece token refilled, 50 bytes refilled -> 30-byte piece succeeds!
        assert_eq!(
            shelf
                .put(
                    ana,
                    PutRequest {
                        tag,
                        stream,
                        number: 3,
                        bytes: vec![3; 30],
                    },
                    1_000 + HOUR_MS / 2
                )
                .outcome,
            PutOutcome::Ok
        );

        // Just before 30 days: pieces 1 and 2 are still present.
        assert_eq!(
            shelf
                .list(
                    bob,
                    ListRequest { tag, have: vec![] },
                    1_000 + MAX_RETENTION_MS - 1
                )
                .outcome,
            ListOutcome::Streams {
                position: 3,
                streams: vec![StreamRange {
                    stream,
                    first: 1,
                    last: 3,
                }]
            }
        );
        // Exactly at 30 days after 1_000: pieces 1 and 2 expire, piece 3 remains.
        assert_eq!(
            shelf
                .list(
                    bob,
                    ListRequest { tag, have: vec![] },
                    1_000 + MAX_RETENTION_MS
                )
                .outcome,
            ListOutcome::Streams {
                position: 3,
                streams: vec![StreamRange {
                    stream,
                    first: 3,
                    last: 3,
                }]
            }
        );
        assert_eq!(shelf.total_bytes_used(), 30);
        shelf.assert_invariants();
    }
}
