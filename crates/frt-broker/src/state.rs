//! Crash-safe broker state file (`broker/state`) and exclusive advisory lock (`broker/lock`).
//!
//! Layout under the broker home folder (`~/.local/share/frt/`):
//! ```text
//! <home>/                      0700 (if created by broker)
//!   broker/                    0700
//!     lock                     0600, exclusive non-blocking flock held while broker runs
//!     state                    0600, one file, at most 1 MiB
//!     state.new                0600, only during writes; deleted on startup if leftover
//! ```
//!
//! Binary framing of `broker/state`:
//! ```text
//! Offset  Size  Field
//! 0       8     magic "FRTSTAT\0"
//! 8       2     format version (u16 LE, currently 1)
//! 10      4     payload length N (u32 LE, <= MAX_STATE_PAYLOAD_BYTES)
//! 14      N     BrokerState wire payload (decoded via Decoder::new + decode_for + finish)
//! 14+N    32    BLAKE3(bytes[0..14+N]) covering header + payload
//! EOF           no trailing bytes allowed
//! ```

use frt_sync::contact::Address;
use frt_sync::names::Name;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fmt;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use frt_ipc::{Decoder, EncodeError, Encoder, HandleCursor, HandleSet, Malformed};

use crate::proto::{
    AppLimits, AppRecord, BrokerState, DatabaseRecord, GrantObject, GrantSource, NetworkRecord,
    PublisherRecord, StoredTableGrant,
};

/// 8-byte magic header at offset 0 of `broker/state`.
pub const STATE_MAGIC: &[u8; 8] = b"FRTSTAT\0";

/// Current on-disk state format version (V1).
pub const STATE_FORMAT: u16 = 1;

/// Byte length of the state file header: magic (8) + format (2) + payload_len (4).
pub const STATE_HEADER_LEN: usize = 8 + 2 + 4;

/// Byte length of the trailing BLAKE3 digest.
pub const STATE_HASH_LEN: usize = 32;

/// Maximum total byte size of `broker/state` (1 MiB).
pub const MAX_STATE_FILE_BYTES: usize = 1024 * 1024;

/// Maximum wire-encoded payload bytes inside `broker/state`.
pub const MAX_STATE_PAYLOAD_BYTES: usize = MAX_STATE_FILE_BYTES - STATE_HEADER_LEN - STATE_HASH_LEN;

/// Maximum number of spaces listed in a single grant (matches `frt-store`).
pub const MAX_GRANT_SPACES: usize = 1_000;

/// Directory permissions for `broker/` (and newly created home folder).
pub const BROKER_DIR_MODE: u32 = 0o700;

/// File permissions for `broker/lock`, `broker/state`, and `broker/state.new`.
pub const BROKER_FILE_MODE: u32 = 0o600;

const LOCK_NAME: &CStr = c"lock";
const STATE_NAME: &CStr = c"state";
const STATE_NEW_NAME: &CStr = c"state.new";
const BROKER_SUBDIR: &CStr = c"broker";

/// Failure mode injected during [`StateStore::save_with_fault`] to test crash safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteFault {
    /// Write at most `usize` bytes to `state.new`, close it without `rename`, and abort.
    StopAfterBytes(usize),
    /// Write and `fdatasync` `state.new` completely, then abort before `rename`.
    FailBeforeRename,
    /// Complete `rename` of `state.new` -> `state`, then abort before `fsync(broker/)`.
    FailAfterRenameBeforeDirSync,
}

/// Test hook for package management and process lifecycle steps. The broker loop reports
/// `database requested`, `database denied` and `AddApp sent` itself. Never block on those steps.
pub type StepHook = std::sync::Arc<dyn Fn(&'static str) + Send + Sync>;

/// Errors returned while locking, loading, validating, or saving `BrokerState`.
#[derive(Debug)]
pub enum StateError {
    /// Another broker process (or open handle) already holds `broker/lock`.
    Locked(PathBuf),
    /// `broker/state` exists but is 0 bytes long.
    EmptyFile(PathBuf),
    /// `broker/state` is not a regular file (e.g. directory, FIFO, device).
    NotRegularFile(PathBuf),
    /// `broker/state` or encoded state exceeds the 1 MiB cap.
    TooLarge { len: usize, max: usize },
    /// `broker/state` has an unrecognized magic header.
    BadMagic([u8; 8]),
    /// `broker/state` has an unsupported format version number.
    UnsupportedFormat(u16),
    /// `broker/state` is shorter than its header, declared payload length, and hash.
    Truncated,
    /// `broker/state` contains unexpected bytes after the BLAKE3 hash.
    TrailingBytes,
    /// BLAKE3 digest over header + payload does not match the stored hash.
    HashMismatch,
    /// Wire-format decoding of `BrokerState` failed.
    MalformedWire(Malformed),
    /// Wire-format encoding of `BrokerState` failed.
    Encode(EncodeError),
    /// Decoded or supplied `BrokerState` violates structural invariants.
    InvalidState(String),
    /// `generation` or ID counter reached `u64::MAX`.
    CounterOverflow(&'static str),
    /// A test-injected write fault stopped persistence at the requested point.
    InjectedFault(WriteFault),
    /// Underlying OS I/O error.
    Io { op: &'static str, source: io::Error },
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Locked(p) => write!(
                f,
                "broker lock {} is already held by another broker",
                p.display()
            ),
            Self::EmptyFile(p) => {
                write!(f, "broker state file {} is empty (0 bytes)", p.display())
            }
            Self::NotRegularFile(p) => {
                write!(f, "broker state path {} is not a regular file", p.display())
            }
            Self::TooLarge { len, max } => {
                write!(f, "broker state is too large: {len} bytes (max {max})")
            }
            Self::BadMagic(m) => write!(f, "invalid broker state magic: {m:02x?}"),
            Self::UnsupportedFormat(v) => write!(f, "unsupported broker state format version: {v}"),
            Self::Truncated => write!(f, "broker state file is truncated"),
            Self::TrailingBytes => {
                write!(f, "unexpected trailing bytes in broker state file")
            }
            Self::HashMismatch => write!(
                f,
                "broker state file BLAKE3 checksum mismatch (file is damaged)"
            ),
            Self::MalformedWire(e) => write!(f, "malformed broker state wire payload: {e}"),
            Self::Encode(e) => write!(f, "failed to encode broker state: {e}"),
            Self::InvalidState(msg) => write!(f, "invalid broker state: {msg}"),
            Self::CounterOverflow(name) => write!(f, "broker state counter overflow: {name}"),
            Self::InjectedFault(fault) => write!(f, "injected state write fault: {fault:?}"),
            Self::Io { op, source } => write!(f, "broker state I/O error during {op}: {source}"),
        }
    }
}

impl std::error::Error for StateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::MalformedWire(e) => Some(e),
            Self::Encode(e) => Some(e),
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Construct a fresh, empty V1 [`BrokerState`] (`generation = 0`, IDs starting at 1).
#[must_use]
pub fn empty_broker_state() -> BrokerState {
    BrokerState {
        generation: 0,
        next_app_id: 1,
        next_grant_id: 1,
        publishers: Vec::new(),
        apps: Vec::new(),
        databases: Vec::new(),
        grants: Vec::new(),
        network: NetworkRecord {
            announce: true,
            entered: None,
        },
        me: None,
        people: Vec::new(),
        devices: Vec::new(),
        layout: Vec::new(),
    }
}

/// Validate all structural invariants of a [`BrokerState`].
/// What the user can choose for an app.
pub const APP_MEMORY: std::ops::RangeInclusive<u64> = 64 << 20..=16 << 30;
pub const APP_THREADS: std::ops::RangeInclusive<u32> = 8..=1024;
pub const APP_WEIGHT: std::ops::RangeInclusive<u32> = 1..=100;
/// From a second to a day.
pub const APP_UNREAD_MS: std::ops::RangeInclusive<u32> = 1_000..=86_400_000;

pub(crate) fn check_limits(limits: &AppLimits) -> Result<(), StateError> {
    if APP_MEMORY.contains(&limits.memory)
        && APP_THREADS.contains(&limits.threads)
        && APP_WEIGHT.contains(&limits.weight)
        && APP_UNREAD_MS.contains(&limits.unread_ms)
    {
        Ok(())
    } else {
        Err(StateError::InvalidState(format!(
            "{limits:?} is outside of {APP_MEMORY:?}, {APP_THREADS:?}, {APP_WEIGHT:?} and {APP_UNREAD_MS:?}"
        )))
    }
}

pub fn validate_state(state: &BrokerState) -> Result<(), StateError> {
    if state.next_app_id < 1 {
        return Err(StateError::InvalidState(
            "next_app_id must be at least 1".into(),
        ));
    }
    if state.next_grant_id < 1 {
        return Err(StateError::InvalidState(
            "next_grant_id must be at least 1".into(),
        ));
    }

    // The sync service refuses to begin with any other address, and nobody could use one.
    if let Some(entered) = &state.network.entered {
        let Ok(address) = entered.parse::<SocketAddr>() else {
            return Err(StateError::InvalidState(format!(
                "{entered:?} is not an IP address with a port"
            )));
        };
        if Address::new(address.ip(), address.port()).is_none() {
            return Err(StateError::InvalidState(format!(
                "nobody else can reach {entered}"
            )));
        }
    }

    // Names: as others may see them, and one for each person.
    let given = state.people.iter().map(|given| &given.name);
    let devices = state.devices.iter().map(|device| &device.name);
    for name in (state.me.iter().map(|me| &me.name))
        .chain(given)
        .chain(devices)
    {
        Name::new(name)
            .map_err(|err| StateError::InvalidState(format!("the name {name:?}: {err}")))?;
    }
    let mut people = HashSet::with_capacity(state.people.len());
    if !state.people.iter().all(|given| people.insert(given.person)) {
        return Err(StateError::InvalidState(
            "two names for the same person".into(),
        ));
    }

    let mut devices = HashSet::with_capacity(state.devices.len());
    if !(state.devices.iter()).all(|device| devices.insert(device.connection)) {
        return Err(StateError::InvalidState(
            "two names for the same device".into(),
        ));
    }

    // Publishers: unique keys.
    let mut publisher_keys = HashSet::with_capacity(state.publishers.len());
    for pub_rec in &state.publishers {
        if !publisher_keys.insert(pub_rec.key) {
            return Err(StateError::InvalidState(
                "duplicate publisher key in state".into(),
            ));
        }
    }

    // Apps: unique IDs in [1, next_app_id), unique (publisher, name), valid installed/removed flags.
    let mut app_by_id: HashMap<u64, &AppRecord> = HashMap::with_capacity(state.apps.len());
    let mut app_identities: HashSet<([u8; 32], &str)> = HashSet::with_capacity(state.apps.len());
    for app in &state.apps {
        if app.id < 1 || app.id >= state.next_app_id {
            return Err(StateError::InvalidState(format!(
                "app id {} is outside valid range 1..{}",
                app.id, state.next_app_id
            )));
        }
        if app.name.is_empty() {
            return Err(StateError::InvalidState(format!(
                "app {} has an empty name",
                app.id
            )));
        }
        if app_by_id.insert(app.id, app).is_some() {
            return Err(StateError::InvalidState(format!(
                "duplicate app id {}",
                app.id
            )));
        }
        if !app_identities.insert((app.publisher, app.name.as_str())) {
            return Err(StateError::InvalidState(format!(
                "duplicate app identity for {:?}",
                app.name
            )));
        }
        if app.removed && app.installed.is_some() {
            return Err(StateError::InvalidState(format!(
                "removed app {} cannot have an installed version",
                app.id
            )));
        }
        if let Some(limits) = &app.limits {
            check_limits(limits)?;
        }
        if let Some(inst) = &app.installed
            && inst.version < 1
        {
            return Err(StateError::InvalidState(format!(
                "installed app {} has invalid version 0",
                app.id
            )));
        }
    }

    // Databases: unique IDs, existing defining app, non-empty name.
    let mut db_ids: HashSet<[u8; 32]> = HashSet::with_capacity(state.databases.len());
    for db in &state.databases {
        if !db_ids.insert(db.id) {
            return Err(StateError::InvalidState(
                "duplicate database id in state".into(),
            ));
        }
        if db.name.is_empty() {
            return Err(StateError::InvalidState(
                "database record has an empty name".into(),
            ));
        }
        if !app_by_id.contains_key(&db.defining_app) {
            return Err(StateError::InvalidState(format!(
                "database {:?} references unknown defining app {}",
                db.name, db.defining_app
            )));
        }
    }

    // Grants: unique IDs in [1, next_grant_id), valid holder & database, D8 uniqueness, acyclic
    // parent links (`parent_id < id` and same object), valid choices.
    let mut grant_by_id: HashMap<u64, &crate::proto::GrantRecord> =
        HashMap::with_capacity(state.grants.len());
    let mut holder_db_pairs: HashSet<(u64, [u8; 32])> = HashSet::with_capacity(state.grants.len());

    for grant in &state.grants {
        if grant.id < 1 || grant.id >= state.next_grant_id {
            return Err(StateError::InvalidState(format!(
                "grant id {} is outside valid range 1..{}",
                grant.id, state.next_grant_id
            )));
        }
        if grant_by_id.insert(grant.id, grant).is_some() {
            return Err(StateError::InvalidState(format!(
                "duplicate grant id {}",
                grant.id
            )));
        }
        let Some(holder_app) = app_by_id.get(&grant.holder) else {
            return Err(StateError::InvalidState(format!(
                "grant {} references unknown holder app {}",
                grant.id, grant.holder
            )));
        };
        if holder_app.removed {
            return Err(StateError::InvalidState(format!(
                "grant {} is held by removed app {}",
                grant.id, grant.holder
            )));
        }
        let GrantObject::Database(db_id) = grant.object;
        if !db_ids.contains(&db_id) {
            return Err(StateError::InvalidState(format!(
                "grant {} references unknown database",
                grant.id
            )));
        }
        if !holder_db_pairs.insert((grant.holder, db_id)) {
            return Err(StateError::InvalidState(format!(
                "app {} holds more than one grant for the same database",
                grant.holder
            )));
        }

        if let Some(spaces) = &grant.choices.spaces {
            if spaces.is_empty() {
                return Err(StateError::InvalidState(format!(
                    "grant {} has an empty spaces list",
                    grant.id
                )));
            }
            if spaces.len() > MAX_GRANT_SPACES {
                return Err(StateError::InvalidState(format!(
                    "grant {} lists {} spaces (max {MAX_GRANT_SPACES})",
                    grant.id,
                    spaces.len()
                )));
            }
            let mut seen_spaces = HashSet::with_capacity(spaces.len());
            for &s in spaces {
                if !seen_spaces.insert(s) {
                    return Err(StateError::InvalidState(format!(
                        "grant {} contains duplicate space id {s}",
                        grant.id
                    )));
                }
            }
        }

        match grant.from {
            GrantSource::PassedOnBy(parent_id) => {
                if parent_id < 1 || parent_id >= grant.id {
                    return Err(StateError::InvalidState(format!(
                        "passed-on grant {} must have parent id in 1..{} (got {parent_id})",
                        grant.id, grant.id
                    )));
                }
            }
            GrantSource::Install | GrantSource::Prompt | GrantSource::Picked => {
                if !grant.choices.explicit_tables.is_empty() {
                    return Err(StateError::InvalidState(format!(
                        "non-passed-on grant {} must not carry explicit_tables",
                        grant.id
                    )));
                }
                if grant.choices.passed_on_name.is_some() {
                    return Err(StateError::InvalidState(format!(
                        "non-passed-on grant {} must not carry passed_on_name",
                        grant.id
                    )));
                }
            }
        }
    }

    // Second pass over grants to verify every `PassedOnBy(parent_id)` parent exists and targets
    // the exact same object.
    for grant in &state.grants {
        if let GrantSource::PassedOnBy(parent_id) = grant.from {
            let Some(parent) = grant_by_id.get(&parent_id) else {
                return Err(StateError::InvalidState(format!(
                    "passed-on grant {} references missing parent grant {parent_id}",
                    grant.id
                )));
            };
            if parent.object != grant.object {
                return Err(StateError::InvalidState(format!(
                    "passed-on grant {} targets a different object than parent {parent_id}",
                    grant.id
                )));
            }
        }
    }

    Ok(())
}

/// Validate and serialize a [`BrokerState`] into its framed binary representation:
/// `magic (8) || format (2) || payload_len (4) || payload || blake3(header || payload) (32)`.
pub fn encode_state_bytes(state: &BrokerState) -> Result<Vec<u8>, StateError> {
    validate_state(state)?;
    let mut enc = Encoder::with_max_bytes(MAX_STATE_PAYLOAD_BYTES);
    state
        .encode_for(STATE_FORMAT, &mut enc)
        .map_err(|e| match e {
            EncodeError::TooLarge => StateError::TooLarge {
                len: MAX_STATE_FILE_BYTES + 1,
                max: MAX_STATE_FILE_BYTES,
            },
            other => StateError::Encode(other),
        })?;
    let (payload, _handles) = enc.into_parts();
    if payload.len() > MAX_STATE_PAYLOAD_BYTES {
        return Err(StateError::TooLarge {
            len: STATE_HEADER_LEN + payload.len() + STATE_HASH_LEN,
            max: MAX_STATE_FILE_BYTES,
        });
    }

    let total_len = STATE_HEADER_LEN + payload.len() + STATE_HASH_LEN;
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(STATE_MAGIC);
    out.extend_from_slice(&STATE_FORMAT.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    let digest = blake3::hash(&out);
    out.extend_from_slice(digest.as_bytes());
    debug_assert_eq!(out.len(), total_len);
    Ok(out)
}

/// Verify magic, format, length, BLAKE3 checksum, wire format, exact EOF, and invariants of raw
/// `broker/state` bytes.
pub fn decode_state_bytes(bytes: &[u8]) -> Result<BrokerState, StateError> {
    decode_state_bytes_with_path(bytes, None)
}

fn decode_state_bytes_with_path(
    bytes: &[u8],
    path: Option<&Path>,
) -> Result<BrokerState, StateError> {
    if bytes.is_empty() {
        return Err(StateError::EmptyFile(
            path.map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("state")),
        ));
    }
    if bytes.len() > MAX_STATE_FILE_BYTES {
        return Err(StateError::TooLarge {
            len: bytes.len(),
            max: MAX_STATE_FILE_BYTES,
        });
    }
    if bytes.len() < STATE_HEADER_LEN + STATE_HASH_LEN {
        return Err(StateError::Truncated);
    }

    let magic: [u8; 8] = bytes[0..8].try_into().unwrap();
    if &magic != STATE_MAGIC {
        return Err(StateError::BadMagic(magic));
    }
    let format = u16::from_le_bytes(bytes[8..10].try_into().unwrap());
    if format != STATE_FORMAT {
        return Err(StateError::UnsupportedFormat(format));
    }
    let payload_len = u32::from_le_bytes(bytes[10..14].try_into().unwrap()) as usize;
    if payload_len > MAX_STATE_PAYLOAD_BYTES {
        return Err(StateError::TooLarge {
            len: STATE_HEADER_LEN
                .saturating_add(payload_len)
                .saturating_add(STATE_HASH_LEN),
            max: MAX_STATE_FILE_BYTES,
        });
    }

    let signed_end = STATE_HEADER_LEN + payload_len;
    let expected_total = signed_end + STATE_HASH_LEN;
    if bytes.len() < expected_total {
        return Err(StateError::Truncated);
    }
    if bytes.len() > expected_total {
        return Err(StateError::TrailingBytes);
    }

    let expected_hash = blake3::hash(&bytes[..signed_end]);
    let stored_hash = &bytes[signed_end..expected_total];
    if expected_hash.as_bytes() != stored_hash {
        return Err(StateError::HashMismatch);
    }

    let payload = &bytes[STATE_HEADER_LEN..signed_end];
    let mut cursor = HandleCursor::new(HandleSet::new());
    let mut dec = Decoder::new(payload, &mut cursor);
    let state =
        BrokerState::decode_for(STATE_FORMAT, &mut dec).map_err(StateError::MalformedWire)?;
    dec.finish().map_err(StateError::MalformedWire)?;

    validate_state(&state)?;
    Ok(state)
}

/// Exclusive handle to `<home>/broker/` owning the advisory `flock` on `broker/lock` and performing
/// crash-safe atomic writes to `broker/state`.
///
/// Dropping [`StateStore`] releases `broker/lock`.
pub struct StateStore {
    home_dir: PathBuf,
    broker_dir: PathBuf,
    broker_dir_fd: OwnedFd,
    lock_fd: OwnedFd,
    next_fault: Option<WriteFault>,
    step_hook: Option<StepHook>,
}

impl Drop for StateStore {
    fn drop(&mut self) {
        // Explicitly unlock the open file description before closing `lock_fd` so that a
        // concurrent `fork()` in another thread (prior to its `execve` closing `O_CLOEXEC` FDs)
        // cannot transiently keep `broker/lock` held after `StateStore` is dropped.
        unsafe {
            let _ = libc::flock(self.lock_fd.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl StateStore {
    /// Open `<home>/broker/`, acquire an exclusive non-blocking `flock` on `broker/lock`, load and
    /// validate `broker/state` (starting fresh only on `ENOENT`), and delete any leftover
    /// `broker/state.new`.
    ///
    /// If `broker/state` is 0 bytes or damaged in any way, startup is refused and `broker/state` is
    /// never modified.
    pub fn open(home: impl AsRef<Path>) -> Result<(Self, BrokerState), StateError> {
        let home_dir = home.as_ref().to_path_buf();
        let broker_dir = home_dir.join("broker");

        let (home_fd, created_home) = ensure_home_dir_nofollow(&home_dir)?;
        let (broker_dir_fd, created_broker) = ensure_subdir_nofollow(&home_fd, BROKER_SUBDIR)?;
        fchmod_fd(broker_dir_fd.as_raw_fd(), BROKER_DIR_MODE)?;
        if created_broker || created_home {
            fsync_fd(home_fd.as_raw_fd(), "fsync home dir")?;
        }
        drop(home_fd);

        // Acquire exclusive non-blocking flock on `broker/lock` (O_CLOEXEC prevents children from
        // inheriting the lock FD).
        let lock_path = broker_dir.join("lock");
        let lock_fd = openat_fd(
            broker_dir_fd.as_raw_fd(),
            LOCK_NAME,
            libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            BROKER_FILE_MODE,
            "open broker/lock",
        )?;
        fchmod_fd(lock_fd.as_raw_fd(), BROKER_FILE_MODE)?;
        flock_exclusive_nonblocking(lock_fd.as_raw_fd(), &lock_path)?;

        // Load `broker/state` BEFORE mutating anything in `broker/`.
        let state_path = broker_dir.join("state");
        let state = load_state_from_dir(broker_dir_fd.as_raw_fd(), &state_path)?;

        // Delete any leftover `broker/state.new` left by a previous crashed write.
        if unlink_if_exists(broker_dir_fd.as_raw_fd(), STATE_NEW_NAME)? {
            fsync_fd(broker_dir_fd.as_raw_fd(), "fsync broker dir after cleanup")?;
        }

        let store = Self {
            home_dir,
            broker_dir,
            broker_dir_fd,
            lock_fd,
            next_fault: None,
            step_hook: None,
        };
        Ok((store, state))
    }

    /// Root home folder (`~/.local/share/frt/`).
    #[must_use]
    pub fn home_dir(&self) -> &Path {
        &self.home_dir
    }

    /// `<home>/broker/` directory.
    #[must_use]
    pub fn broker_dir(&self) -> &Path {
        &self.broker_dir
    }

    /// Path to `<home>/broker/state`.
    #[must_use]
    pub fn state_path(&self) -> PathBuf {
        self.broker_dir.join("state")
    }

    /// Path to `<home>/broker/lock`.
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.broker_dir.join("lock")
    }

    /// Path to `<home>/broker/state.new`.
    #[must_use]
    pub fn state_new_path(&self) -> PathBuf {
        self.broker_dir.join("state.new")
    }

    /// Arm a one-shot write fault for the next [`Self::save`] call (for crash tests).
    pub fn set_next_write_fault(&mut self, fault: Option<WriteFault>) {
        self.next_fault = fault;
    }

    pub(crate) fn set_step_hook(&mut self, hook: Option<StepHook>) {
        self.step_hook = hook;
    }

    pub(crate) fn step(&self, name: &'static str) {
        if let Some(hook) = &self.step_hook {
            hook(name);
        }
    }

    /// Atomically persist `state` as `state.new` (`0600`) -> `fdatasync` -> `rename` ->
    /// `fsync(broker/)`, incrementing `state.generation` on success.
    ///
    /// Must only be called on the serialized management worker, never on the `epoll` thread.
    pub fn save(&mut self, state: &mut BrokerState) -> Result<u64, StateError> {
        let fault = self.next_fault.take();
        self.save_with_fault(state, fault)
    }

    /// Persist `state` with an optional injected crash point [`WriteFault`].
    pub fn save_with_fault(
        &mut self,
        state: &mut BrokerState,
        fault: Option<WriteFault>,
    ) -> Result<u64, StateError> {
        let next_gen = state
            .generation
            .checked_add(1)
            .ok_or(StateError::CounterOverflow("generation"))?;
        let mut candidate = state.clone();
        candidate.generation = next_gen;
        let bytes = encode_state_bytes(&candidate)?;

        let dir_fd = self.broker_dir_fd.as_raw_fd();
        let new_fd = openat_fd(
            dir_fd,
            STATE_NEW_NAME,
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            BROKER_FILE_MODE,
            "create broker/state.new",
        )?;
        fchmod_fd(new_fd.as_raw_fd(), BROKER_FILE_MODE)?;
        self.step("state.new created");

        if let Some(WriteFault::StopAfterBytes(limit)) = fault {
            let to_write = limit.min(bytes.len());
            if to_write > 0 {
                write_all_fd(new_fd.as_raw_fd(), &bytes[..to_write])?;
            }
            // Intentionally leave partial `state.new` on disk without renaming to simulate crash.
            drop(new_fd);
            return Err(StateError::InjectedFault(WriteFault::StopAfterBytes(limit)));
        }

        if let Err(err) = write_all_fd(new_fd.as_raw_fd(), &bytes) {
            drop(new_fd);
            let _ = unlink_if_exists(dir_fd, STATE_NEW_NAME);
            return Err(err);
        }

        if let Err(err) = fdatasync_fd(new_fd.as_raw_fd()) {
            drop(new_fd);
            let _ = unlink_if_exists(dir_fd, STATE_NEW_NAME);
            return Err(err);
        }
        drop(new_fd);

        if matches!(fault, Some(WriteFault::FailBeforeRename)) {
            // Intentionally leave synced `state.new` on disk without renaming to simulate crash.
            return Err(StateError::InjectedFault(WriteFault::FailBeforeRename));
        }

        self.step("state.new synced");
        renameat_fd(dir_fd, STATE_NEW_NAME, dir_fd, STATE_NAME)?;
        self.step("state renamed");

        if matches!(fault, Some(WriteFault::FailAfterRenameBeforeDirSync)) {
            state.generation = next_gen;
            return Err(StateError::InjectedFault(
                WriteFault::FailAfterRenameBeforeDirSync,
            ));
        }

        fsync_fd(dir_fd, "fsync broker dir")?;
        self.step("state directory synced");
        state.generation = next_gen;
        Ok(next_gen)
    }
}

// ============================================================================
// BrokerState helper operations
// ============================================================================

/// Returns `true` if `publisher` has already been seen on this device.
#[must_use]
pub fn is_known_publisher(state: &BrokerState, key: &[u8; 32]) -> bool {
    state.publishers.iter().any(|p| &p.key == key)
}

/// Record a publisher if not yet known. Returns `true` if the publisher was newly added.
pub fn record_publisher(state: &mut BrokerState, key: [u8; 32], now_unix_secs: u64) -> bool {
    if is_known_publisher(state, &key) {
        return false;
    }
    state.publishers.push(PublisherRecord {
        key,
        first_seen_unix_secs: now_unix_secs,
    });
    true
}

/// Look up an [`AppRecord`] by its numeric app ID.
#[must_use]
pub fn find_app(state: &BrokerState, app_id: u64) -> Option<&AppRecord> {
    state.apps.iter().find(|a| a.id == app_id)
}

/// Mutable lookup of an [`AppRecord`] by its numeric app ID.
#[must_use]
pub fn find_app_mut(state: &mut BrokerState, app_id: u64) -> Option<&mut AppRecord> {
    state.apps.iter_mut().find(|a| a.id == app_id)
}

/// Look up an [`AppRecord`] by its canonical `(publisher, name)` identity.
#[must_use]
pub fn find_app_by_identity<'a>(
    state: &'a BrokerState,
    publisher: &[u8; 32],
    name: &str,
) -> Option<&'a AppRecord> {
    state
        .apps
        .iter()
        .find(|a| &a.publisher == publisher && a.name == name)
}

/// Return the existing app number for `(publisher, name)` (D11: kept across removal), or allocate a
/// fresh monotonically increasing app number.
pub fn allocate_app(
    state: &mut BrokerState,
    publisher: [u8; 32],
    name: String,
) -> Result<u64, StateError> {
    if name.is_empty() {
        return Err(StateError::InvalidState(
            "app name must not be empty".into(),
        ));
    }
    if let Some(existing) = find_app_by_identity(state, &publisher, &name) {
        return Ok(existing.id);
    }
    let id = state.next_app_id;
    let next = id
        .checked_add(1)
        .ok_or(StateError::CounterOverflow("next_app_id"))?;
    state.next_app_id = next;
    state.apps.push(AppRecord {
        id,
        publisher,
        name,
        installed: None,
        removed: false,
        limits: None,
    });
    Ok(id)
}

/// Look up a [`DatabaseRecord`] by its 32-byte identity.
#[must_use]
pub fn find_database<'a>(state: &'a BrokerState, db_id: &[u8; 32]) -> Option<&'a DatabaseRecord> {
    state.databases.iter().find(|d| &d.id == db_id)
}

/// Collect the set of all package hashes currently referenced by installed apps (for cleaning up
/// unreferenced `apps/<hash>/` directories at startup).
#[must_use]
pub fn referenced_package_hashes(state: &BrokerState) -> HashSet<[u8; 32]> {
    state
        .apps
        .iter()
        .filter_map(|a| a.installed.as_ref().map(|i| i.package_hash))
        .collect()
}

/// Convert a [`frt_package::TableGrant`] into a persistent [`StoredTableGrant`].
#[must_use]
pub fn stored_table_grant_from_package(tg: &frt_package::TableGrant) -> StoredTableGrant {
    StoredTableGrant {
        table: tg.table.clone(),
        read: tg.read.clone(),
        insert: tg.insert.clone(),
        update: tg.update.clone(),
        delete: tg.delete,
        condition: tg.condition.clone(),
    }
}

/// Convert a persistent [`StoredTableGrant`] into a [`frt_store::grant::TableGrant`].
#[must_use]
pub fn stored_table_grant_to_store(tg: &StoredTableGrant) -> frt_store::grant::TableGrant {
    frt_store::grant::TableGrant {
        table: tg.table.clone(),
        read: tg.read.clone(),
        insert: tg.insert.clone(),
        update: tg.update.clone(),
        delete: tg.delete,
        condition: tg.condition.clone(),
    }
}

/// Convert a [`frt_store::grant::TableGrant`] into a persistent [`StoredTableGrant`].
#[must_use]
pub fn stored_table_grant_from_store(tg: &frt_store::grant::TableGrant) -> StoredTableGrant {
    StoredTableGrant {
        table: tg.table.clone(),
        read: tg.read.clone(),
        insert: tg.insert.clone(),
        update: tg.update.clone(),
        delete: tg.delete,
        condition: tg.condition.clone(),
    }
}

// ============================================================================
// Low-level POSIX helpers (symlink-safe, EINTR-resilient)
// ============================================================================

fn path_to_cstring(path: &Path) -> Result<CString, StateError> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| StateError::Io {
        op: "path to CString",
        source: io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"),
    })
}

fn ensure_home_dir_nofollow(home: &Path) -> Result<(OwnedFd, bool), StateError> {
    if let Some(parent) = home.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|source| StateError::Io {
            op: "create parent of home dir",
            source,
        })?;
    }

    let c_home = path_to_cstring(home)?;
    let created = loop {
        let rc = unsafe { libc::mkdir(c_home.as_ptr(), BROKER_DIR_MODE) };
        if rc == 0 {
            break true;
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EEXIST) => break false,
            _ => {
                return Err(StateError::Io {
                    op: "mkdir home dir",
                    source: err,
                });
            }
        }
    };

    let fd = loop {
        let raw = unsafe {
            libc::open(
                c_home.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if raw >= 0 {
            break unsafe { OwnedFd::from_raw_fd(raw) };
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(StateError::Io {
            op: "open home dir",
            source: err,
        });
    };

    if created {
        fchmod_fd(fd.as_raw_fd(), BROKER_DIR_MODE)?;
    }

    Ok((fd, created))
}

fn ensure_subdir_nofollow(parent_fd: &OwnedFd, name: &CStr) -> Result<(OwnedFd, bool), StateError> {
    let created = loop {
        let rc = unsafe { libc::mkdirat(parent_fd.as_raw_fd(), name.as_ptr(), BROKER_DIR_MODE) };
        if rc == 0 {
            break true;
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EEXIST) => break false,
            _ => {
                return Err(StateError::Io {
                    op: "mkdirat broker dir",
                    source: err,
                });
            }
        }
    };

    let fd = openat_fd(
        parent_fd.as_raw_fd(),
        name,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        0,
        "openat broker dir",
    )?;
    Ok((fd, created))
}

fn openat_fd(
    dir_fd: RawFd,
    name: &CStr,
    flags: libc::c_int,
    mode: u32,
    op: &'static str,
) -> Result<OwnedFd, StateError> {
    loop {
        let raw = unsafe { libc::openat(dir_fd, name.as_ptr(), flags, mode) };
        if raw >= 0 {
            return Ok(unsafe { OwnedFd::from_raw_fd(raw) });
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(StateError::Io { op, source: err });
    }
}

fn fchmod_fd(fd: RawFd, mode: u32) -> Result<(), StateError> {
    loop {
        let rc = unsafe { libc::fchmod(fd, mode) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(StateError::Io {
            op: "fchmod",
            source: err,
        });
    }
}

fn flock_exclusive_nonblocking(fd: RawFd, lock_path: &Path) -> Result<(), StateError> {
    loop {
        let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EWOULDBLOCK) => return Err(StateError::Locked(lock_path.to_path_buf())),
            _ => {
                return Err(StateError::Io {
                    op: "flock broker/lock",
                    source: err,
                });
            }
        }
    }
}

fn load_state_from_dir(dir_fd: RawFd, state_path: &Path) -> Result<BrokerState, StateError> {
    let fd = loop {
        let raw = unsafe {
            libc::openat(
                dir_fd,
                STATE_NAME.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if raw >= 0 {
            break unsafe { OwnedFd::from_raw_fd(raw) };
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::ENOENT) => return Ok(empty_broker_state()),
            _ => {
                return Err(StateError::Io {
                    op: "open broker/state",
                    source: err,
                });
            }
        }
    };

    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } < 0 {
        return Err(StateError::Io {
            op: "fstat broker/state",
            source: io::Error::last_os_error(),
        });
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(StateError::NotRegularFile(state_path.to_path_buf()));
    }
    let file_size = u64::try_from(st.st_size).unwrap_or(0);
    if file_size == 0 {
        return Err(StateError::EmptyFile(state_path.to_path_buf()));
    }
    if file_size > MAX_STATE_FILE_BYTES as u64 {
        return Err(StateError::TooLarge {
            len: usize::try_from(file_size).unwrap_or(usize::MAX),
            max: MAX_STATE_FILE_BYTES,
        });
    }

    let mut buf = Vec::with_capacity(file_size as usize);
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = unsafe { libc::read(fd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len()) };
        if n == 0 {
            break;
        }
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(StateError::Io {
                op: "read broker/state",
                source: err,
            });
        }
        let n = n as usize;
        if buf.len() + n > MAX_STATE_FILE_BYTES {
            return Err(StateError::TooLarge {
                len: buf.len() + n,
                max: MAX_STATE_FILE_BYTES,
            });
        }
        buf.extend_from_slice(&chunk[..n]);
    }

    decode_state_bytes_with_path(&buf, Some(state_path))
}

fn write_all_fd(fd: RawFd, mut data: &[u8]) -> Result<(), StateError> {
    while !data.is_empty() {
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(StateError::Io {
                op: "write broker/state.new",
                source: err,
            });
        }
        if n == 0 {
            return Err(StateError::Io {
                op: "write broker/state.new",
                source: io::Error::new(io::ErrorKind::WriteZero, "short write returned 0 bytes"),
            });
        }
        data = &data[n as usize..];
    }
    Ok(())
}

fn fdatasync_fd(fd: RawFd) -> Result<(), StateError> {
    loop {
        let rc = unsafe { libc::fdatasync(fd) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(StateError::Io {
            op: "fdatasync broker/state.new",
            source: err,
        });
    }
}

fn fsync_fd(fd: RawFd, op: &'static str) -> Result<(), StateError> {
    loop {
        let rc = unsafe { libc::fsync(fd) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(StateError::Io { op, source: err });
    }
}

fn renameat_fd(
    old_dir: RawFd,
    old_name: &CStr,
    new_dir: RawFd,
    new_name: &CStr,
) -> Result<(), StateError> {
    loop {
        let rc = unsafe { libc::renameat(old_dir, old_name.as_ptr(), new_dir, new_name.as_ptr()) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(StateError::Io {
            op: "rename broker/state.new -> broker/state",
            source: err,
        });
    }
}

fn unlink_if_exists(dir_fd: RawFd, name: &CStr) -> Result<bool, StateError> {
    loop {
        let rc = unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::ENOENT) => return Ok(false),
            _ => {
                return Err(StateError::Io {
                    op: "unlink broker/state.new",
                    source: err,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_address_that_others_can_reach_is_saved() {
        let with = |address: &str| {
            let mut state = empty_broker_state();
            state.network.entered = Some(address.into());
            validate_state(&state)
        };
        for address in ["203.0.113.9:4000", "192.168.1.4:1", "[2001:db8::1]:4000"] {
            with(address).unwrap();
        }
        // The sync service would end with each of them, and start again forever.
        for address in [
            "127.0.0.1:4000",
            "203.0.113.9:0",
            "0.0.0.0:4000",
            "[::1]:4000",
            "224.0.0.1:4000",
            "router:4000",
        ] {
            assert!(with(address).is_err(), "{address}");
        }
    }

    #[test]
    fn owned_broker_fds_have_cloexec_set() {
        let dir = PathBuf::from(format!("/var/tmp/frt-state-cloexec-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (store, _) = StateStore::open(&dir).expect("open");
        let dir_flags = unsafe { libc::fcntl(store.broker_dir_fd.as_raw_fd(), libc::F_GETFD) };
        let lock_flags = unsafe { libc::fcntl(store.lock_fd.as_raw_fd(), libc::F_GETFD) };
        assert!(dir_flags >= 0 && (dir_flags & libc::FD_CLOEXEC) != 0);
        assert!(lock_flags >= 0 && (lock_flags & libc::FD_CLOEXEC) != 0);
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }
}
