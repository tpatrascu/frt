//! Authenticated, encrypted exchange between the devices of a space.
//!
//! There is one rule: each device says what it has, and gets what it lacks. Every message on the
//! wire is wrapped in a [`WireMessage`] signed by the sender's `DeviceKey` and checked against
//! active certified membership before touching any state or per-device flood quota.
//!
//! **Byzantine-safe [`Stop`] rules:**
//! - `HistoriesDiffer` triggers ONLY from a home-signed [`HomeCheckpoint`] or [`OrderBatch`] that
//!   disagrees with our own log hash at that index.
//! - `NumberUsedTwice` triggers ONLY from a home-signed [`OrderBatch`] containing our own
//!   `DeviceKey` with a conflicting payload or a number `>= next_number` (never from `Have.seen`).
//! - `NumberMissing` triggers from a home-signed [`OrderBatch`] skipping a device number, or from
//!   the authenticated home's `Have` when our outbox lacks already-confirmed numbers.
//! - `RowsDiffer` triggers ONLY from the authenticated home's `Have` matching our verified
//!   [`HomeCheckpoint`] at `log_number` with a different `LtHash16` digest.
//!
//! A hostile non-home device can therefore never stop a space on honest devices, freeze the home
//! with fake log heights, or starve honest devices by flooding.

use std::collections::{BTreeMap, BTreeSet};

use crate::apply::Outcome;
use crate::change::Change;
use crate::crypto::{DeviceKey, DeviceSecret, EpochKey, SpaceTag, space_tag};
use crate::envelope::{Envelope, EpochKeyPackage, OrderBatch};
use crate::errors::{Error, Result, Stop};
use crate::governance::{LogPayload, SignedGovOp, SpaceMembers};
use crate::hash::after_entry;
use crate::limits::{FloodConfig, FloodDecision, FloodGuard};
use crate::message::{
    Changes, Entries, Have, KeyWrap, MESSAGE_LIMIT, Message, RemovedNotice, WireMessage,
};
use crate::ordered::{Entry, Member, OrderSigRecord, Taken, decode_order_sig};
use crate::tx::{EpochRecord, Hash, Limit, Meta, Records, Tx};

/// A signed wire message and the device that it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub to: DeviceKey,
    pub message: WireMessage,
}

/// One device while it is in contact with others. After a restart, it begins anew.
///
/// Messages are returned only after everything in them was saved. After an [`Error::Device`], some
/// of them may be missing. Then connect to the partners again.
///
/// An [`Error::Stop`] is saved. From then on, every call returns it, until the space is repaired.
#[derive(Debug, Clone)]
pub struct Session<'a> {
    member: Member<'a>,
    secret: DeviceSecret,
    partners: BTreeSet<DeviceKey>,
    /// Only on the home: the highest home-checkpoint-verified log number reported by each peer.
    /// Updating only from home-verified checkpoints prevents a hostile peer from freezing the home
    /// with a spoofed high `log_number`.
    ends: BTreeMap<DeviceKey, u64>,
    flood: FloodGuard,
    /// HPKE epoch key packages queued for delivery or relaying, keyed by `(epoch, recipient)`.
    pending_key_wraps: BTreeMap<(u64, DeviceKey), EpochKeyPackage>,
    /// Owner-signed removal notices queued for delivery to removed devices.
    pending_removals: BTreeMap<DeviceKey, RemovedNotice>,
    /// Authenticated owner-signed removal notice received for this device/person, if any.
    received_removal: Option<RemovedNotice>,
}

impl<'a> Session<'a> {
    pub fn new(member: Member<'a>, secret: DeviceSecret) -> Self {
        Self::with_flood_config(member, secret, FloodConfig::default())
    }

    pub fn with_flood_config(
        member: Member<'a>,
        secret: DeviceSecret,
        flood_config: FloodConfig,
    ) -> Self {
        assert_eq!(
            secret.public(),
            member.device,
            "Session DeviceSecret must match Member::device"
        );
        Self {
            member,
            secret,
            partners: BTreeSet::new(),
            ends: BTreeMap::new(),
            flood: FloodGuard::new(flood_config),
            pending_key_wraps: BTreeMap::new(),
            pending_removals: BTreeMap::new(),
            received_removal: None,
        }
    }

    pub fn member(&self) -> Member<'a> {
        self.member
    }

    pub fn secret(&self) -> &DeviceSecret {
        &self.secret
    }

    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.flood.set_now_ms(now_ms);
    }

    pub fn advance_time_ms(&mut self, delta_ms: u64) {
        self.flood.advance_ms(delta_ms);
    }

    pub fn flood_guard(&self) -> &FloodGuard {
        &self.flood
    }

    pub fn flood_guard_mut(&mut self) -> &mut FloodGuard {
        &mut self.flood
    }

    /// Queue HPKE-wrapped epoch keys to be delivered to partners when connected or catching up.
    pub fn queue_key_wraps(&mut self, packages: impl IntoIterator<Item = EpochKeyPackage>) {
        for pkg in packages {
            if pkg.space == self.member.space {
                self.pending_key_wraps.insert((pkg.epoch, pkg.device), pkg);
            }
        }
    }

    /// Queue an owner-signed removal notice to deliver to a removed device.
    pub fn queue_removed_notice(&mut self, device: DeviceKey, notice: RemovedNotice) {
        if notice.space == self.member.space {
            self.pending_removals.insert(device, notice);
        }
    }

    /// The authenticated owner-signed removal notice targeting this device/person, if received.
    pub fn received_removal(&self) -> Option<&RemovedNotice> {
        self.received_removal.as_ref()
    }

    /// A device can be reached now. Also after the connection was interrupted for a moment, since
    /// messages may be lost.
    pub fn connect<T: Tx>(&mut self, tx: &T, partner: DeviceKey) -> Result<Vec<Outgoing>> {
        let _meta = self.member.meta(tx)?;
        if let Some(notice) = self.pending_removals.get(&partner) {
            return Ok(vec![
                self.sign_outgoing(partner, Message::RemovedNotice(notice.clone())),
            ]);
        }
        let have = self.have(tx)?;
        self.partners.insert(partner);
        Ok(vec![Outgoing {
            to: partner,
            message: have,
        }])
    }

    pub fn disconnect(&mut self, partner: DeviceKey) {
        self.partners.remove(&partner);
    }

    /// Make a change on this device, see [`Member::local`].
    ///
    /// While the home fetches entries that it has lost, it fails with [`Error::Device`]. The next
    /// number may be used already.
    ///
    /// After an error, the change is not saved, so the user can make it again. Only after
    /// [`Error::Unknown`], nobody knows until the database is opened again.
    pub fn local<T: Tx>(
        &mut self,
        tx: &mut T,
        change: &Change,
    ) -> Result<(Outcome, Vec<Outgoing>)> {
        let meta = self.member.meta(tx)?;
        if self.has_lost_entries(&meta) {
            return Err(Error::Device(format!(
                "the home first fetches the entries up to {}, which it has lost",
                self.known_end()
            )));
        }
        // Read before saving so nothing fails after commit.
        let seen = tx.seen()?;
        let epochs = tx.epochs()?;
        if meta.home == self.member.device && !epochs.contains_key(&meta.epoch) {
            return Err(Error::Device(format!(
                "waiting for epoch {} key before ordering local changes",
                meta.epoch
            )));
        }
        let (outcome, meta) = self.member.local_signed(tx, &self.secret, change)?;
        let (have_epoch, tag) = best_epoch_in_map(&epochs, meta.epoch)?;
        let is_home = meta.home == self.member.device;
        let messages = match outcome {
            Outcome::DoesNotApply(_) => vec![],
            // Only the home can do anything with a change that is not in the log.
            Outcome::Applied(_) => (self.partners.iter())
                .filter(|&&partner| is_home || partner == meta.home)
                .map(|&to| Outgoing {
                    to,
                    message: self.have_with(&meta, have_epoch, tag, seen.clone()),
                })
                .collect(),
        };
        Ok((outcome, messages))
    }

    /// Submit a signed governance operation on this device, optionally storing a fresh epoch key
    /// atomically when `op` rotates the epoch (`RemoveMember` / `RemoveDevice`).
    pub fn local_gov<T: Tx>(
        &mut self,
        tx: &mut T,
        op: &SignedGovOp,
    ) -> Result<(bool, Vec<Outgoing>)> {
        self.local_gov_with_epoch_key(tx, op, None)
    }

    pub fn local_gov_with_epoch_key<T: Tx>(
        &mut self,
        tx: &mut T,
        op: &SignedGovOp,
        new_epoch_key: Option<EpochKey>,
    ) -> Result<(bool, Vec<Outgoing>)> {
        let meta = self.member.meta(tx)?;
        if self.has_lost_entries(&meta) {
            return Err(Error::Device(format!(
                "the home first fetches the entries up to {}, which it has lost",
                self.known_end()
            )));
        }
        let seen = tx.seen()?;
        let epochs = tx.epochs()?;
        let new_tag = new_epoch_key
            .as_ref()
            .map(|k| space_tag(k, self.member.space));
        let (applied, meta) =
            self.member
                .local_gov_signed(tx, Some(&self.secret), op, new_epoch_key)?;
        if !applied {
            return Ok((false, vec![]));
        }
        let (have_epoch, tag) = match epochs.get(&meta.epoch) {
            Some(rec) => (meta.epoch, rec.space_tag),
            None => match new_tag {
                Some(t) => (meta.epoch, t),
                None => best_epoch_in_map(&epochs, meta.epoch)?,
            },
        };
        let is_home = meta.home == self.member.device;
        let mut messages = Vec::new();
        for &partner in &self.partners {
            if !is_home && partner != meta.home {
                continue;
            }
            if let Some(notice) = self.pending_removals.get(&partner) {
                messages.push(self.sign_outgoing(partner, Message::RemovedNotice(notice.clone())));
                continue;
            }
            let wrap_tag = epochs
                .get(&have_epoch.saturating_sub(1))
                .map_or(tag, |r| r.space_tag);
            let mut pkgs: Vec<EpochKeyPackage> = self
                .pending_key_wraps
                .iter()
                .filter(|&(&(e, dev), _)| {
                    e == meta.epoch && (dev == partner || (!is_home && partner == meta.home))
                })
                .map(|(_, pkg)| pkg.clone())
                .collect();
            pkgs.sort_by_key(|p| p.device);
            pkgs.dedup_by_key(|p| p.device);
            if !pkgs.is_empty() {
                messages.push(self.sign_outgoing(
                    partner,
                    Message::KeyWrap(KeyWrap {
                        space_tag: wrap_tag,
                        packages: pkgs,
                    }),
                ));
            }
            messages.push(Outgoing {
                to: partner,
                message: self.have_with(&meta, have_epoch, tag, seen.clone()),
            });
        }
        Ok((true, messages))
    }

    /// Atomically commit one or more governance operations plus optional invitation table updates
    /// (used by [`crate::join::redeem_invitation`]).
    pub(crate) fn local_gov_batch_with_invites<T: Tx>(
        &mut self,
        tx: &mut T,
        ops: &[SignedGovOp],
        invites: BTreeMap<Hash, crate::tx::InviteRecord>,
    ) -> Result<(bool, Meta, Vec<Outgoing>)> {
        let meta = self.member.meta(tx)?;
        if self.has_lost_entries(&meta) {
            return Err(Error::Device(format!(
                "the home first fetches the entries up to {}, which it has lost",
                self.known_end()
            )));
        }
        let seen = tx.seen()?;
        let epochs = tx.epochs()?;
        let (applied, after_meta) =
            self.member
                .local_gov_batch_signed(tx, Some(&self.secret), ops, invites)?;
        if !applied {
            return Ok((false, after_meta, vec![]));
        }
        let (have_epoch, tag) = best_epoch_in_map(&epochs, after_meta.epoch)?;
        let is_home = after_meta.home == self.member.device;
        let messages = (self.partners.iter())
            .filter(|&&partner| is_home || partner == after_meta.home)
            .map(|&to| Outgoing {
                to,
                message: self.have_with(&after_meta, have_epoch, tag, seen.clone()),
            })
            .collect();
        Ok((true, after_meta, messages))
    }

    /// Take an authenticated wire message from another device.
    ///
    /// Unauthenticated, forged, unknown-space, revoked-sender, or flood-exceeding messages are
    /// dropped cleanly without mutating state or stopping the space.
    pub fn handle<T: Tx>(&mut self, tx: &mut T, wire: &WireMessage) -> Result<Vec<Outgoing>> {
        let meta = self.member.meta(tx)?;

        // 1. Strictly verify wire signature BEFORE checking membership or debiting flood quotas.
        if wire.verify().is_err() {
            return Ok(vec![]);
        }
        let from = wire.from;
        if from == self.member.device {
            return Ok(vec![]);
        }

        // 2. RemovedNotice is authenticated by an active Owner's PersonKey.
        if let Message::RemovedNotice(notice) = &wire.message {
            return self.on_removed_notice(tx, &meta, notice);
        }

        // JoinRequest / JoinResponse are handled by the join coordinator (Phase E).
        if matches!(
            wire.message,
            Message::JoinRequest(_) | Message::JoinResponse(_)
        ) {
            return Ok(vec![]);
        }

        // 3. Verify sender is an active certified device of an active member.
        let space_members =
            SpaceMembers::new(self.member.space, meta.epoch, tx.members()?, tx.devices()?);
        if !space_members.is_active_device(from) {
            // If we have a queued RemovedNotice for this removed device, send it and ignore.
            if let Some(notice) = self.pending_removals.get(&from) {
                return Ok(vec![
                    self.sign_outgoing(from, Message::RemovedNotice(notice.clone())),
                ]);
            }
            return Ok(vec![]);
        }

        // 4. Verify message space_tag matches one of our retained epochs for this space.
        let epochs = tx.epochs()?;
        let Some(tag) = wire.message.space_tag() else {
            return Ok(vec![]);
        };
        if !epochs.values().any(|rec| rec.space_tag == tag) {
            return Ok(vec![]);
        }

        // 5. Enforce per-device flood limits (after signature & membership checks).
        // For `Entries`, verify home signatures once here so genuine home-signed catch-up
        // advancing our log is not throttled by the byte bucket (while replayed/forged Entries
        // and all Changes are fully charged against the byte bucket).
        let wire_bytes = wire.encode().len();
        let (envelopes, changes) = match &wire.message {
            Message::Changes(c) => (c.envelopes.len(), c.total_items()),
            _ => (0, 0),
        };
        let verified_entries_prefix = match &wire.message {
            Message::Entries(e) => e
                .batches
                .iter()
                .take_while(|b| b.term == meta.term && b.verify_home(meta.home).is_ok())
                .count(),
            _ => 0,
        };
        let charge_bytes = match &wire.message {
            Message::Entries(e)
                if e.batches[..verified_entries_prefix]
                    .iter()
                    .any(|b| b.last_number().is_some_and(|n| n > meta.log_number)) =>
            {
                0
            }
            _ => wire_bytes,
        };
        if let FloodDecision::Drop(_) =
            self.flood
                .check_message(from, charge_bytes, envelopes, changes)
        {
            return Ok(vec![]);
        }

        let result = match &wire.message {
            Message::Have(have) => self.on_have(tx, &meta, &epochs, from, have),
            Message::Changes(changes) => self.on_changes(tx, &meta, &epochs, from, changes),
            Message::Entries(entries) => {
                self.on_entries(tx, &meta, from, &entries.batches[..verified_entries_prefix])
            }
            Message::KeyWrap(kw) => self.on_key_wrap(tx, &meta, &space_members, &epochs, from, kw),
            Message::JoinRequest(_) | Message::JoinResponse(_) | Message::RemovedNotice(_) => {
                unreachable!("handled above")
            }
        };
        if let Err(Error::Stop(stop)) = result {
            self.member.stop(tx, stop)?;
        }
        result
    }

    fn has_lost_entries(&self, meta: &Meta) -> bool {
        meta.log_number < self.known_end()
    }

    fn known_end(&self) -> u64 {
        self.ends.values().copied().max().unwrap_or(0)
    }

    fn sign_outgoing(&self, to: DeviceKey, message: Message) -> Outgoing {
        Outgoing {
            to,
            message: WireMessage::sign(&self.secret, message),
        }
    }

    fn best_epoch_tag<T: Tx>(&self, tx: &T, target_epoch: u64) -> Result<(u64, SpaceTag)> {
        let epochs = tx.epochs()?;
        best_epoch_in_map(&epochs, target_epoch)
    }

    fn on_removed_notice<T: Tx>(
        &mut self,
        tx: &T,
        meta: &Meta,
        notice: &RemovedNotice,
    ) -> Result<Vec<Outgoing>> {
        if notice.space != self.member.space {
            return Ok(vec![]);
        }
        let epochs = tx.epochs()?;
        if !epochs.values().any(|rec| rec.space_tag == notice.space_tag) {
            return Ok(vec![]);
        }
        let members = tx.members()?;
        let is_owner = members
            .get(&notice.owner)
            .is_some_and(|role| role.is_owner());
        if !is_owner || notice.verify().is_err() {
            return Ok(vec![]);
        }
        let my_person = tx.devices()?.get(&self.member.device).map(|d| d.person);
        let targets_me = notice.removed_device == Some(self.member.device)
            || (my_person.is_some() && notice.removed_person == my_person);
        if targets_me && notice.epoch > meta.epoch {
            self.received_removal = Some(notice.clone());
        }
        Ok(vec![])
    }

    fn on_have<T: Tx>(
        &mut self,
        tx: &T,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        from: DeviceKey,
        have: &Have,
    ) -> Result<Vec<Outgoing>> {
        let me = self.member.device;
        if have.term != meta.term {
            return Ok(vec![]);
        }
        // If we know `have.epoch`, its space_tag must match our record for that epoch.
        if let Some(rec) = epochs.get(&have.epoch)
            && rec.space_tag != have.space_tag
        {
            return Ok(vec![]);
        }

        // Validate HomeCheckpoint strictly before using it for HistoriesDiffer, RowsDiffer, or ends.
        let verified_cp = if let Some(cp) = &have.checkpoint {
            if cp.verify(meta.home).is_err()
                || cp.term != meta.term
                || cp.log_number > have.log_number
                || (cp.log_number == have.log_number && cp.log_hash != have.log_hash)
            {
                return Ok(vec![]);
            }
            if cp.log_number <= meta.log_number
                && let Some(our_hash) = hash_at(tx, meta, cp.log_number)?
                && our_hash != cp.log_hash
            {
                return Err(Error::Stop(Stop::HistoriesDiffer {
                    number: cp.log_number,
                }));
            }
            Some(*cp)
        } else {
            if have.log_number == 0 && have.log_hash != Hash::default() {
                return Ok(vec![]);
            }
            None
        };

        // Only the authenticated home's Have with matching verified checkpoint can trigger RowsDiffer.
        let same_verified_log = have.log_number == meta.log_number
            && (meta.log_number == 0
                || verified_cp.is_some_and(|cp| {
                    cp.log_number == meta.log_number && cp.log_hash == meta.log_hash
                }));
        if from == meta.home && same_verified_log && have.row_hash != meta.row_hash() {
            return Err(Error::Stop(Stop::RowsDiffer {
                number: meta.log_number,
            }));
        }

        // Update home's known peer height ONLY from a home-verified checkpoint.
        if meta.home == me {
            let verified_end = verified_cp.map_or(0, |cp| cp.log_number);
            self.ends.insert(from, verified_end);
        }

        let mut answers = Vec::new();
        // Deliver queued HPKE epoch key wraps for the next newer epoch (one epoch per KeyWrap
        // message, keeping KeyWrap's single-epoch wire invariant and avoiding out-of-order churn).
        let max_known_epoch = epochs
            .keys()
            .copied()
            .max()
            .unwrap_or(meta.epoch)
            .max(meta.epoch);
        if have.epoch < max_known_epoch {
            for epoch in (have.epoch + 1)..=max_known_epoch {
                let pkgs: Vec<EpochKeyPackage> = if meta.home != me && from == meta.home {
                    let mut epoch_pkgs: Vec<EpochKeyPackage> = self
                        .pending_key_wraps
                        .iter()
                        .filter(|&(&(e, _), _)| e == epoch)
                        .map(|(_, pkg)| pkg.clone())
                        .collect();
                    epoch_pkgs.sort_by_key(|p| p.device);
                    epoch_pkgs
                } else {
                    self.pending_key_wraps
                        .get(&(epoch, from))
                        .cloned()
                        .into_iter()
                        .collect()
                };
                if !pkgs.is_empty() {
                    answers.push(Message::KeyWrap(KeyWrap {
                        space_tag: have.space_tag,
                        packages: pkgs,
                    }));
                    break;
                }
            }
        }

        let number = have.log_number;
        if number < meta.log_number {
            if let Some(entries_msg) =
                self.entries(tx, have.space_tag, have.log_number, have.epoch)?
            {
                answers.push(entries_msg);
            }
            return Ok(answers
                .into_iter()
                .map(|m| self.sign_outgoing(from, m))
                .collect());
        }

        let ours_there = have.seen.get(&me).copied().unwrap_or(0);
        // Send pending Changes to home once we have caught up to home's log & epoch.
        if from == meta.home && number <= meta.log_number && have.epoch == meta.epoch {
            answers.extend(self.changes(tx, meta, epochs, ours_there)?);
        }
        let last_change = have.seen.get(&from).copied().unwrap_or(0);
        let lacks_changes = meta.home == me
            && !self.has_lost_entries(meta)
            && last_change > tx.seen()?.get(&from).copied().unwrap_or(0);
        let peer_ahead = number > meta.log_number;
        let peer_needs_current_have =
            have.epoch < meta.epoch && !answers.is_empty() && lacks_changes;
        if peer_ahead || lacks_changes || peer_needs_current_have {
            let mut out: Vec<Outgoing> = answers
                .into_iter()
                .map(|m| self.sign_outgoing(from, m))
                .collect();
            out.push(Outgoing {
                to: from,
                message: self.have(tx)?,
            });
            return Ok(out);
        }
        Ok(answers
            .into_iter()
            .map(|m| self.sign_outgoing(from, m))
            .collect())
    }

    fn on_changes<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        from: DeviceKey,
        changes: &Changes,
    ) -> Result<Vec<Outgoing>> {
        let me = self.member.device;
        if meta.home != me || from == me || self.has_lost_entries(meta) {
            return Ok(vec![]);
        }
        let mut decrypted = Vec::with_capacity(changes.envelopes.len());
        let mut stale_epoch = false;
        for env in &changes.envelopes {
            if env.from != from {
                return Ok(vec![]);
            }
            if env.verify_signature().is_err() {
                return Ok(vec![]);
            }
            if env.epoch < meta.epoch {
                stale_epoch = true;
                break;
            }
            if env.epoch != meta.epoch {
                return Ok(vec![]);
            }
            let Some(epoch_rec) = epochs.get(&env.epoch) else {
                return Ok(vec![]);
            };
            let Ok(raw_items) = env.open(self.member.space, &epoch_rec.key) else {
                return Ok(vec![]);
            };
            let mut payloads = Vec::with_capacity(raw_items.len());
            for bytes in &raw_items {
                let Ok(payload) = LogPayload::decode(self.member.schema, bytes) else {
                    return Ok(vec![]);
                };
                payloads.push(payload);
            }
            decrypted.push((env.clone(), payloads));
        }

        // If the sender encrypted under a revoked older epoch, send it any pending key wraps and
        // our Have so it updates to `meta.epoch` and re-encrypts under the current epoch key.
        if stale_epoch {
            let mut out = Vec::new();
            for epoch in 1..=meta.epoch {
                if let Some(pkg) = self.pending_key_wraps.get(&(epoch, from)) {
                    out.push(self.sign_outgoing(
                        from,
                        Message::KeyWrap(KeyWrap {
                            space_tag: changes.space_tag,
                            packages: vec![pkg.clone()],
                        }),
                    ));
                }
            }
            out.push(Outgoing {
                to: from,
                message: self.have(tx)?,
            });
            return Ok(out);
        }

        let last = changes
            .envelopes
            .last()
            .map(|e| e.number + u64::from(e.count) - 1)
            .unwrap_or(0);
        let mut taken = self
            .member
            .order_envelopes(tx, &self.secret, from, &decrypted)?;
        while let Taken::UpTo(number) = taken
            && number < last
        {
            // Stop looping if a governance entry rotated the epoch (remaining envelopes in this
            // message were encrypted under the previous epoch and must be resent under the new one).
            if self.member.meta(tx)?.epoch != meta.epoch {
                break;
            }
            taken = self
                .member
                .order_envelopes(tx, &self.secret, from, &decrypted)?;
        }
        self.after(tx, meta, from, taken)
    }

    fn on_entries<T: Tx>(
        &mut self,
        tx: &mut T,
        before_meta: &Meta,
        from: DeviceKey,
        verified_batches: &[OrderBatch],
    ) -> Result<Vec<Outgoing>> {
        let mut need_tell_from = false;
        for batch in verified_batches {
            let cur_meta = self.member.meta(tx)?;
            if batch.term != cur_meta.term {
                break;
            }
            let Some(batch_last) = batch.last_number() else {
                break;
            };
            if batch.first_number > cur_meta.log_number + 1 {
                need_tell_from = true;
                break;
            }

            // 2. If completely within our existing log, still verify against HistoriesDiffer.
            if batch_last <= cur_meta.log_number {
                if let Some(our_before) = hash_at(tx, &cur_meta, batch.first_number - 1)?
                    && our_before != batch.before_hash
                {
                    return Err(Error::Stop(Stop::HistoriesDiffer {
                        number: batch.first_number - 1,
                    }));
                }
                if let Some(our_after) = hash_at(tx, &cur_meta, batch_last)?
                    && our_after != batch.after_hash
                {
                    return Err(Error::Stop(Stop::HistoriesDiffer { number: batch_last }));
                }
                continue;
            }

            // 3. Check `before_hash` against our log at `first_number - 1` if we have it.
            if batch.first_number - 1 <= cur_meta.log_number
                && let Some(our_before) = hash_at(tx, &cur_meta, batch.first_number - 1)?
                && our_before != batch.before_hash
            {
                return Err(Error::Stop(Stop::HistoriesDiffer {
                    number: batch.first_number - 1,
                }));
            }

            // 4. Verify every author signature and decrypt every envelope in this batch.
            let epochs = tx.epochs()?;
            let mut decoded: Vec<(u64, Entry)> = Vec::new();
            let mut missing_epoch = false;
            let mut invalid_batch = false;
            for item in &batch.entries {
                if item.envelope.verify_signature().is_err() {
                    invalid_batch = true;
                    break;
                }
                let Some(epoch_rec) = epochs.get(&item.envelope.epoch) else {
                    missing_epoch = true;
                    break;
                };
                let Ok(raw_items) = item.envelope.open(self.member.space, &epoch_rec.key) else {
                    invalid_batch = true;
                    break;
                };
                let start = item.skip as usize;
                let end = start.saturating_add(item.take as usize);
                if end > raw_items.len() {
                    invalid_batch = true;
                    break;
                }
                for (offset, bytes) in raw_items[start..end].iter().enumerate() {
                    let Ok(payload) = LogPayload::decode(self.member.schema, bytes) else {
                        invalid_batch = true;
                        break;
                    };
                    let device_number = item.envelope.number + u64::from(item.skip) + offset as u64;
                    decoded.push((
                        item.envelope.epoch,
                        Entry {
                            device: item.envelope.from,
                            device_number,
                            payload,
                        },
                    ));
                }
                if invalid_batch {
                    break;
                }
            }
            if missing_epoch {
                need_tell_from = true;
                break;
            }
            if invalid_batch {
                break;
            }

            // 5. Recompute the exact `after_entry` chain and verify consistency with our log and
            //    with `batch.after_hash`.
            let mut hash = batch.before_hash;
            let mut log_num = batch.first_number - 1;
            for (entry_epoch, entry) in &decoded {
                log_num += 1;
                hash = after_entry(
                    hash,
                    batch.term,
                    *entry_epoch,
                    entry.device,
                    entry.device_number,
                    &entry.payload.encode(),
                );
                if log_num <= cur_meta.log_number
                    && let Some(our_hash) = hash_at(tx, &cur_meta, log_num)?
                    && our_hash != hash
                {
                    return Err(Error::Stop(Stop::HistoriesDiffer { number: log_num }));
                }
            }
            if hash != batch.after_hash {
                break;
            }

            let plain_entries: Vec<Entry> = decoded.into_iter().map(|(_, e)| e).collect();
            let mut taken = self.member.receive_batch(tx, batch, &plain_entries)?;
            while let Taken::UpTo(number) = taken
                && number < batch_last
            {
                taken = self.member.receive_batch(tx, batch, &plain_entries)?;
            }
            if matches!(taken, Taken::Gap { .. }) {
                need_tell_from = true;
                break;
            }
        }

        let after_meta = self.member.meta(tx)?;
        if after_meta.log_number > before_meta.log_number {
            self.tell_all(tx)
        } else if need_tell_from {
            self.tell(tx, from)
        } else {
            Ok(vec![])
        }
    }

    fn on_key_wrap<T: Tx>(
        &mut self,
        tx: &mut T,
        _meta: &Meta,
        space_members: &SpaceMembers,
        epochs: &BTreeMap<u64, EpochRecord>,
        from: DeviceKey,
        kw: &KeyWrap,
    ) -> Result<Vec<Outgoing>> {
        let mut installed_new = false;
        let mut records = Records::default();
        for pkg in &kw.packages {
            if pkg.space != self.member.space {
                continue;
            }
            // Only an active Owner may sign epoch key wraps.
            let is_owner = space_members.is_owner_person(pkg.owner);
            if !is_owner || pkg.verify_owner_sig().is_err() {
                continue;
            }
            if pkg.device == self.member.device {
                if epochs.contains_key(&pkg.epoch) {
                    continue;
                }
                let Ok(key) = pkg.open(&self.secret) else {
                    continue;
                };
                let tag = space_tag(&key, self.member.space);
                records.epochs.insert(
                    pkg.epoch,
                    EpochRecord {
                        epoch: pkg.epoch,
                        key,
                        space_tag: tag,
                    },
                );
                installed_new = true;
            } else if space_members.is_active_device(pkg.device) {
                self.pending_key_wraps
                    .insert((pkg.epoch, pkg.device), pkg.clone());
            }
        }
        if installed_new {
            tx.write(&[], &records)?;
            // Let the sender know we now have the new epoch key so any waiting entries arrive.
            return self.tell(tx, from);
        }
        Ok(vec![])
    }

    /// What to say after taking something. `meta` is from before.
    fn after<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        from: DeviceKey,
        taken: Taken,
    ) -> Result<Vec<Outgoing>> {
        match taken {
            Taken::Gap { .. } => self.tell(tx, from),
            Taken::UpTo(_) if self.member.meta(tx)?.log_number == meta.log_number => Ok(vec![]),
            Taken::UpTo(_) => self.tell_all(tx),
        }
    }

    fn tell<T: Tx>(&self, tx: &T, to: DeviceKey) -> Result<Vec<Outgoing>> {
        let message = self.have(tx)?;
        Ok(vec![Outgoing { to, message }])
    }

    fn tell_all<T: Tx>(&self, tx: &T) -> Result<Vec<Outgoing>> {
        let message = self.have(tx)?;
        let to = |&to| Outgoing {
            to,
            message: message.clone(),
        };
        Ok(self.partners.iter().map(to).collect())
    }

    fn have<T: Tx>(&self, tx: &T) -> Result<WireMessage> {
        let meta = self.member.meta(tx)?;
        let (have_epoch, tag) = self.best_epoch_tag(tx, meta.epoch)?;
        Ok(self.have_with(&meta, have_epoch, tag, tx.seen()?))
    }

    /// `seen` may be from before the last own change.
    fn have_with(
        &self,
        meta: &Meta,
        have_epoch: u64,
        space_tag: SpaceTag,
        mut seen: BTreeMap<DeviceKey, u64>,
    ) -> WireMessage {
        if meta.next_number > 1 {
            seen.insert(self.member.device, meta.next_number - 1);
        }
        WireMessage::sign(
            &self.secret,
            Message::Have(Have {
                space_tag,
                term: meta.term,
                epoch: have_epoch,
                log_number: meta.log_number,
                log_hash: meta.log_hash,
                row_hash: meta.row_hash(),
                checkpoint: meta.checkpoint,
                seen,
            }),
        )
    }

    /// Collect home-signed [`OrderBatch`]es from `frt_log` following `after_log_number`.
    ///
    /// Tagged with `space_tag` (the recipient's known routing tag from `Have`) and restricted to
    /// batches whose envelopes use epochs `<= max_epoch` so we never flood a peer with entries it
    /// cannot decrypt yet before installing a newer [`KeyWrap`].
    ///
    /// Returns `Ok(None)` if this device joined via snapshot (or trimmed history) after
    /// `after_log_number`, or if the next stored batch requires an epoch newer than `max_epoch`.
    fn entries<T: Tx>(
        &self,
        tx: &T,
        space_tag: SpaceTag,
        after_log_number: u64,
        max_epoch: u64,
    ) -> Result<Option<Message>> {
        let first = after_log_number + 1;
        let stored = tx.log(first, MESSAGE_LIMIT)?;
        if stored.is_empty() || stored[0].number > first {
            return Ok(None);
        }
        let mut batches: Vec<OrderBatch> = Vec::new();
        let mut total_entries = 0usize;
        let mut total_bytes = 0usize;
        let mut next_needed = first;

        for entry in &stored {
            if entry.number < next_needed {
                continue;
            }
            let raw_sig = entry.order_sig.as_deref().ok_or_else(|| {
                Error::Bug(format!(
                    "log entry {} is missing home-signed OrderBatch",
                    entry.number
                ))
            })?;
            let batch = match decode_order_sig(raw_sig)? {
                OrderSigRecord::Batch(b) => *b,
                OrderSigRecord::Ref(head) => {
                    let head_entry = tx
                        .log(head, Limit::count(1))?
                        .into_iter()
                        .next()
                        .ok_or_else(|| {
                            Error::Bug(format!("missing OrderBatch head at log {head}"))
                        })?;
                    let head_sig = head_entry.order_sig.as_deref().ok_or_else(|| {
                        Error::Bug(format!("missing order_sig at batch head {head}"))
                    })?;
                    match decode_order_sig(head_sig)? {
                        OrderSigRecord::Batch(b) => *b,
                        OrderSigRecord::Ref(_) => {
                            return Err(Error::Bug(format!(
                                "batch head {head} points to another Ref"
                            )));
                        }
                    }
                }
            };
            if batch
                .entries
                .iter()
                .any(|item| item.envelope.epoch > max_epoch)
            {
                break;
            }
            let batch_count = batch
                .total_entries()
                .ok_or_else(|| Error::Bug("invalid stored OrderBatch".into()))?
                as usize;
            let batch_bytes = batch.encoded_len();
            if let Some(prev) = batches.last() {
                if batch.term != prev.term
                    || batch.first_number != next_needed
                    || batch.before_hash != prev.after_hash
                {
                    // An overlapping or non-contiguous stored batch (e.g. after the home returned
                    // to an old copy and re-batched a prefix together with new entries) must go
                    // in a separate `Entries` message so every message stays strictly contiguous.
                    break;
                }
                if total_entries + batch_count > MESSAGE_LIMIT.count
                    || total_bytes + batch_bytes > MESSAGE_LIMIT.bytes
                {
                    break;
                }
            }
            let batch_last = batch
                .last_number()
                .ok_or_else(|| Error::Bug("empty stored OrderBatch".into()))?;
            total_entries += batch_count;
            total_bytes += batch_bytes;
            next_needed = batch_last + 1;
            batches.push(batch);
        }

        if batches.is_empty() {
            return Ok(None);
        }
        Ok(Some(Message::Entries(Entries { space_tag, batches })))
    }

    /// Pack our own unconfirmed payloads after `last` into one signed, encrypted [`Envelope`].
    fn changes<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        last: u64,
    ) -> Result<Option<Message>> {
        let Some(epoch_rec) = epochs.get(&meta.epoch) else {
            // Waiting for the rotated epoch's KeyWrap before encrypting new changes.
            return Ok(None);
        };
        let device = self.member.device;
        let first = last + 1;
        if first == meta.next_number {
            return Ok(None);
        }
        let mut items = Vec::new();
        let mut bytes = 0;
        for own in tx.outbox()? {
            if own.number < first {
                continue;
            }
            if own.number != first + items.len() as u64 {
                // Our log has the change, but the home has never seen it.
                return Err(Error::Stop(Stop::NumberMissing {
                    device,
                    number: first,
                }));
            }
            let encoded = own.payload.encode();
            if !MESSAGE_LIMIT.fits(items.len(), bytes, encoded.len()) {
                break;
            }
            bytes += encoded.len();
            items.push(encoded);
        }
        if items.is_empty() {
            return Err(Error::Stop(Stop::NumberMissing {
                device,
                number: first,
            }));
        }
        let env = Envelope::seal(
            self.member.space,
            meta.epoch,
            &epoch_rec.key,
            &self.secret,
            first,
            &items,
        )
        .map_err(|err| Error::Device(format!("failed to seal changes envelope: {err}")))?;
        Ok(Some(Message::Changes(Changes {
            space_tag: epoch_rec.space_tag,
            envelopes: vec![env],
        })))
    }
}

fn best_epoch_in_map(
    epochs: &BTreeMap<u64, EpochRecord>,
    target_epoch: u64,
) -> Result<(u64, SpaceTag)> {
    if let Some(rec) = epochs.get(&target_epoch) {
        return Ok((target_epoch, rec.space_tag));
    }
    // Never advertise an epoch newer than `target_epoch` (e.g. if a newer KeyWrap arrived out of
    // order before an intermediate epoch's KeyWrap): advertising the newer epoch would stop peers
    // from sending the missing intermediate epoch key.
    epochs
        .range(..=target_epoch)
        .next_back()
        .or_else(|| epochs.iter().next())
        .map(|(&e, rec)| (e, rec.space_tag))
        .ok_or_else(|| Error::Bug(format!("missing epoch {target_epoch} key")))
}

/// The hash of our log up to an entry. `None` if the entry does not exist.
fn hash_at<T: Tx>(tx: &T, meta: &Meta, number: u64) -> Result<Option<Hash>> {
    if number == 0 {
        return Ok(Some(Hash::default()));
    }
    if number == meta.log_number {
        return Ok(Some(meta.log_hash));
    }
    let entries = tx.log(number, Limit::count(1))?.into_iter();
    Ok(entries
        .filter(|entry| entry.number == number)
        .map(|entry| entry.hash)
        .next())
}
