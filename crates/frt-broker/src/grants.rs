//! Grant tree, expiry evaluation, capability table, and `timerfd` management.
//!
//! Enforces Phase D invariants:
//! - Revoking a grant removes it and every grant passed on from it, directly or transitively.
//! - Grant IDs are strictly increasing, so every `PassedOnBy(parent_id)` satisfies
//!   `parent_id < id` and the grant forest can never contain a cycle.
//! - At most one active database grant per `(holder, database)` in B2 (D8).
//! - Expired `Date(unix_secs)` grants count as revoked at loading and when the timer fires;
//!   `AppCloses` grants are revoked when the holder's broker channel closes and at every broker
//!   start; `Once` grants (not issued in B2) are revoked on first `Granted` reply if present.
//! - The capability table maps each grant to its open `(db_id, channel_number)` channels and
//!   returns them on revocation.
//! - One `CLOCK_REALTIME` `timerfd` (`TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`) is armed
//!   solely for the nearest future `Date` expiry and disarmed when none exists; `0` and past
//!   timestamps are never passed to `TFD_TIMER_ABSTIME`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::proto::{BrokerState, GrantChoices, GrantObject, GrantRecord, GrantSource, GrantUntil};
use crate::state::MAX_GRANT_SPACES;

/// Numeric app identifier assigned by the broker.
pub type AppId = u64;

/// Monotonic grant identifier assigned by the broker.
pub type GrantId = u64;

/// 32-byte deterministic database identity (`databases/<hex>/`).
pub type DatabaseId = [u8; 32];

/// Monotonic channel identifier scoped to open capability channels.
pub type ChannelNumber = u64;

const FIXED_DB_ID_DOMAIN: &[u8] = b"frt-b1-fixed-db\0";

/// Derive a deterministic synthetic [`DatabaseId`] for a B1 [`crate::FixedConfig`] store name
/// so `serve.rs` always queries [`GrantTable`] uniformly (D9).
#[must_use]
pub fn synthetic_fixed_db_id(store_name: &str) -> DatabaseId {
    let mut hasher = blake3::Hasher::new();
    hasher.update(FIXED_DB_ID_DOMAIN);
    hasher.update(store_name.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Current wall-clock time as whole Unix seconds (clamped to `0` if before the Unix epoch).
#[must_use]
pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// One open capability channel backed by a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OpenChannel {
    pub db_id: DatabaseId,
    pub number: ChannelNumber,
}

/// Summary of one revoked grant returned inside [`RevokeOutcome`].
#[derive(Debug, Clone, PartialEq)]
pub struct RevokedGrant {
    pub id: GrantId,
    pub holder: AppId,
    pub object: GrantObject,
}

/// Summary of one open capability channel removed by revocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RevokedChannel {
    pub grant_id: GrantId,
    pub holder: AppId,
    pub db_id: DatabaseId,
    pub number: ChannelNumber,
}

/// Result of revoking or expiring one or more grants.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RevokeOutcome {
    /// All revoked grants (root(s) and transitive descendants), sorted ascending by [`GrantId`].
    pub revoked_grants: Vec<RevokedGrant>,
    /// All open capability channels that belonged to the revoked grants and have been removed
    /// from the capability table.
    pub closed_channels: Vec<RevokedChannel>,
}

impl RevokeOutcome {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.revoked_grants.is_empty() && self.closed_channels.is_empty()
    }
}

/// Errors produced by [`GrantTable`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantError {
    /// Grant ID does not exist or is no longer active.
    NotFound(GrantId),
    /// Parent grant ID for `pass_on` does not exist.
    ParentNotFound(GrantId),
    /// Parent grant has already expired at the supplied timestamp.
    ParentExpired(GrantId),
    /// `GrantUntil::Date(expiry)` is already due (`expiry <= now`).
    AlreadyExpired { expiry: u64, now: u64 },
    /// Holder already has an active grant for this database (D8).
    DuplicateDatabaseGrant {
        holder: AppId,
        db_id: DatabaseId,
        existing_grant: GrantId,
    },
    /// `GrantSource::PassedOnBy` must be created via [`GrantTable::pass_on`].
    InvalidSource(&'static str),
    /// `GrantChoices` violated structural rules.
    InvalidChoices(String),
    /// Channel's target database does not match the grant's object.
    ObjectMismatch {
        grant_id: GrantId,
        expected: DatabaseId,
        got: DatabaseId,
    },
    /// `(db_id, number)` is already registered in the capability table.
    DuplicateChannel(OpenChannel),
    /// Grant or channel counter overflowed `u64::MAX`.
    CounterOverflow(&'static str),
    /// Persisted state failed grant-table validation while loading.
    InvalidState(String),
}

impl fmt::Display for GrantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "grant {id} is not active"),
            Self::ParentNotFound(id) => write!(f, "parent grant {id} does not exist"),
            Self::ParentExpired(id) => write!(f, "parent grant {id} has already expired"),
            Self::AlreadyExpired { expiry, now } => {
                write!(f, "grant expiry {expiry} is already due (now={now})")
            }
            Self::DuplicateDatabaseGrant {
                holder,
                existing_grant,
                ..
            } => write!(
                f,
                "app {holder} already holds grant {existing_grant} for this database"
            ),
            Self::InvalidSource(msg) => write!(f, "invalid grant source: {msg}"),
            Self::InvalidChoices(msg) => write!(f, "invalid grant choices: {msg}"),
            Self::ObjectMismatch { grant_id, .. } => {
                write!(f, "channel database does not match grant {grant_id}")
            }
            Self::DuplicateChannel(ch) => {
                write!(f, "capability channel {} is already registered", ch.number)
            }
            Self::CounterOverflow(name) => write!(f, "grant table counter overflow: {name}"),
            Self::InvalidState(msg) => write!(f, "invalid persisted grants: {msg}"),
        }
    }
}

impl std::error::Error for GrantError {}

/// In-memory grant forest and capability table (single source of truth for authorization).
#[derive(Debug, Clone)]
pub struct GrantTable {
    next_grant_id: GrantId,
    next_channel_number: ChannelNumber,
    grants: BTreeMap<GrantId, GrantRecord>,
    children: HashMap<GrantId, Vec<GrantId>>,
    by_holder_db: HashMap<(AppId, DatabaseId), GrantId>,
    channels_by_grant: HashMap<GrantId, BTreeSet<OpenChannel>>,
    channel_to_grant: HashMap<OpenChannel, GrantId>,
}

impl Default for GrantTable {
    fn default() -> Self {
        Self::new()
    }
}

impl GrantTable {
    /// Create an empty grant table with IDs starting at 1.
    #[must_use]
    pub fn new() -> Self {
        Self {
            next_grant_id: 1,
            next_channel_number: 1,
            grants: BTreeMap::new(),
            children: HashMap::new(),
            by_holder_db: HashMap::new(),
            channels_by_grant: HashMap::new(),
            channel_to_grant: HashMap::new(),
        }
    }

    /// Populate an in-memory grant table from B1 [`crate::FixedConfig`] `(app_id, db_names)` pairs
    /// (D9). Never persisted to disk.
    #[must_use]
    pub fn populate_fixed(app_grants: &[(AppId, Vec<String>)]) -> Self {
        let mut table = Self::new();
        for (app_id, db_names) in app_grants {
            for name in db_names {
                let db_id = synthetic_fixed_db_id(name);
                // Ignore duplicates in a FixedConfig list.
                if table.by_holder_db.contains_key(&(*app_id, db_id)) {
                    continue;
                }
                let _ = table.issue(
                    *app_id,
                    GrantObject::Database(db_id),
                    GrantSource::Install,
                    GrantUntil::Revoked,
                    GrantChoices {
                        spaces: None,
                        accepted_optional: Vec::new(),
                        explicit_tables: Vec::new(),
                        passed_on_name: None,
                    },
                    0,
                );
            }
        }
        table
    }

    /// Load grants from a persisted [`BrokerState`] and immediately revoke:
    /// - every `AppCloses` grant (and its transitive descendants), and
    /// - every `Date(t)` grant with `t <= now_unix_secs` (and its transitive descendants).
    pub fn from_state(
        state: &BrokerState,
        now_unix_secs: u64,
    ) -> Result<(Self, RevokeOutcome), GrantError> {
        let mut table = Self::load(state)?;
        // Revoke all AppCloses grants and all overdue Date grants (plus their descendants).
        let startup_roots: Vec<GrantId> = table
            .grants
            .values()
            .filter(|g| match g.until {
                GrantUntil::AppCloses => true,
                GrantUntil::Date(t) => t <= now_unix_secs,
                GrantUntil::Revoked | GrantUntil::Once => false,
            })
            .map(|g| g.id)
            .collect();
        let expired = table.revoke_many(startup_roots);

        Ok((table, expired))
    }

    // Reload during management without treating a running app as closed.
    pub(crate) fn load(state: &BrokerState) -> Result<Self, GrantError> {
        if state.next_grant_id < 1 {
            return Err(GrantError::InvalidState(
                "next_grant_id must be at least 1".into(),
            ));
        }

        let mut table = Self {
            next_grant_id: state.next_grant_id,
            next_channel_number: 1,
            grants: BTreeMap::new(),
            children: HashMap::new(),
            by_holder_db: HashMap::new(),
            channels_by_grant: HashMap::new(),
            channel_to_grant: HashMap::new(),
        };

        for g in &state.grants {
            if g.id < 1 || g.id >= state.next_grant_id {
                return Err(GrantError::InvalidState(format!(
                    "grant id {} outside 1..{}",
                    g.id, state.next_grant_id
                )));
            }
            if table.grants.contains_key(&g.id) {
                return Err(GrantError::InvalidState(format!(
                    "duplicate grant id {}",
                    g.id
                )));
            }
            validate_choices(&g.choices, matches!(g.from, GrantSource::PassedOnBy(_)))?;

            let GrantObject::Database(db_id) = g.object;
            if let Some(&existing) = table.by_holder_db.get(&(g.holder, db_id)) {
                return Err(GrantError::DuplicateDatabaseGrant {
                    holder: g.holder,
                    db_id,
                    existing_grant: existing,
                });
            }
            if let GrantSource::PassedOnBy(pid) = g.from
                && (pid < 1 || pid >= g.id)
            {
                return Err(GrantError::InvalidState(format!(
                    "passed-on grant {} has invalid parent id {pid} (must be < {})",
                    g.id, g.id
                )));
            }

            table.by_holder_db.insert((g.holder, db_id), g.id);
            table.grants.insert(g.id, g.clone());
        }

        // Verify parent links and populate children adjacency.
        for g in table.grants.values() {
            if let GrantSource::PassedOnBy(pid) = g.from {
                let Some(parent) = table.grants.get(&pid) else {
                    return Err(GrantError::InvalidState(format!(
                        "passed-on grant {} references missing parent {pid}",
                        g.id
                    )));
                };
                if parent.object != g.object {
                    return Err(GrantError::InvalidState(format!(
                        "passed-on grant {} object differs from parent {pid}",
                        g.id
                    )));
                }
                table.children.entry(pid).or_default().push(g.id);
            }
        }

        Ok(table)
    }

    /// Keep channel numbers and any revocations that raced a management operation. A
    /// previously issued ID missing from this loop must never be brought back by a snapshot.
    pub(crate) fn publish(&mut self, mut next: Self) -> RevokeOutcome {
        let stale: Vec<_> = next
            .grants
            .keys()
            .copied()
            .filter(|id| *id < self.next_grant_id && !self.grants.contains_key(id))
            .collect();
        next.revoke_many(stale);
        let dropped: Vec<_> = self
            .grants
            .keys()
            .copied()
            .filter(|id| !next.grants.contains_key(id))
            .collect();
        let revoked = self.revoke_many(dropped);
        next.next_channel_number = self.next_channel_number;
        next.channels_by_grant = std::mem::take(&mut self.channels_by_grant);
        next.channel_to_grant = std::mem::take(&mut self.channel_to_grant);
        *self = next;
        revoked
    }

    pub(crate) fn has_channels(&self, db: DatabaseId) -> bool {
        self.channel_to_grant.keys().any(|ch| ch.db_id == db)
    }

    pub(crate) fn forget_store(&mut self, db: DatabaseId) {
        let numbers: Vec<_> = self
            .channel_to_grant
            .keys()
            .filter(|ch| ch.db_id == db)
            .map(|ch| ch.number)
            .collect();
        for n in numbers {
            self.remove_channel(db, n);
        }
    }

    /// Write the active grants and `next_grant_id` back into `state` (sorted ascending by
    /// [`GrantId`]).
    pub fn sync_to_state(&self, state: &mut BrokerState) {
        state.next_grant_id = self.next_grant_id;
        state.grants = self.grants.values().cloned().collect();
    }

    /// Next grant ID that will be allocated.
    #[must_use]
    pub fn next_grant_id(&self) -> GrantId {
        self.next_grant_id
    }

    /// Number of active grants in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.grants.len()
    }

    /// Returns `true` when there are no active grants.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    /// Iterate over all active grants in ascending [`GrantId`] order.
    pub fn iter(&self) -> impl Iterator<Item = &GrantRecord> {
        self.grants.values()
    }

    /// Look up a grant by ID (without checking wall-clock `Date` expiry).
    #[must_use]
    pub fn get(&self, grant_id: GrantId) -> Option<&GrantRecord> {
        self.grants.get(&grant_id)
    }

    /// Returns `true` if `grant_id` exists and neither it nor any of its `PassedOnBy` ancestors
    /// has a `Date(t)` expiry with `t <= now_unix_secs`.
    #[must_use]
    pub fn is_active(&self, grant_id: GrantId, now_unix_secs: u64) -> bool {
        let mut cur = grant_id;
        loop {
            let Some(g) = self.grants.get(&cur) else {
                return false;
            };
            if let GrantUntil::Date(t) = g.until
                && t <= now_unix_secs
            {
                return false;
            }
            match g.from {
                GrantSource::PassedOnBy(pid) => {
                    debug_assert!(pid < cur, "grant parent id must be strictly smaller");
                    cur = pid;
                }
                GrantSource::Install | GrantSource::Prompt | GrantSource::Picked => return true,
            }
        }
    }

    /// Issue a new non-passed-on grant (`Install`, `Prompt`, or `Picked`).
    pub fn issue(
        &mut self,
        holder: AppId,
        object: GrantObject,
        from: GrantSource,
        until: GrantUntil,
        choices: GrantChoices,
        now_unix_secs: u64,
    ) -> Result<GrantId, GrantError> {
        if matches!(from, GrantSource::PassedOnBy(_)) {
            return Err(GrantError::InvalidSource(
                "use pass_on() to create a PassedOnBy grant",
            ));
        }
        validate_choices(&choices, false)?;
        if let GrantUntil::Date(expiry) = until
            && expiry <= now_unix_secs
        {
            return Err(GrantError::AlreadyExpired {
                expiry,
                now: now_unix_secs,
            });
        }

        let GrantObject::Database(db_id) = object;
        if let Some(&existing) = self.by_holder_db.get(&(holder, db_id)) {
            return Err(GrantError::DuplicateDatabaseGrant {
                holder,
                db_id,
                existing_grant: existing,
            });
        }

        let id = self.allocate_grant_id()?;
        let record = GrantRecord {
            id,
            holder,
            object,
            from,
            until,
            choices,
        };
        self.by_holder_db.insert((holder, db_id), id);
        self.grants.insert(id, record);
        Ok(id)
    }

    /// Create a child grant derived from `parent_id` for `recipient` with explicit narrowed
    /// choices.
    ///
    /// Guarantees `child_id > parent_id` (no cycles) and enforces at most one database grant per
    /// `(recipient, db_id)` (D8).
    pub fn pass_on(
        &mut self,
        parent_id: GrantId,
        recipient: AppId,
        until: GrantUntil,
        choices: GrantChoices,
        now_unix_secs: u64,
    ) -> Result<GrantId, GrantError> {
        let Some(parent) = self.grants.get(&parent_id) else {
            return Err(GrantError::ParentNotFound(parent_id));
        };
        if !self.is_active(parent_id, now_unix_secs) {
            return Err(GrantError::ParentExpired(parent_id));
        }
        validate_choices(&choices, true)?;
        if let GrantUntil::Date(expiry) = until
            && expiry <= now_unix_secs
        {
            return Err(GrantError::AlreadyExpired {
                expiry,
                now: now_unix_secs,
            });
        }

        let object = parent.object.clone();
        let GrantObject::Database(db_id) = object;
        if let Some(&existing) = self.by_holder_db.get(&(recipient, db_id)) {
            return Err(GrantError::DuplicateDatabaseGrant {
                holder: recipient,
                db_id,
                existing_grant: existing,
            });
        }

        let id = self.allocate_grant_id()?;
        debug_assert!(id > parent_id);
        let record = GrantRecord {
            id,
            holder: recipient,
            object,
            from: GrantSource::PassedOnBy(parent_id),
            until,
            choices,
        };
        self.by_holder_db.insert((recipient, db_id), id);
        self.children.entry(parent_id).or_default().push(id);
        self.grants.insert(id, record);
        Ok(id)
    }

    /// Update the stored choices of an existing grant in place (used during app updates when
    /// accepted optional items or spaces are preserved/narrowed without revoking the grant).
    pub fn update_choices(
        &mut self,
        grant_id: GrantId,
        choices: GrantChoices,
    ) -> Result<(), GrantError> {
        let Some(grant) = self.grants.get_mut(&grant_id) else {
            return Err(GrantError::NotFound(grant_id));
        };
        validate_choices(&choices, matches!(grant.from, GrantSource::PassedOnBy(_)))?;
        grant.choices = choices;
        Ok(())
    }

    /// Look up the active database grant for `(holder, db_id)` at `now_unix_secs`, returning `None`
    /// if absent or if it (or any ancestor) has already passed its `Date` expiry.
    #[must_use]
    pub fn active_database_grant(
        &self,
        holder: AppId,
        db_id: &DatabaseId,
        now_unix_secs: u64,
    ) -> Option<&GrantRecord> {
        let &id = self.by_holder_db.get(&(holder, *db_id))?;
        if self.is_active(id, now_unix_secs) {
            self.grants.get(&id)
        } else {
            None
        }
    }

    /// Look up the stored database grant for `(holder, db_id)` regardless of wall clock.
    #[must_use]
    pub fn grant_for_holder_and_db(
        &self,
        holder: AppId,
        db_id: &DatabaseId,
    ) -> Option<&GrantRecord> {
        let &id = self.by_holder_db.get(&(holder, *db_id))?;
        self.grants.get(&id)
    }

    /// Return all grants currently held by `holder` in ascending [`GrantId`] order.
    #[must_use]
    pub fn grants_for_holder(&self, holder: AppId) -> Vec<&GrantRecord> {
        self.grants
            .values()
            .filter(|g| g.holder == holder)
            .collect()
    }

    /// Return all grants currently targeting `db_id` in ascending [`GrantId`] order.
    #[must_use]
    pub fn grants_for_database(&self, db_id: &DatabaseId) -> Vec<&GrantRecord> {
        self.grants
            .values()
            .filter(|g| matches!(g.object, GrantObject::Database(id) if &id == db_id))
            .collect()
    }

    /// Find an active `PassedOnBy` grant for `holder` matching `passed_on_name == Some(name)`.
    #[must_use]
    pub fn find_passed_on_by_name(
        &self,
        holder: AppId,
        name: &str,
        now_unix_secs: u64,
    ) -> Option<&GrantRecord> {
        self.grants.values().find(|g| {
            g.holder == holder
                && matches!(g.from, GrantSource::PassedOnBy(_))
                && g.choices.passed_on_name.as_deref() == Some(name)
                && self.is_active(g.id, now_unix_secs)
        })
    }

    /// Earliest `GrantUntil::Date(unix_secs)` among all currently active grants, or `None` if no
    /// active grant has a `Date` expiry.
    #[must_use]
    pub fn next_expiry_secs(&self) -> Option<u64> {
        self.grants
            .values()
            .filter_map(|g| match g.until {
                GrantUntil::Date(t) => Some(t),
                GrantUntil::Revoked | GrantUntil::AppCloses | GrantUntil::Once => None,
            })
            .min()
    }

    /// Revoke `grant_id` and every grant passed on from it (directly or transitively), removing
    /// and returning all open channels derived from them.
    ///
    /// Idempotent: revoking a missing/already-revoked grant returns an empty [`RevokeOutcome`].
    pub fn revoke(&mut self, grant_id: GrantId) -> RevokeOutcome {
        self.revoke_many([grant_id])
    }

    /// Expire every grant whose `GrantUntil::Date(t)` satisfies `t <= now_unix_secs`, along with
    /// all of their transitive descendants and open channels.
    pub fn expire_due(&mut self, now_unix_secs: u64) -> RevokeOutcome {
        let roots: Vec<GrantId> = self
            .grants
            .values()
            .filter(|g| matches!(g.until, GrantUntil::Date(t) if t <= now_unix_secs))
            .map(|g| g.id)
            .collect();
        self.revoke_many(roots)
    }

    /// Revoke every `AppCloses` grant held by `holder` (when `holder`'s broker channel closes),
    /// along with all transitive descendants (even those held by other apps) and open channels.
    pub fn revoke_app_closes(&mut self, holder: AppId) -> RevokeOutcome {
        let roots: Vec<GrantId> = self
            .grants
            .values()
            .filter(|g| g.holder == holder && matches!(g.until, GrantUntil::AppCloses))
            .map(|g| g.id)
            .collect();
        self.revoke_many(roots)
    }

    /// Revoke every grant held by `holder` (e.g. during `remove_app`), along with all transitive
    /// descendants and open channels.
    pub fn revoke_all_for_holder(&mut self, holder: AppId) -> RevokeOutcome {
        let roots: Vec<GrantId> = self
            .grants
            .values()
            .filter(|g| g.holder == holder)
            .map(|g| g.id)
            .collect();
        self.revoke_many(roots)
    }

    /// Allocate a fresh monotonic capability channel number (in-memory only).
    pub fn next_channel_number(&mut self) -> ChannelNumber {
        let n = self.next_channel_number;
        self.next_channel_number = n
            .checked_add(1)
            .expect("capability channel number exhausted u64");
        n
    }

    /// Record an open capability channel `(db_id, number)` derived from `grant_id`.
    ///
    /// If the grant has `GrantUntil::Once`, the grant (and any descendants) is immediately revoked
    /// right after recording the channel, returning `Ok(Some(outcome))`.
    pub fn record_channel(
        &mut self,
        grant_id: GrantId,
        db_id: DatabaseId,
        number: ChannelNumber,
        now_unix_secs: u64,
    ) -> Result<Option<RevokeOutcome>, GrantError> {
        if !self.is_active(grant_id, now_unix_secs) {
            return Err(GrantError::NotFound(grant_id));
        }
        let grant = self
            .grants
            .get(&grant_id)
            .ok_or(GrantError::NotFound(grant_id))?;
        let GrantObject::Database(expected_db) = grant.object;
        if expected_db != db_id {
            return Err(GrantError::ObjectMismatch {
                grant_id,
                expected: expected_db,
                got: db_id,
            });
        }
        let ch = OpenChannel { db_id, number };
        if self.channel_to_grant.contains_key(&ch) {
            return Err(GrantError::DuplicateChannel(ch));
        }
        let is_once = matches!(grant.until, GrantUntil::Once);

        self.channel_to_grant.insert(ch, grant_id);
        self.channels_by_grant
            .entry(grant_id)
            .or_default()
            .insert(ch);

        if is_once {
            Ok(Some(self.revoke(grant_id)))
        } else {
            Ok(None)
        }
    }

    /// Remove a closed capability channel `(db_id, number)` from the capability table.
    ///
    /// Idempotent: returns `None` if already removed (e.g. by prior revocation).
    pub fn remove_channel(&mut self, db_id: DatabaseId, number: ChannelNumber) -> Option<GrantId> {
        let ch = OpenChannel { db_id, number };
        let grant_id = self.channel_to_grant.remove(&ch)?;
        if let Some(set) = self.channels_by_grant.get_mut(&grant_id) {
            set.remove(&ch);
            if set.is_empty() {
                self.channels_by_grant.remove(&grant_id);
            }
        }
        Some(grant_id)
    }

    /// List open channels currently recorded for `grant_id`.
    #[must_use]
    pub fn channels_for_grant(&self, grant_id: GrantId) -> Vec<OpenChannel> {
        self.channels_by_grant
            .get(&grant_id)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Total number of open capability channels tracked across all grants.
    #[must_use]
    pub fn open_channel_count(&self) -> usize {
        self.channel_to_grant.len()
    }

    /// Assert all internal index invariants (useful in tests and fuzz harnesses).
    pub fn assert_invariants(&self) {
        assert!(self.next_grant_id >= 1);

        // 1. by_holder_db matches grants 1-to-1.
        assert_eq!(self.by_holder_db.len(), self.grants.len());
        for (&gid, g) in &self.grants {
            assert_eq!(g.id, gid);
            assert!(gid >= 1 && gid < self.next_grant_id);
            let GrantObject::Database(db_id) = g.object;
            assert_eq!(self.by_holder_db.get(&(g.holder, db_id)), Some(&gid));
            if let GrantSource::PassedOnBy(pid) = g.from {
                assert!(pid >= 1 && pid < gid);
                let parent = self
                    .grants
                    .get(&pid)
                    .expect("active child must have active parent");
                assert_eq!(parent.object, g.object);
                assert!(
                    self.children
                        .get(&pid)
                        .is_some_and(|kids| kids.contains(&gid)),
                    "children index missing {pid} -> {gid}"
                );
            }
        }

        // 2. children map contains only active parent -> active child links without duplicates.
        for (&pid, kids) in &self.children {
            assert!(self.grants.contains_key(&pid));
            assert!(!kids.is_empty());
            let mut seen = HashSet::new();
            for &cid in kids {
                assert!(seen.insert(cid), "duplicate child {cid} under {pid}");
                let child = self.grants.get(&cid).expect("dangling child id");
                assert_eq!(child.from, GrantSource::PassedOnBy(pid));
            }
        }

        // 3. capability table forward and reverse maps match 1-to-1 and reference active grants.
        let mut total_forward = 0usize;
        for (&gid, chans) in &self.channels_by_grant {
            let grant = self
                .grants
                .get(&gid)
                .expect("capability entry for inactive grant");
            let GrantObject::Database(expected_db) = grant.object;
            assert!(!chans.is_empty());
            for &ch in chans {
                assert_eq!(ch.db_id, expected_db);
                assert_eq!(self.channel_to_grant.get(&ch), Some(&gid));
                total_forward += 1;
            }
        }
        assert_eq!(total_forward, self.channel_to_grant.len());
    }

    fn allocate_grant_id(&mut self) -> Result<GrantId, GrantError> {
        let id = self.next_grant_id;
        self.next_grant_id = id
            .checked_add(1)
            .ok_or(GrantError::CounterOverflow("next_grant_id"))?;
        Ok(id)
    }

    pub(crate) fn revoke_many(
        &mut self,
        roots: impl IntoIterator<Item = GrantId>,
    ) -> RevokeOutcome {
        let mut to_revoke = BTreeSet::new();
        let mut queue = VecDeque::new();

        for root in roots {
            if self.grants.contains_key(&root) && to_revoke.insert(root) {
                queue.push_back(root);
            }
        }

        while let Some(gid) = queue.pop_front() {
            if let Some(kids) = self.children.get(&gid) {
                for &kid in kids {
                    if to_revoke.insert(kid) {
                        queue.push_back(kid);
                    }
                }
            }
        }

        if to_revoke.is_empty() {
            return RevokeOutcome::default();
        }

        let mut outcome = RevokeOutcome::default();

        // `to_revoke` is a BTreeSet, so grants are removed in ascending `GrantId` order (parents
        // always precede children).
        for &gid in &to_revoke {
            let Some(grant) = self.grants.remove(&gid) else {
                continue;
            };
            let GrantObject::Database(db_id) = grant.object;
            self.by_holder_db.remove(&(grant.holder, db_id));
            self.children.remove(&gid);

            if let GrantSource::PassedOnBy(pid) = grant.from
                && !to_revoke.contains(&pid)
                && let Some(kids) = self.children.get_mut(&pid)
            {
                kids.retain(|&k| k != gid);
                if kids.is_empty() {
                    self.children.remove(&pid);
                }
            }

            if let Some(chans) = self.channels_by_grant.remove(&gid) {
                for ch in chans {
                    self.channel_to_grant.remove(&ch);
                    outcome.closed_channels.push(RevokedChannel {
                        grant_id: gid,
                        holder: grant.holder,
                        db_id: ch.db_id,
                        number: ch.number,
                    });
                }
            }

            outcome.revoked_grants.push(RevokedGrant {
                id: gid,
                holder: grant.holder,
                object: grant.object,
            });
        }

        outcome
    }
}

fn validate_choices(choices: &GrantChoices, is_passed_on: bool) -> Result<(), GrantError> {
    if let Some(spaces) = &choices.spaces {
        if spaces.is_empty() {
            return Err(GrantError::InvalidChoices(
                "spaces list must not be empty".into(),
            ));
        }
        if spaces.len() > MAX_GRANT_SPACES {
            return Err(GrantError::InvalidChoices(format!(
                "spaces list exceeds {MAX_GRANT_SPACES} entries"
            )));
        }
        let mut seen = HashSet::with_capacity(spaces.len());
        for &s in spaces {
            if !seen.insert(s) {
                return Err(GrantError::InvalidChoices(format!(
                    "duplicate space id {s}"
                )));
            }
        }
    }
    if !is_passed_on {
        if !choices.explicit_tables.is_empty() {
            return Err(GrantError::InvalidChoices(
                "non-passed-on grant must not specify explicit_tables".into(),
            ));
        }
        if choices.passed_on_name.is_some() {
            return Err(GrantError::InvalidChoices(
                "non-passed-on grant must not specify passed_on_name".into(),
            ));
        }
    }
    Ok(())
}

// ============================================================================
// Single `CLOCK_REALTIME` `timerfd` for nearest future `Date` expiry
// ============================================================================

/// Outcome of reading a non-blocking `CLOCK_REALTIME` `timerfd` armed with
/// `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerRead {
    /// Timer fired `u64` time(s).
    Expired(u64),
    /// `CLOCK_REALTIME` was stepped discontinuously (`ECANCELED`).
    ClockJumped,
    /// Non-blocking read returned `EAGAIN` / `EWOULDBLOCK`.
    WouldBlock,
}

/// Expire every grant due at or before `now_unix_secs`, then arm or disarm the expiry timer for
/// the nearest remaining future `Date` expiry via `set_timer`.
///
/// Guarantees that `0` and past timestamps (`<= now_unix_secs`) are NEVER passed to `set_timer`.
///
/// An error of the timer comes next to the outcome and not in its place. The grants are gone from the
/// table, so nobody reports them a second time.
pub fn expire_and_sync_timer<F>(
    grants: &mut GrantTable,
    now_unix_secs: u64,
    mut set_timer: F,
) -> (RevokeOutcome, io::Result<()>)
where
    F: FnMut(Option<u64>) -> io::Result<()>,
{
    let outcome = grants.expire_due(now_unix_secs);
    let next = grants.next_expiry_secs();
    if let Some(target) = next {
        debug_assert!(
            target > now_unix_secs && target > 0,
            "next_expiry_secs ({target}) must be strictly in the future (now={now_unix_secs})"
        );
    }
    (outcome, set_timer(next))
}

/// Handle one `timerfd` wakeup event (`Expired`, `ClockJumped`, or `WouldBlock`) against
/// `grants` and `now_unix_secs`.
///
/// On both [`TimerRead::Expired`] and [`TimerRead::ClockJumped`] (`ECANCELED`), re-evaluates all
/// `Date` expiries against `now_unix_secs` and re-arms (or disarms) via `set_timer`.
pub fn handle_timer_read<F>(
    grants: &mut GrantTable,
    read: TimerRead,
    now_unix_secs: u64,
    set_timer: F,
) -> (RevokeOutcome, io::Result<()>)
where
    F: FnMut(Option<u64>) -> io::Result<()>,
{
    match read {
        TimerRead::WouldBlock => (RevokeOutcome::default(), Ok(())),
        TimerRead::Expired(_) | TimerRead::ClockJumped => {
            expire_and_sync_timer(grants, now_unix_secs, set_timer)
        }
    }
}

/// Linux `CLOCK_REALTIME` `timerfd` wrapper armed solely for the nearest future `Date` expiry.
pub struct ExpiryTimer {
    fd: OwnedFd,
    armed_unix_secs: Option<u64>,
}

impl ExpiryTimer {
    /// Create a new disarmed `CLOCK_REALTIME` `timerfd` (`TFD_NONBLOCK | TFD_CLOEXEC`).
    pub fn new() -> io::Result<Self> {
        let raw = unsafe {
            libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC)
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(raw) },
            armed_unix_secs: None,
        })
    }

    #[must_use]
    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Currently armed absolute Unix timestamp, or `None` if disarmed.
    #[must_use]
    pub fn armed_unix_secs(&self) -> Option<u64> {
        self.armed_unix_secs
    }

    /// Query the kernel's actual remaining time until expiration via `timerfd_gettime`, returning
    /// `None` if disarmed.
    pub fn kernel_remaining(&self) -> io::Result<Option<Duration>> {
        let mut cur: libc::itimerspec = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::timerfd_gettime(self.fd.as_raw_fd(), &mut cur) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        if cur.it_value.tv_sec == 0 && cur.it_value.tv_nsec == 0 {
            Ok(None)
        } else {
            let secs = u64::try_from(cur.it_value.tv_sec).unwrap_or(0);
            let nanos = u32::try_from(cur.it_value.tv_nsec).unwrap_or(0);
            Ok(Some(Duration::new(secs, nanos)))
        }
    }

    /// Read the non-blocking `timerfd` after `epoll` reports `EPOLLIN`.
    pub fn read(&self) -> io::Result<TimerRead> {
        let mut expirations: u64 = 0;
        loop {
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    (&mut expirations as *mut u64).cast(),
                    std::mem::size_of::<u64>(),
                )
            };
            if n == std::mem::size_of::<u64>() as isize {
                return Ok(TimerRead::Expired(expirations));
            }
            if n < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::ECANCELED) => return Ok(TimerRead::ClockJumped),
                    Some(libc::EAGAIN) => return Ok(TimerRead::WouldBlock),
                    _ => return Err(err),
                }
            }
            return Ok(TimerRead::WouldBlock);
        }
    }

    /// Arm the `timerfd` for absolute Unix timestamp `Some(secs)` (`secs >= 1`, using
    /// `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`) or disarm it for `None`.
    ///
    /// When `force` is `false`, avoids redundant `timerfd_settime` syscalls if the target matches
    /// the currently armed timestamp. Pass `force = true` after [`TimerRead::Expired`] or
    /// [`TimerRead::ClockJumped`] so the kernel timer is always refreshed.
    pub fn set_target(&mut self, target_unix_secs: Option<u64>, force: bool) -> io::Result<()> {
        if !force && self.armed_unix_secs == target_unix_secs {
            return Ok(());
        }

        match target_unix_secs {
            None => {
                let zero = libc::itimerspec {
                    it_interval: libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    },
                    it_value: libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    },
                };
                let rc = unsafe {
                    libc::timerfd_settime(self.fd.as_raw_fd(), 0, &zero, std::ptr::null_mut())
                };
                if rc < 0 {
                    return Err(io::Error::last_os_error());
                }
                self.armed_unix_secs = None;
                Ok(())
            }
            Some(0) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to pass 0 to TFD_TIMER_ABSTIME (already-due grant must expire immediately)",
            )),
            Some(secs) => {
                let clamped = secs.min(i64::MAX as u64) as libc::time_t;
                let spec = libc::itimerspec {
                    it_interval: libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    },
                    it_value: libc::timespec {
                        tv_sec: clamped,
                        tv_nsec: 0,
                    },
                };
                let flags = libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET;
                let rc = unsafe {
                    libc::timerfd_settime(self.fd.as_raw_fd(), flags, &spec, std::ptr::null_mut())
                };
                if rc < 0 {
                    return Err(io::Error::last_os_error());
                }
                self.armed_unix_secs = Some(secs);
                Ok(())
            }
        }
    }

    /// Expire all due grants in `grants` against `now_unix_secs` and synchronize the kernel
    /// `timerfd` with the nearest remaining future `Date` expiry.
    pub fn sync_with_grants(
        &mut self,
        grants: &mut GrantTable,
        now_unix_secs: u64,
        force: bool,
    ) -> (RevokeOutcome, io::Result<()>) {
        expire_and_sync_timer(grants, now_unix_secs, |target| {
            self.set_target(target, force)
        })
    }

    /// Read the `timerfd` and process any expiration or `ECANCELED` wall-clock jump.
    pub fn on_readable(
        &mut self,
        grants: &mut GrantTable,
        now_unix_secs: u64,
    ) -> (RevokeOutcome, io::Result<()>) {
        // After an error, look at the clock all the same.
        let ev = self.read().unwrap_or(TimerRead::ClockJumped);
        handle_timer_read(grants, ev, now_unix_secs, |target| {
            self.set_target(target, true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_a_busy_workers_snapshot_preserves_revocations_and_new_channels() {
        let mut live = GrantTable::populate_fixed(&[(1, vec!["a".into()]), (2, vec!["b".into()])]);
        let snapshot = live.clone();
        let db = synthetic_fixed_db_id("b");
        let revoked = live.grants_for_holder(1)[0].id;
        let kept = live.grants_for_holder(2)[0].id;
        live.revoke(revoked);
        let number = live.next_channel_number();
        live.record_channel(kept, db, number, 0).unwrap();
        assert!(live.publish(snapshot).is_empty());
        assert!(!live.is_active(revoked, 0));
        assert_eq!(
            live.channels_for_grant(kept),
            vec![OpenChannel { db_id: db, number }]
        );
        assert!(live.next_channel_number() > number);
        live.assert_invariants();
    }
}
