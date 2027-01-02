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
//!
//! **Survives a restart:** a [`Session`] holds only who is connected, what limits them and what they
//! have said last. The own epoch keys, notices for removed devices, contacts, and which entries a home
//! has lost are in the database.
//!
//! **Epoch keys:** a removal in the log names the tag of its key, so a key needs no signature. The
//! device that decides gives it to the home together with the removal. From then on, whoever has it
//! gives it to those who lack it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::apply::Outcome;
use crate::carry::{AllCarried, Room, lacking, last_numbers};
use crate::change::Change;
use crate::contact::Contact;
use crate::crypto::{DeviceKey, DeviceSecret, EpochKey, PersonKey, SpaceTag};
use crate::envelope::{Envelope, OrderBatch, WrappedKey};
use crate::errors::{Error, Result, Stop};
use crate::governance::{LogPayload, SignedGovOp, SpaceMembers};
use crate::hash::after_entry;
use crate::limits::{FloodConfig, FloodDecision, FloodGuard};
use crate::message::{
    Cards, Changes, Contacts, Entries, Have, KeyWrap, MAX_CARDS, MAX_CONTACTS, MAX_NOTICES,
    MESSAGE_LIMIT, Message, RemovedNotice, WireMessage,
};
use crate::names::PersonCard;
use crate::ordered::{
    Entry, MIN_PORTION, Member, OrderSigRecord, Rotation, Taken, decode_order_sig,
};
use crate::schema::Schema;
use crate::tx::{Claim, EpochRecord, Hash, Limit, Meta, Records, Tx};

/// So long, a partner is not asked for the same changes, contacts or names again.
const ASK_AGAIN_MS: u64 = 1_000;

/// So long, the home waits for entries that it has lost. If whoever has them has not brought them by
/// then, it goes on without them, and a device that comes with them later stops.
pub const MAX_WAIT_FOR_LOST_MS: u64 = 7 * 24 * 3_600 * 1_000;

/// The most keys from a mailbox that wait for their removal.
const MAX_WAITING_KEYS: usize = 32;

/// The numbers of the contacts and names that a device has.
type News = (BTreeMap<DeviceKey, u64>, BTreeMap<PersonKey, u64>);

/// What a device says about all others in a [`Have`].
#[derive(Debug, Clone)]
struct Known {
    /// In the log or carried.
    seen: BTreeMap<DeviceKey, u64>,
    /// The last own change that others can carry, if not all of them.
    own_end: Option<u64>,
    contacts: BTreeMap<DeviceKey, u64>,
    cards: BTreeMap<PersonKey, u64>,
}

/// A signed wire message and the device that it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub to: DeviceKey,
    pub message: WireMessage,
}

/// What has become of a message.
#[derive(Debug)]
pub enum Handled {
    /// It is finished, and this is what to send now.
    Done(Vec<Outgoing>),
    /// It needs more transactions than one, see [`Session::go_on`].
    More(Box<Work>),
}

/// The part of a message that is not saved yet. Everything in it that needs no database is checked.
///
/// If it is dropped, nothing is wrong. The sender offers the rest again.
#[derive(Debug)]
pub struct Work {
    /// `None` if it comes from a mailbox. Then there is nobody to answer.
    from: Option<DeviceKey>,
    /// The state of the space when the message came.
    before: Meta,
    rest: Rest,
}

impl Work {
    pub(crate) fn of(from: Option<DeviceKey>, before: Meta, entries: Entries) -> Self {
        let rest = Rest::Entries {
            batches: entries.batches.into(),
            ready: VecDeque::new(),
        };
        Self { from, before, rest }
    }
}

#[derive(Debug)]
enum Rest {
    /// Signed by the home.
    Entries {
        batches: VecDeque<OrderBatch>,
        /// Those that come first, decrypted. They continue the log and each other.
        ready: VecDeque<(OrderBatch, Vec<Entry>)>,
    },
    /// Only on the home.
    Changes {
        authors: VecDeque<Checked>,
        /// Something before them is missing.
        has_gap: bool,
    },
}

/// Changes of one author that follow each other, decrypted.
type Checked = Vec<(Envelope, Vec<LogPayload>)>;

/// What [`Session`] makes of the next batch of a message.
enum Look {
    /// All of its entries are in the log already.
    Known,
    Next(Vec<Entry>),
    /// Something has to come before it: other entries, or the key of its epoch.
    TooEarly,
    /// The home has signed something useless.
    Invalid,
}

/// One device while it is in contact with others. After a restart, it begins anew.
///
/// Messages are returned only after everything in them was saved. After an [`Error::Device`], some
/// of them may be missing. Then connect to the partners again.
///
/// An [`Error::Stop`] is saved. From then on, every call returns it, until the space is repaired.
#[derive(Debug, Clone)]
pub struct Session {
    schema: Arc<Schema>,
    space: u64,
    device: DeviceKey,
    secret: DeviceSecret,
    partners: BTreeSet<DeviceKey>,
    /// Only on the home: when each partner has made the newest `Have` that arrived here. An older
    /// one says nothing about what the partner has now. Under its own key is what a mailbox has shown.
    said: BTreeMap<DeviceKey, u64>,
    /// Whether the home has got the [proof](Session::proof) since the last connection.
    told_home: bool,
    /// The epoch of each partner, as it has said last. It cannot recognize the tag of a later one.
    epochs: BTreeMap<DeviceKey, u64>,
    /// Only on the home: the last key that each device has sent for a removal of its own. Whether
    /// it is the right one shows when the removal is ordered.
    offered: BTreeMap<DeviceKey, BTreeMap<SpaceTag, EpochKey>>,
    /// Only on the home: whose removal has come without its key.
    without_key: BTreeSet<DeviceKey>,
    /// Which changes a partner was asked for, and when: the last numbers that this device had.
    asked: BTreeMap<DeviceKey, (u64, BTreeMap<DeviceKey, u64>)>,
    /// The same for contacts and names, and which of them this device had.
    asked_news: BTreeMap<DeviceKey, (u64, News)>,
    /// With whose changes the next message to a partner begins, if not all fit into the last one.
    turns: BTreeMap<DeviceKey, DeviceKey>,
    flood: FloodGuard,
    /// Whose messages were ignored because there were too many.
    ignored: BTreeSet<DeviceKey>,
    /// The authenticated notice that this device was removed, if any.
    received_removal: Option<RemovedNotice>,
    /// See [`Session::epoch_start`]. These never change.
    pub(crate) epoch_starts: BTreeMap<u64, u64>,
    /// Something from the mailbox has to come again later.
    throttled: bool,
}

impl Session {
    pub fn new(schema: Arc<Schema>, space: u64, secret: DeviceSecret) -> Self {
        Self::with_flood_config(schema, space, secret, FloodConfig::default())
    }

    pub fn with_flood_config(
        schema: Arc<Schema>,
        space: u64,
        secret: DeviceSecret,
        flood_config: FloodConfig,
    ) -> Self {
        Self {
            schema,
            space,
            device: secret.public(),
            secret,
            partners: BTreeSet::new(),
            said: BTreeMap::new(),
            told_home: false,
            epochs: BTreeMap::new(),
            offered: BTreeMap::new(),
            without_key: BTreeSet::new(),
            asked: BTreeMap::new(),
            asked_news: BTreeMap::new(),
            turns: BTreeMap::new(),
            flood: FloodGuard::new(flood_config),
            ignored: BTreeSet::new(),
            received_removal: None,
            epoch_starts: BTreeMap::new(),
            throttled: false,
        }
    }

    pub fn member(&self) -> Member<'_> {
        Member {
            schema: &self.schema,
            space: self.space,
            device: self.device,
        }
    }

    /// The devices that this one tells what it has.
    /// The members once all own decisions count.
    pub fn expected_members<T: Tx>(&self, tx: &T) -> Result<SpaceMembers> {
        let meta = (tx.meta()?).ok_or_else(|| Error::Device("no such space".into()))?;
        self.member().expected_members(tx, &meta)
    }

    pub fn partners(&self) -> &BTreeSet<DeviceKey> {
        &self.partners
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

    /// Whose messages were ignored since the last call because there were too many. An honest
    /// partner does not repeat them, so [connect](Session::connect) again a little later. Otherwise
    /// both sides stay different if nobody has anything else to say.
    pub fn take_ignored(&mut self) -> BTreeSet<DeviceKey> {
        std::mem::take(&mut self.ignored)
    }

    /// The authenticated notice that this device was removed, if it has received one.
    pub fn received_removal(&self) -> Option<&RemovedNotice> {
        self.received_removal.as_ref()
    }

    /// A device can be reached now. Also after the connection was interrupted for a moment, since
    /// messages may be lost.
    pub fn connect<T: Tx>(&mut self, tx: &T, partner: DeviceKey) -> Result<Vec<Outgoing>> {
        self.told_home = false;
        let meta = self.member().meta(tx)?;
        if self.removed(tx, &meta)?.contains(&partner) {
            return self.notice(tx, partner);
        }
        self.partners.insert(partner);
        self.asked.remove(&partner);
        self.asked_news.remove(&partner);
        self.tell(tx, partner)
    }

    pub fn disconnect(&mut self, partner: DeviceKey) {
        self.partners.remove(&partner);
        self.asked.remove(&partner);
        self.asked_news.remove(&partner);
    }

    /// What a space that has stopped because of [`Stop::HistoriesDiffer`] still says, and only to its
    /// home: what the home itself has signed there. The home then stops too. Otherwise a home with the
    /// shorter log would only see that others have more than it, and wait for entries that do not fit.
    ///
    /// Once after each [`Session::connect`]. Call it after every [`Error::Stop`], if the home is
    /// connected.
    pub fn proof<T: Tx>(&mut self, tx: &T) -> Result<Vec<Outgoing>> {
        let Some(meta) = tx.meta()? else {
            return Ok(vec![]);
        };
        let Some(Stop::HistoriesDiffer { number }) = meta.stopped else {
            return Ok(vec![]);
        };
        if self.told_home || meta.home == self.device || number == 0 {
            return Ok(vec![]);
        }
        self.told_home = true;
        let epochs = tx.epochs()?;
        let theirs = self.epochs.get(&meta.home).copied().unwrap_or(meta.epoch);
        let (epoch, tag) = best_epoch_in_map(&epochs, theirs.min(meta.epoch))?;
        let proof = self.entries(tx, tag, number - 1, epoch)?;
        Ok((proof.into_iter())
            .map(|proof| self.sign_outgoing(meta.home, proof))
            .collect())
    }

    /// The same as [`Session::disconnect`], and say who else can help now. Without the home, others can
    /// carry the changes that it does not have yet.
    pub fn lost<T: Tx>(&mut self, tx: &T, partner: DeviceKey) -> Result<Vec<Outgoing>> {
        self.disconnect(partner);
        let meta = match tx.meta()? {
            Some(meta) if meta.stopped.is_none() && meta.home == partner => meta,
            _ => return Ok(vec![]),
        };
        let confirmed = tx.seen()?.get(&self.device).copied().unwrap_or(0);
        if self.partners.is_empty() || meta.next_number <= confirmed + 1 && tx.carried()?.is_empty()
        {
            return Ok(vec![]);
        }
        self.tell_who_cares(&meta, &tx.epochs()?, &self.known(tx, &meta)?)
    }

    /// Say where this device can be reached from now on. `contact` is signed by it, with a higher
    /// number than before, see [`Session::next_contact_number`].
    pub fn set_contact<T: Tx>(&mut self, tx: &mut T, contact: Contact) -> Result<Vec<Outgoing>> {
        self.member().meta(tx)?;
        let known = tx.contacts()?;
        if contact.device() != self.device || contact.verify().is_err() {
            return Err(Error::Bug("this is not a contact of this device".into()));
        }
        if !contact.replaces(known.get(&self.device)) {
            return Ok(vec![]);
        }
        let records = Records {
            contacts: BTreeMap::from([(self.device, Some(contact))]),
            ..Records::default()
        };
        tx.write(&[], &records)?;
        self.tell_all(tx)
    }

    /// Say what the person of this device wants to be called, as they have signed it.
    pub fn set_card<T: Tx>(&mut self, tx: &mut T, card: &PersonCard) -> Result<Vec<Outgoing>> {
        self.member().meta(tx)?;
        let me = tx.devices()?.remove(&self.device);
        if me.is_none_or(|me| me.person != card.person) || card.verify().is_err() {
            return Err(Error::Device("this is not the name of this person".into()));
        }
        self.take_cards(tx, std::slice::from_ref(card))
    }

    /// The number for the next contact of this device. `now_secs` is the Unix time.
    ///
    /// The time is in it because the device can have returned to an older copy of its files. It
    /// must not use a number twice, or some would keep the one contact and some the other.
    pub fn next_contact_number<T: Tx>(&self, tx: &T, now_secs: u64) -> Result<u64> {
        let known = tx.contacts()?;
        let last = known.get(&self.device).map_or(0, |known| known.number);
        Ok(now_secs.max(last + 1))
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
        let meta = self.can_change(tx)?;
        // Read before saving so nothing fails after commit.
        let known = self.known(tx, &meta)?;
        let epochs = tx.epochs()?;
        let (outcome, meta) = self.member().local_signed(tx, &self.secret, change)?;
        let messages = match outcome {
            Outcome::DoesNotApply(_) => vec![],
            Outcome::Applied(_) => self.tell_who_cares(&meta, &epochs, &known)?,
        };
        Ok((outcome, messages))
    }

    /// The state of the space, if this device can give a number to a change of its own now.
    ///
    /// The home cannot while it fetches entries that it has lost. Whoever saves changes without
    /// [`Session::local`] has to ask this first.
    pub fn can_change<T: Tx>(&self, tx: &T) -> Result<Meta> {
        let meta = self.member().meta(tx)?;
        if self.has_lost_entries(&meta) {
            return Err(Error::Device(format!(
                "the home first fetches the entries up to {}, which it has lost",
                lost_end(&meta)
            )));
        }
        Ok(meta)
    }

    /// What to send after own changes were saved without [`Session::local`]. One message for each
    /// partner is enough for many changes.
    pub fn announce<T: Tx>(&self, tx: &T) -> Result<Vec<Outgoing>> {
        if self.partners.is_empty() {
            return Ok(vec![]);
        }
        let meta = self.member().meta(tx)?;
        self.tell_who_cares(&meta, &tx.epochs()?, &self.known(tx, &meta)?)
    }

    /// What this device has, for whoever asks while its store does not run. Everybody who knows the
    /// current epoch can read it.
    pub fn last_have<T: Tx>(&self, tx: &T) -> Result<WireMessage> {
        Ok(self.have(tx, self.device)?.message)
    }

    /// Only the home can do anything with a change that is not in the log. If it is not connected,
    /// everybody else can carry it.
    fn tell_who_cares(
        &self,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        known: &Known,
    ) -> Result<Vec<Outgoing>> {
        (self.partners.iter())
            .filter(|&&partner| {
                meta.home == self.device
                    || partner == meta.home
                    || !self.partners.contains(&meta.home)
            })
            .map(|&to| self.have_with(meta, epochs, to, known.clone()))
            .collect()
    }

    /// Submit a signed governance operation on this device.
    pub fn local_gov<T: Tx>(
        &mut self,
        tx: &mut T,
        op: &SignedGovOp,
    ) -> Result<(bool, Vec<Outgoing>)> {
        self.local_gov_with_rotation(tx, op, None)
    }

    /// The same, with everything that belongs to the new epoch if `op` begins one (`RemoveMember` /
    /// `RemoveDevice`).
    pub fn local_gov_with_rotation<T: Tx>(
        &mut self,
        tx: &mut T,
        op: &SignedGovOp,
        rotation: Option<Rotation>,
    ) -> Result<(bool, Vec<Outgoing>)> {
        let meta = self.can_change(tx)?;
        // Read before saving so nothing fails after commit.
        let known = self.known(tx, &meta)?;
        let mut epochs = tx.epochs()?;
        let (new_key, notices) = match rotation.clone() {
            Some(rotation) => (Some(rotation.key), rotation.notices),
            None => (None, BTreeMap::new()),
        };
        let before = meta.epoch;
        let (applied, meta) =
            (self.member()).local_gov_signed(tx, Some(&self.secret), op, rotation)?;
        if !applied {
            return Ok((false, vec![]));
        }
        let is_home = meta.home == self.device;
        // On the home, the removal counts at once. Everybody else fetches it with the key.
        let removed = if is_home && meta.epoch > before {
            if let Some(key) = new_key {
                let (epoch, space_tag) = (meta.epoch, meta.epoch_tag);
                let record = EpochRecord {
                    epoch,
                    key,
                    space_tag,
                };
                epochs.insert(epoch, record);
            }
            notices
        } else {
            BTreeMap::new()
        };
        let mut messages = Vec::new();
        for &partner in &self.partners {
            if let Some(notice) = removed.get(&partner) {
                messages.push(self.sign_outgoing(partner, Message::RemovedNotice(notice.clone())));
            } else if is_home || partner == meta.home {
                messages.push(self.have_with(&meta, &epochs, partner, known.clone())?);
            }
        }
        (self.partners).retain(|partner| !removed.contains_key(partner));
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
        let meta = self.can_change(tx)?;
        let known = self.known(tx, &meta)?;
        let epochs = tx.epochs()?;
        let (applied, after_meta) =
            self.member()
                .local_gov_batch_signed(tx, Some(&self.secret), ops, invites)?;
        if !applied {
            return Ok((false, after_meta, vec![]));
        }
        let messages = self.tell_who_cares(&after_meta, &epochs, &known)?;
        Ok((true, after_meta, messages))
    }

    /// Take an authenticated wire message from another device.
    ///
    /// Unauthenticated, forged, unknown-space, revoked-sender, or flood-exceeding messages are
    /// dropped cleanly without mutating state or stopping the space.
    pub fn handle<T: Tx>(&mut self, tx: &mut T, wire: &WireMessage) -> Result<Vec<Outgoing>> {
        match self.begin(tx, wire)? {
            Handled::Done(messages) => Ok(messages),
            Handled::More(mut work) => loop {
                if let Some(messages) = self.go_on(tx, &mut work)? {
                    return Ok(messages);
                }
            },
        }
    }

    /// The first part of [`Session::handle`], for callers that do something else in between. It
    /// saves only short things.
    pub fn begin<T: Tx>(&mut self, tx: &mut T, wire: &WireMessage) -> Result<Handled> {
        let result = self.examine(tx, wire);
        self.stop_after(tx, result)
    }

    /// The next part: one transaction with some entries of a message, or the signatures for it. `None`
    /// if there are more.
    ///
    /// After an error, `work` is as before, so the same can be tried again.
    pub fn go_on<T: Tx>(&mut self, tx: &mut T, work: &mut Work) -> Result<Option<Vec<Outgoing>>> {
        let result = match &mut work.rest {
            Rest::Entries { batches, ready } => {
                self.take_entries(tx, &work.before, work.from, batches, ready)
            }
            Rest::Changes { authors, has_gap } => {
                self.take_changes(tx, &work.before, work.from, authors, has_gap)
            }
        };
        self.stop_after(tx, result)
    }

    /// If the histories differ, save that.
    pub(crate) fn stop_after<T: Tx, R>(&self, tx: &mut T, result: Result<R>) -> Result<R> {
        if let Err(Error::Stop(stop)) = result
            && self.member().meta(tx).is_ok()
        {
            self.member().stop(tx, stop)?;
        }
        result
    }

    fn examine<T: Tx>(&mut self, tx: &mut T, wire: &WireMessage) -> Result<Handled> {
        let nothing = || Ok(Handled::Done(vec![]));
        let meta = self.member().meta(tx)?;

        // 1. Strictly verify wire signature BEFORE checking membership or debiting flood quotas.
        if wire.verify().is_err() {
            return nothing();
        }
        let from = wire.from;
        if from == self.device {
            return nothing();
        }

        // 2. RemovedNotice is authenticated by the PersonKey of whoever has decided it.
        if let Message::RemovedNotice(notice) = &wire.message {
            return self.on_removed_notice(tx, notice).map(Handled::Done);
        }

        // Whoever joins has no session yet, and whoever leaves has none anymore. So these are handled
        // elsewhere, see `crate::outside`.
        if matches!(
            wire.message,
            Message::JoinRequest(_)
                | Message::JoinResponse(_)
                | Message::Preview(_)
                | Message::LeaveRequest(_)
        ) {
            return nothing();
        }

        // 3. Verify sender is an active certified device of an active member.
        let space_members = self.member().load_members(tx, &meta)?;
        if !space_members.is_active_device(from) {
            // Others may still be waiting for the entry that adds it, so only a device that is
            // known to be removed is told so.
            if space_members.devices.contains_key(&from) {
                return self.notice(tx, from).map(Handled::Done);
            }
            return nothing();
        }

        // The donor works on the whole database and not on one space, see `crate::snapshot`.
        if matches!(
            wire.message,
            Message::SnapshotRequest(_) | Message::SnapshotPart(_)
        ) {
            return nothing();
        }

        // 4. Verify message space_tag matches one of our retained epochs for this space.
        let epochs = tx.epochs()?;
        let Some(tag) = wire.message.space_tag() else {
            return nothing();
        };
        let Some(tagged) = epochs.values().rev().find(|rec| rec.space_tag == tag) else {
            return nothing();
        };
        let tagged = tagged.epoch;

        // 5. Enforce per-device flood limits (after signature & membership checks).
        // Entries that the home has signed and that are new here cost nothing, or catching up would be
        // throttled. Everything else is charged against the byte bucket.
        let wire_bytes = wire.encode().len();
        let (envelopes, changes) = match &wire.message {
            Message::Changes(c) => (c.envelopes.len(), c.total_items()),
            _ => (0, 0),
        };
        let brings_more = match &wire.message {
            Message::Entries(entries) => self.brings_more(tx, &meta, entries)?,
            _ => false,
        };
        let charge_bytes = if brings_more { 0 } else { wire_bytes };
        if let FloodDecision::Drop(_) =
            self.flood
                .check_message(from, charge_bytes, envelopes, changes)
        {
            self.ignored.insert(from);
            return nothing();
        }
        // Its first `Have` may have had the tag of a later epoch, which said nothing then. But it
        // knows this one, and would not recognize the tag of an epoch that it does not have yet.
        self.epochs.entry(from).or_insert(tagged);

        let result = match &wire.message {
            Message::Have(have) => self.on_have(tx, &meta, &space_members, &epochs, from, have),
            Message::Changes(changes) => {
                return self.on_changes(tx, meta, &space_members, &epochs, Some(from), changes);
            }
            Message::Entries(entries) => {
                let work = Work::of(Some(from), meta, entries.clone());
                return Ok(Handled::More(Box::new(work)));
            }
            Message::KeyWrap(kw) => self.on_key_wrap(tx, &meta, &space_members, &epochs, from, kw),
            Message::Contacts(contacts) => self.on_contacts(tx, &space_members, &contacts.contacts),
            Message::Cards(cards) => self.take_cards(tx, &cards.cards),
            Message::JoinRequest(_)
            | Message::JoinResponse(_)
            | Message::Preview(_)
            | Message::LeaveRequest(_)
            | Message::RemovedNotice(_)
            | Message::SnapshotRequest(_)
            | Message::SnapshotPart(_) => {
                unreachable!("handled above")
            }
        };
        result.map(Handled::Done)
    }

    /// Whether somebody has shown that the log was longer before. `meta` is the state now. The home
    /// gives no numbers until it has these entries again, see [`Session::can_change`], or until it has
    /// waited for [`MAX_WAIT_FOR_LOST_MS`].
    pub fn has_lost_entries(&self, meta: &Meta) -> bool {
        let waits = meta.lost.as_ref().is_some_and(|lost| {
            self.flood.now_ms() < lost.since_ms.saturating_add(MAX_WAIT_FOR_LOST_MS)
        });
        waits && meta.log_number < lost_end(meta)
    }

    /// Remember on the home how far the log went, as `from` shows with a checkpoint that the home has
    /// signed. Nothing else counts, or a hostile partner could stop the home with any number.
    fn claim<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        from: DeviceKey,
        claim: Claim,
    ) -> Result<Meta> {
        let mut lost = meta.lost.clone().unwrap_or_default();
        let before = (lost.claims.get(&from)).map(|before| before.said_ms);
        let newest = self.said.get(&from).copied().max(before);
        // What the home has again by now says nothing about how long it waits for the rest.
        lost.claims.retain(|_, claim| claim.end > meta.log_number);
        if lost.claims.is_empty() {
            lost.since_ms = self.flood.now_ms();
        }
        if newest <= Some(claim.said_ms) {
            self.said.insert(from, claim.said_ms);
            // Both can be from the same millisecond.
            let same = lost
                .claims
                .get(&from)
                .filter(|_| newest == Some(claim.said_ms));
            let end = claim.end.max(same.map_or(0, |same| same.end));
            lost.claims.insert(from, Claim { end, ..claim });
        }
        lost.claims.retain(|_, claim| claim.end > meta.log_number);
        let lost = Some(lost).filter(|lost| !lost.claims.is_empty());
        if lost == meta.lost {
            return Ok(meta.clone());
        }
        let meta = Meta {
            lost,
            ..meta.clone()
        };
        let records = Records {
            meta: Some(meta.clone()),
            ..Records::default()
        };
        tx.write(&[], &records)?;
        Ok(meta)
    }

    /// Remember on the home which of its own changes somebody else has too. This is stored, because
    /// nobody may be there to say it again after the next start.
    fn arrived<T: Tx>(&self, tx: &mut T, meta: Meta, have: &Have) -> Result<Meta> {
        let theirs = have.seen.get(&self.device).copied().unwrap_or(0);
        let arrived = theirs.min(meta.next_number - 1);
        if arrived <= meta.arrived {
            return Ok(meta);
        }
        let meta = Meta { arrived, ..meta };
        let records = Records {
            meta: Some(meta.clone()),
            ..Records::default()
        };
        tx.write(&[], &records)?;
        Ok(meta)
    }

    fn sign_outgoing(&self, to: DeviceKey, message: Message) -> Outgoing {
        Outgoing {
            to,
            message: WireMessage::sign(&self.secret, message),
        }
    }

    /// The devices that were members once and are not anymore.
    fn removed<T: Tx>(&self, tx: &T, meta: &Meta) -> Result<BTreeSet<DeviceKey>> {
        let members = self.member().load_members(tx, meta)?;
        let removed = members.devices.keys().copied();
        Ok(removed.filter(|&d| !members.is_active_device(d)).collect())
    }

    /// The key of the next epoch for a partner that has the one of `epoch`, if this device has it.
    ///
    /// The partner takes it only after the removal that begins the epoch, so that comes first.
    fn next_key(
        &self,
        meta: &Meta,
        space_members: &SpaceMembers,
        epochs: &BTreeMap<u64, EpochRecord>,
        to: DeviceKey,
        epoch: u64,
        space_tag: SpaceTag,
    ) -> Result<Option<Message>> {
        let next = epochs.get(&epoch.saturating_add(1));
        match next.filter(|next| next.epoch <= meta.epoch) {
            Some(next) => self.wrap(space_members, &next.key, to, space_tag, vec![]),
            None => Ok(None),
        }
    }

    pub(crate) fn wrap(
        &self,
        space_members: &SpaceMembers,
        key: &EpochKey,
        to: DeviceKey,
        space_tag: SpaceTag,
        notices: Vec<RemovedNotice>,
    ) -> Result<Option<Message>> {
        let Some(device) = space_members.devices.get(&to).filter(|d| d.active) else {
            return Ok(None);
        };
        let key = WrappedKey::seal(self.space, key, to, device.x25519)
            .map_err(|err| Error::Device(format!("failed to wrap an epoch key: {err}")))?;
        Ok(Some(Message::KeyWrap(KeyWrap {
            space_tag,
            key,
            notices,
        })))
    }

    /// The key for the first own removal after the change `last`, for the home. The removal goes
    /// with the changes.
    pub(crate) fn offer<T: Tx>(
        &self,
        tx: &T,
        space_members: &SpaceMembers,
        home: DeviceKey,
        last: u64,
        space_tag: SpaceTag,
    ) -> Result<Option<Message>> {
        let keys = tx.new_keys()?;
        if keys.is_empty() {
            return Ok(None);
        }
        let first = (tx.outbox()?.into_iter()).find_map(|own| match own.payload {
            LogPayload::Governance(op) if own.number > last => op.op.new_tag(),
            _ => None,
        });
        let Some(key) = first.and_then(|tag| keys.get(&tag)) else {
            return Ok(None);
        };
        // Also those of later removals. They count only once the devices are removed.
        let notices = (tx.removals()?.into_values())
            .filter(|notice| space_members.is_active_device(notice.device))
            .take(MAX_NOTICES)
            .collect();
        self.wrap(space_members, key, home, space_tag, notices)
    }

    /// What a removed device is told, if this device knows it.
    fn notice<T: Tx>(&self, tx: &T, to: DeviceKey) -> Result<Vec<Outgoing>> {
        let notice = tx.removals()?.remove(&to);
        let message = |notice| self.sign_outgoing(to, Message::RemovedNotice(notice));
        Ok(notice.map(message).into_iter().collect())
    }

    fn on_removed_notice<T: Tx>(
        &mut self,
        tx: &T,
        notice: &RemovedNotice,
    ) -> Result<Vec<Outgoing>> {
        if notice.space != self.space || notice.device != self.device {
            return Ok(vec![]);
        }
        let me = tx.devices()?.remove(&self.device);
        if let Some(me) = me
            && notice.is_valid(me.person, &tx.members()?)
        {
            self.received_removal = Some(notice.clone());
        }
        Ok(vec![])
    }

    fn on_have<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        space_members: &SpaceMembers,
        epochs: &BTreeMap<u64, EpochRecord>,
        from: DeviceKey,
        have: &Have,
    ) -> Result<Vec<Outgoing>> {
        let me = self.device;
        if have.term != meta.term {
            return Ok(vec![]);
        }
        // The tag can be of an earlier epoch, because the partner did not know what we have.
        if !(epochs.range(..=have.epoch)).any(|(_, rec)| rec.space_tag == have.space_tag) {
            return Ok(vec![]);
        }
        self.epochs.insert(from, have.epoch);

        // Validate HomeCheckpoint strictly before using it for HistoriesDiffer, RowsDiffer, or ends.
        let verified_cp = if let Some(cp) = &have.checkpoint {
            if cp.verify(meta.home, self.space).is_err()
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
        let claimed;
        let meta = if meta.home == me {
            let claim = Claim {
                said_ms: have.said_ms,
                end: verified_cp.map_or(0, |cp| cp.log_number),
            };
            let meta = self.claim(tx, meta, from, claim)?;
            claimed = self.arrived(tx, meta, have)?;
            &claimed
        } else {
            meta
        };

        let tx = &*tx;
        let mut answers = Vec::new();

        // Contacts do not depend on the log.
        let contacts = self.contacts(tx, space_members)?;
        let news = |contact: &&Contact| {
            let theirs = have.contacts.get(&contact.device()).copied();
            theirs.unwrap_or(0) < contact.number
        };
        let news: Vec<_> = (contacts.values().filter(news))
            .take(MAX_CONTACTS)
            .cloned()
            .collect();
        if !news.is_empty() {
            answers.push(Message::Contacts(Contacts {
                space_tag: have.space_tag,
                contacts: news,
            }));
        }
        let lacks_contacts = have.contacts.iter().any(|(&device, &number)| {
            let ours = contacts.get(&device).map_or(0, |contact| contact.number);
            ours < number && space_members.is_active_device(device)
        });

        // Neither do names.
        let cards = self.cards(tx)?;
        let news = |card: &&PersonCard| {
            let theirs = have.cards.get(&card.person).copied();
            theirs.unwrap_or(0) < card.number
        };
        let news: Vec<_> = (cards.values().filter(news))
            .take(MAX_CARDS)
            .cloned()
            .collect();
        if !news.is_empty() {
            answers.push(Message::Cards(Cards {
                space_tag: have.space_tag,
                cards: news,
            }));
        }
        let lacks_cards = have.cards.iter().any(|(person, &number)| {
            let ours = cards.get(person).map_or(0, |card| card.number);
            ours < number && space_members.members.contains_key(person)
        });
        let lacks_news = lacks_contacts || lacks_cards;

        let number = have.log_number;
        // A short question can have a very long answer.
        if number < meta.log_number && !self.flood.can_answer(from) {
            self.ignored.insert(from);
            return Ok(vec![]);
        }
        let next_key = || {
            self.next_key(
                meta,
                space_members,
                epochs,
                from,
                have.epoch,
                have.space_tag,
            )
        };
        if number < meta.log_number {
            if let Some(entries_msg) =
                self.entries(tx, have.space_tag, have.log_number, have.epoch)?
            {
                self.flood.answered(from, entries_msg.encode().len());
                answers.push(entries_msg);
            } else {
                answers.extend(next_key()?);
            }
            if answers.is_empty() && lacks_news {
                // The partner lacks entries that this device does not have either, so it answers with
                // a question of its own. If that overtakes the news, or if they are not taken, the
                // two would ask each other forever.
                let now = self.flood.now_ms();
                let ours = (
                    contacts.iter().map(|(&key, c)| (key, c.number)).collect(),
                    cards.iter().map(|(&key, c)| (key, c.number)).collect(),
                );
                let asked = self.asked_news.get(&from);
                if asked.is_some_and(|(at, before)| now < at + ASK_AGAIN_MS && *before == ours) {
                    return Ok(vec![]);
                }
                self.asked_news.insert(from, (now, ours));
                return self.tell(tx, from);
            }
            return Ok(answers
                .into_iter()
                .map(|m| self.sign_outgoing(from, m))
                .collect());
        }

        // A device without the key cannot send its changes. It speaks when it has it, so asking now
        // would only start a second conversation.
        let key = next_key()?;
        let has_key = key.is_none();
        answers.extend(key);
        let ours_there = have.seen.get(&me).copied().unwrap_or(0);
        // Send pending Changes to home once we have caught up to home's log & epoch.
        // Everybody else can carry them, as well as those of others. If the other log is longer, its
        // entries come first: they may be about the same changes.
        let carried = tx.carried()?;
        if number == meta.log_number && have.epoch == meta.epoch && epochs.contains_key(&meta.epoch)
        {
            let own = match from == meta.home {
                true => self.changes(tx, meta, epochs, ours_there, None)?,
                false => self.changes_to_carry(tx, meta, epochs, ours_there)?,
            };
            let is_wanted = |author| author != from && author != meta.home;
            let first = self.turns.remove(&from);
            let (envelopes, waits) = lacking(tx, &carried, &have.seen, is_wanted, own, first)?;
            self.turns.extend(waits.map(|author| (from, author)));
            if from == meta.home && envelopes.iter().any(|envelope| envelope.from == me) {
                let tag = have.space_tag;
                answers.extend(self.offer(tx, space_members, from, ours_there, tag)?);
            }
            if !envelopes.is_empty() {
                answers.push(Message::Changes(Changes {
                    space_tag: meta.epoch_tag,
                    envelopes,
                }));
            }
        }
        let known = last_numbers(tx.seen()?, &carried);
        let more = (have.seen.iter()).filter(|&(author, &number)| {
            *author != me
                && *author != meta.home
                && number > known.get(author).copied().unwrap_or(0)
                && space_members.is_active_device(*author)
        });
        let lacks_changes = if meta.home == me {
            has_key && !self.has_lost_entries(meta) && more.count() > 0
        } else {
            // Only what it could keep or pass on. Otherwise it would ask forever.
            let (room, passes) = (Room::new(&carried), self.partners.contains(&meta.home));
            let lacks = number == meta.log_number
                && have.epoch == meta.epoch
                && epochs.contains_key(&meta.epoch)
                && { more }.any(|(&author, _)| passes || room.has_some_for(author));
            // Both may lack something of the other one. If their questions overtake the changes, each
            // of them would answer with the same changes and the same question, forever.
            let now = self.flood.now_ms();
            let asked = self.asked.get(&from);
            let repeats =
                asked.is_some_and(|(at, before)| now < at + ASK_AGAIN_MS && *before == known);
            if lacks && !repeats {
                self.asked.insert(from, (now, known));
            }
            lacks && !repeats
        };
        let peer_ahead = number > meta.log_number;
        // Whatever is sent makes the partner speak again. Asking at the same time as well could go
        // on forever, if each question overtakes the answer to the one before.
        let asks_for_news = lacks_news && answers.is_empty();
        // The partner did not know that this device lacks the key when it got it itself.
        let lacks_key = have.epoch >= meta.epoch && !epochs.contains_key(&meta.epoch);
        // It may have missed what was said here before, while its store did not run.
        let confirms = have.asks && from == meta.home && answers.is_empty();
        if peer_ahead || lacks_changes || lacks_key || asks_for_news || confirms {
            let mut out: Vec<Outgoing> = answers
                .into_iter()
                .map(|m| self.sign_outgoing(from, m))
                .collect();
            out.push(self.have(tx, from)?);
            return Ok(out);
        }
        Ok(answers
            .into_iter()
            .map(|m| self.sign_outgoing(from, m))
            .collect())
    }

    /// Changes that are not in the log yet. Each envelope has the signature of its author, and it does
    /// not matter who brings it. The home gives them their place, and everybody else carries them.
    pub(crate) fn on_changes<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: Meta,
        space_members: &SpaceMembers,
        epochs: &BTreeMap<u64, EpochRecord>,
        from: Option<DeviceKey>,
        changes: &Changes,
    ) -> Result<Handled> {
        let nothing = || Ok(Handled::Done(vec![]));
        let is_home = meta.home == self.device;
        if is_home && self.has_lost_entries(&meta) {
            self.throttled |= from.is_none();
            return nothing();
        }
        let Some(epoch) = epochs.get(&meta.epoch) else {
            return nothing();
        };
        let carried = tx.carried()?;
        let known = last_numbers(tx.seen()?, &carried);
        let mut authors = VecDeque::new();
        for envelopes in changes.envelopes.chunk_by(|a, b| a.from == b.from) {
            let author = envelopes[0].from;
            let last = known.get(&author).copied().unwrap_or(0);
            let is_author = author != self.device && author != meta.home;
            if !is_author || !space_members.is_active_device(author) {
                continue;
            }
            // Others may have brought the same.
            let new = envelopes.iter().filter(|env| env.last_number() > last);
            // What is wrong, and what follows it, was not made by an honest author, or changed on
            // the way. That says nothing about the other authors.
            let new: Vec<_> = new
                .take_while(|env| env.verify_signature().is_ok())
                .collect();
            // If the sender does not know of the new epoch, it gets the key and our `Have`. Then it
            // encrypts its own changes again, and forgets those that it carries.
            if let Some(stale) = new.iter().find(|env| env.epoch < meta.epoch) {
                // A mailbox has nobody who could do that. The author finds the new epoch there.
                let Some(from) = from else {
                    continue;
                };
                let (stale, tag) = (stale.epoch, changes.space_tag);
                let key = self.next_key(&meta, space_members, epochs, from, stale, tag)?;
                let mut out: Vec<_> = (key.into_iter())
                    .map(|key| self.sign_outgoing(from, key))
                    .collect();
                out.extend(self.tell(tx, from)?);
                return Ok(Handled::Done(out));
            }
            let mut checked = Checked::new();
            for env in new {
                let Some(payloads) = self.decrypted(epoch, env) else {
                    break;
                };
                // Whoever sends this has paid for it. But an author must not get more by using several.
                if from != Some(author)
                    && let FloodDecision::Drop(_) =
                        self.flood.check_author(author, env.encoded_len())
                {
                    self.ignored.extend(from);
                    self.throttled |= from.is_none();
                    break;
                }
                checked.push((env.clone(), payloads));
            }
            if !checked.is_empty() {
                authors.push_back(checked);
            }
        }
        if authors.is_empty() {
            return nothing();
        }
        if !is_home {
            let taken = self.carry(tx, &meta, epoch, &carried, known, from, authors);
            return taken.map(Handled::Done);
        }
        if from.is_none() {
            // The key of a removal may come after it. Nobody would bring the rest of this again.
            let keys = tx.new_keys()?;
            let mut payloads = authors.iter().flatten().flat_map(|(_, payloads)| payloads);
            let lacks_key = payloads.any(|payload| match payload {
                LogPayload::Governance(op) => {
                    (op.op.new_tag()).is_some_and(|tag| !keys.contains_key(&tag))
                }
                LogPayload::Data(_) => false,
            });
            if lacks_key {
                self.throttled = true;
                return nothing();
            }
        }
        Ok(Handled::More(Box::new(Work {
            from,
            before: meta,
            rest: Rest::Changes {
                authors,
                has_gap: false,
            },
        })))
    }

    /// The payloads of an envelope of the current epoch, if they are valid.
    fn decrypted(&mut self, epoch: &EpochRecord, env: &Envelope) -> Option<Vec<LogPayload>> {
        if env.epoch != epoch.epoch {
            return None;
        }
        let items = env.open(self.space, &epoch.key).ok()?;
        (items.iter())
            .map(|bytes| LogPayload::decode(&self.schema, bytes).ok())
            .collect()
    }

    /// Keep changes of others until they are in the log. What does not fit anymore goes straight to
    /// the home, if that is connected.
    #[allow(clippy::too_many_arguments)]
    fn carry<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        epoch: &EpochRecord,
        carried: &AllCarried,
        mut known: BTreeMap<DeviceKey, u64>,
        from: Option<DeviceKey>,
        authors: VecDeque<Checked>,
    ) -> Result<Vec<Outgoing>> {
        let mut room = Room::new(carried);
        let mut records = Records::default();
        let mut passed = Vec::new();
        let mut has_gap = false;
        let mut waits = BTreeSet::new();
        for (env, payloads) in authors.into_iter().flatten() {
            let author = env.from;
            if waits.contains(&author) {
                continue;
            }
            let last = known.entry(author).or_default();
            if env.number > *last + 1 {
                has_gap = true;
                continue;
            }
            // Without the key that belongs to it, the home could not take it.
            if payloads.iter().any(begins_epoch) {
                waits.insert(author);
                continue;
            }
            *last = env.last_number();
            if !room.has_some_for(author) {
                passed.push(env);
                continue;
            }
            room.take(author, env.encoded_len() as u64);
            records.carried.insert((author, env.number), Some(env));
        }
        let mut messages = Vec::new();
        if !passed.is_empty() && self.partners.contains(&meta.home) && from != Some(meta.home) {
            let changes = Message::Changes(Changes {
                space_tag: epoch.space_tag,
                envelopes: passed,
            });
            messages.push(self.sign_outgoing(meta.home, changes));
        }
        if !records.carried.is_empty() {
            tx.write(&[], &records)?;
            messages.extend(self.announce(tx)?);
        }
        // The sender may have more.
        if let Some(from) = from
            && (has_gap || !records.carried.is_empty())
            && !messages.iter().any(|m| m.to == from)
        {
            messages.push(self.have(tx, from)?);
        }
        Ok(messages)
    }

    /// Give the changes of one author their place in the log.
    fn take_changes<T: Tx>(
        &mut self,
        tx: &mut T,
        before: &Meta,
        from: Option<DeviceKey>,
        authors: &mut VecDeque<Checked>,
        has_gap: &mut bool,
    ) -> Result<Option<Vec<Outgoing>>> {
        let changes = authors.front().expect("there is one until all are done");
        let author = changes[0].0.from;
        let last = (changes.last()).map_or(0, |(env, _)| env.last_number());
        // A mailbox has brought some of them, and says not from whom.
        let mut offered = tx.new_keys()?;
        offered.extend(self.offered.get(&author).cloned().unwrap_or_default());
        let taken = (self.member()).order_envelopes(tx, &self.secret, author, changes, &offered)?;
        // What comes behind a new epoch was encrypted for the previous one, and must be sent again.
        if matches!(taken, Taken::UpTo(number) if number < last)
            && self.member().meta(tx)?.epoch == before.epoch
        {
            return Ok(None);
        }
        match taken {
            Taken::NoKey => {
                self.without_key.insert(author);
            }
            Taken::Gap { .. } => *has_gap = true,
            Taken::UpTo(_) => {}
        }
        if authors.len() > 1 {
            authors.pop_front();
            return Ok(None);
        }
        let messages = if self.member().meta(tx)?.log_number > before.log_number {
            self.tell_all(tx)?
        } else if let Some(from) = from.filter(|_| *has_gap) {
            self.tell(tx, from)?
        } else {
            // If a key is missing, it comes with the change, and this device speaks when it has it.
            // If it is lost, the next `Have` of this device brings both again.
            vec![]
        };
        Ok(Some(messages))
    }

    /// Take as many batches together as belong into one transaction. Own changes are undone and
    /// repeated once for all of them.
    fn take_entries<T: Tx>(
        &mut self,
        tx: &mut T,
        before: &Meta,
        from: Option<DeviceKey>,
        batches: &mut VecDeque<OrderBatch>,
        ready: &mut VecDeque<(OrderBatch, Vec<Entry>)>,
    ) -> Result<Option<Vec<Outgoing>>> {
        let meta = self.member().meta(tx)?;
        let is_known = |batch: &OrderBatch| batch.last_number() <= Some(meta.log_number);
        while ready.front().is_some_and(|(batch, _)| is_known(batch)) {
            ready.pop_front();
        }
        let epochs = tx.epochs()?;
        let confirmed = tx.seen()?.get(&self.device).copied().unwrap_or(0);
        let own = meta.next_number.saturating_sub(confirmed + 1);
        let enough = MIN_PORTION.max(usize::try_from(own).unwrap_or(usize::MAX));
        let mut count: usize = ready.iter().map(|(_, entries)| entries.len()).sum();
        let mut too_early = false;
        let mut looked = 0;
        while count < enough
            && let Some(batch) = batches.front()
        {
            // Checking signatures and saving are steps of their own if they take long.
            if looked == MIN_PORTION {
                return Ok(None);
            }
            looked += 1;
            let previous = ready.back().map(|(batch, _)| batch);
            if previous.is_some_and(|previous| !follows(batch, previous)) {
                break;
            }
            match self.look(tx, &meta, &epochs, previous.is_none(), batch)? {
                Look::Known => {
                    batches.pop_front();
                }
                Look::Next(entries) => {
                    count += entries.len();
                    let batch = batches.pop_front().expect("looked at it");
                    ready.push_back((batch, entries));
                }
                // Perhaps those before it bring the epoch.
                Look::TooEarly => {
                    too_early = ready.is_empty();
                    if too_early {
                        batches.clear();
                    }
                    break;
                }
                Look::Invalid => batches.clear(),
            }
        }
        if looked == MIN_PORTION && !ready.is_empty() {
            return Ok(None);
        }
        if !ready.is_empty() {
            let (proofs, entries): (Vec<_>, Vec<_>) = ready
                .iter()
                .map(|(batch, entries)| (batch, &entries[..]))
                .unzip();
            (self.member()).receive_batches(tx, &proofs, &entries.concat())?;
            let end = self.member().meta(tx)?.log_number;
            while (ready.front()).is_some_and(|(batch, _)| batch.last_number() <= Some(end)) {
                ready.pop_front();
            }
            if end > meta.log_number && (!ready.is_empty() || !batches.is_empty()) {
                return Ok(None);
            }
        }
        if self.member().meta(tx)?.log_number > before.log_number {
            self.tell_all(tx).map(Some)
        } else if let Some(from) = from.filter(|_| too_early) {
            self.tell(tx, from).map(Some)
        } else {
            Ok(Some(vec![]))
        }
    }

    /// Whether the first batch that is not here yet is from the home, and comes next.
    pub(crate) fn brings_more<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        entries: &Entries,
    ) -> Result<bool> {
        for batch in &entries.batches {
            if !is_here(tx, meta, batch)? {
                return Ok(batch.term == meta.term
                    && batch.last_number() > Some(meta.log_number)
                    && batch.first_number <= meta.log_number + 1
                    && batch.verify_home(meta.home, self.space).is_ok());
            }
        }
        Ok(false)
    }

    /// Whether these entries are from the home, and something before them is not here yet.
    pub(crate) fn are_early<T: Tx>(&self, tx: &T, meta: &Meta, entries: &Entries) -> Result<bool> {
        for batch in &entries.batches {
            if !is_here(tx, meta, batch)? {
                return Ok(batch.term == meta.term
                    && batch.first_number > meta.log_number + 1
                    && batch.verify_home(meta.home, self.space).is_ok());
            }
        }
        Ok(false)
    }

    /// Check the next batch that the home has signed. If it is `first`, it comes right after the
    /// log or before its end. Otherwise it comes after another one that was checked.
    fn look<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        first: bool,
        batch: &OrderBatch,
    ) -> Result<Look> {
        let differ = |number| Err(Error::Stop(Stop::HistoriesDiffer { number }));
        let Some(last) = batch.last_number().filter(|_| batch.term == meta.term) else {
            return Ok(Look::Invalid);
        };
        if first && is_here(tx, meta, batch)? {
            return Ok(Look::Known);
        }
        if batch.verify_home(meta.home, self.space).is_err() {
            return Ok(Look::Invalid);
        }
        if first {
            if batch.first_number > meta.log_number + 1 {
                return Ok(Look::TooEarly);
            }
            let before = hash_at(tx, meta, batch.first_number - 1)?;
            if before.is_some_and(|before| before != batch.before_hash) {
                return differ(batch.first_number - 1);
            }
            if last <= meta.log_number {
                let after = hash_at(tx, meta, last)?;
                return match after {
                    Some(after) if after != batch.after_hash => differ(last),
                    _ => Ok(Look::Known),
                };
            }
        }
        let mut entries = Vec::new();
        let mut hash = batch.before_hash;
        let mut number = batch.first_number - 1;
        for item in &batch.entries {
            let envelope = &item.envelope;
            if envelope.verify_signature().is_err() {
                return Ok(Look::Invalid);
            }
            let Some(epoch) = epochs.get(&envelope.epoch) else {
                return Ok(Look::TooEarly);
            };
            let Ok(payloads) = envelope.open(self.space, &epoch.key) else {
                return Ok(Look::Invalid);
            };
            let start = item.skip as usize;
            let Some(payloads) = payloads.get(start..start.saturating_add(item.take as usize))
            else {
                return Ok(Look::Invalid);
            };
            let first_own = envelope.number + u64::from(item.skip);
            for (device_number, bytes) in (first_own..).zip(payloads) {
                let Ok(payload) = LogPayload::decode(&self.schema, bytes) else {
                    return Ok(Look::Invalid);
                };
                let device = envelope.from;
                number += 1;
                let encoded = payload.encode();
                hash = after_entry(
                    hash,
                    batch.term,
                    envelope.epoch,
                    device,
                    device_number,
                    &encoded,
                );
                if number <= meta.log_number
                    && hash_at(tx, meta, number)?.is_some_and(|ours| ours != hash)
                {
                    return differ(number);
                }
                entries.push(Entry {
                    device,
                    device_number,
                    payload,
                });
            }
        }
        if hash != batch.after_hash {
            return Ok(Look::Invalid);
        }
        Ok(Look::Next(entries))
    }

    fn on_key_wrap<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        space_members: &SpaceMembers,
        epochs: &BTreeMap<u64, EpochRecord>,
        from: DeviceKey,
        kw: &KeyWrap,
    ) -> Result<Vec<Outgoing>> {
        let tag = kw.key.tag;
        let missing = tag == meta.epoch_tag && !epochs.contains_key(&meta.epoch);
        // Nobody else needs a key before its removal is in the log.
        let offered =
            meta.home == self.device && !epochs.values().any(|known| known.space_tag == tag);
        if !missing && !offered {
            return Ok(vec![]);
        }
        let Ok(key) = kw.key.open(self.space, &self.secret) else {
            return Ok(vec![]);
        };
        if missing {
            let record = EpochRecord {
                epoch: meta.epoch,
                key,
                space_tag: tag,
            };
            let records = Records {
                epochs: BTreeMap::from([(meta.epoch, record)]),
                ..Records::default()
            };
            tx.write(&[], &records)?;
            // Now the waiting entries can come. Not only from the sender: others may have sent the
            // same key, and will not hear anything about that.
            return self.tell_all(tx);
        }

        let records = Records {
            removals: self.new_notices(tx, space_members, &kw.notices)?,
            ..Records::default()
        };
        if records != Records::default() {
            tx.write(&[], &records)?;
        }
        self.offered.insert(from, BTreeMap::from([(tag, key)]));
        if self.without_key.remove(&from) {
            // The removal has come before its key, so it has to come again.
            return self.tell(tx, from);
        }
        Ok(vec![])
    }

    /// A key from a mailbox. Nobody says whose it is, and its removal may come later.
    ///
    /// So every device keeps it until then. A member could bring any number of useless ones, so an
    /// older one has to make room.
    pub(crate) fn on_mailed_key<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        space_members: &SpaceMembers,
        epochs: &BTreeMap<u64, EpochRecord>,
        kw: &KeyWrap,
    ) -> Result<Vec<Outgoing>> {
        let tag = kw.key.tag;
        if tag == meta.epoch_tag {
            return self.on_key_wrap(tx, meta, space_members, epochs, self.device, kw);
        }
        let waiting = tx.new_keys()?;
        let is_known = epochs.values().any(|known| known.space_tag == tag);
        if is_known || waiting.contains_key(&tag) {
            return Ok(vec![]);
        }
        let Ok(key) = kw.key.open(self.space, &self.secret) else {
            return Ok(vec![]);
        };
        let mut records = Records {
            new_keys: BTreeMap::from([(tag, Some(key))]),
            ..Records::default()
        };
        if waiting.len() >= MAX_WAITING_KEYS {
            let own: BTreeSet<_> = (tx.outbox()?.iter())
                .filter_map(|own| match &own.payload {
                    LogPayload::Governance(op) => op.op.new_tag(),
                    LogPayload::Data(_) => None,
                })
                .collect();
            let other = waiting.keys().find(|tag| !own.contains(tag));
            records.new_keys.extend(other.map(|&tag| (tag, None)));
        }
        if meta.home == self.device {
            records.removals = self.new_notices(tx, space_members, &kw.notices)?;
        }
        tx.write(&[], &records)?;
        Ok(vec![])
    }

    /// Those that the home does not know yet.
    fn new_notices<T: Tx>(
        &self,
        tx: &T,
        space_members: &SpaceMembers,
        notices: &[RemovedNotice],
    ) -> Result<BTreeMap<DeviceKey, RemovedNotice>> {
        let known = tx.removals()?;
        let news = notices.iter().filter(|notice| {
            let device = space_members.devices.get(&notice.device);
            notice.space == self.space
                && known.get(&notice.device) != Some(notice)
                && device.is_some_and(|d| notice.is_valid(d.person, &space_members.members))
        });
        Ok(news.map(|n| (n.device, n.clone())).collect())
    }

    /// The home has signed these entries. If it does not have them, it has lost them.
    ///
    /// The mailbox never takes this back. So the home waits until it has them, or for as long as it
    /// waits for a partner.
    pub(crate) fn notice_end<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: Meta,
        entries: &Entries,
    ) -> Result<Meta> {
        let Some(batch) = entries.batches.last().filter(|_| meta.home == self.device) else {
            return Ok(meta);
        };
        let last = batch.last_number().unwrap_or(0);
        if last <= lost_end(&meta).max(meta.log_number)
            || batch.term != meta.term
            || batch.verify_home(self.device, self.space).is_err()
        {
            return Ok(meta);
        }
        // The clock can have gone back since the last one.
        let claims = meta.lost.iter().flat_map(|lost| &lost.claims);
        let before = (claims.filter(|(device, _)| **device == self.device))
            .map(|(_, claim)| claim.said_ms)
            .chain(self.said.get(&self.device).copied())
            .max();
        let claim = Claim {
            said_ms: self.flood.now_ms().max(before.unwrap_or(0)),
            end: last,
        };
        self.claim(tx, &meta, self.device, claim)
    }

    /// Whether the mailbox may bring something else now. It pays for itself, and for no member.
    pub(crate) fn can_take_mail(&mut self, bytes: usize) -> bool {
        // This device never sends itself anything, so its own key is free.
        self.flood.check_message(self.device, bytes, 0, 0) == FloodDecision::Allow
    }

    pub(crate) fn take_throttled(&mut self) -> bool {
        std::mem::take(&mut self.throttled)
    }

    pub(crate) fn on_contacts<T: Tx>(
        &mut self,
        tx: &mut T,
        space_members: &SpaceMembers,
        contacts: &[Contact],
    ) -> Result<Vec<Outgoing>> {
        let known = tx.contacts()?;
        let mut news = BTreeMap::new();
        for contact in contacts {
            let device = contact.device();
            if space_members.is_active_device(device)
                && contact.replaces(known.get(&device))
                && contact.verify().is_ok()
            {
                news.insert(device, Some(contact.clone()));
            }
        }
        if news.is_empty() {
            return Ok(vec![]);
        }
        let removals = tx.removals()?;
        let mut removed_keys = BTreeMap::new();
        for (device, contact) in known {
            if !space_members.is_active_device(device) {
                news.insert(device, None);
                // Otherwise nobody would recognize it when it comes for its notice.
                if removals.contains_key(&device) {
                    removed_keys.insert(device, contact.cert.connection);
                }
            }
        }
        let records = Records {
            contacts: news,
            removed_keys,
            ..Records::default()
        };
        tx.write(&[], &records)?;
        self.tell_all(tx)
    }

    /// Names that people have chosen. Only those of members count, and of people whom this device
    /// adds while the home has not confirmed it.
    pub(crate) fn take_cards<T: Tx>(
        &mut self,
        tx: &mut T,
        cards: &[PersonCard],
    ) -> Result<Vec<Outgoing>> {
        let known = tx.cards()?;
        let is_new = |card: &&PersonCard| card.replaces(known.get(&card.person));
        if !cards.iter().any(|card| is_new(&card)) {
            return Ok(vec![]);
        }
        let members = self.expected_members(tx)?.members;
        let mut news: BTreeMap<_, _> = (cards.iter().filter(is_new))
            .filter(|card| members.contains_key(&card.person) && card.verify().is_ok())
            .map(|card| (card.person, Some(card.clone())))
            .collect();
        if news.is_empty() {
            return Ok(vec![]);
        }
        let gone = known.keys().filter(|person| !members.contains_key(person));
        news.extend(gone.map(|&person| (person, None)));
        let records = Records {
            cards: news,
            ..Records::default()
        };
        tx.write(&[], &records)?;
        self.tell_all(tx)
    }

    /// The names of all members who have chosen one.
    pub(crate) fn cards<T: Tx>(&self, tx: &T) -> Result<BTreeMap<PersonKey, PersonCard>> {
        let mut cards = tx.cards()?;
        if !cards.is_empty() {
            let members = tx.members()?;
            cards.retain(|person, _| members.contains_key(person));
        }
        Ok(cards)
    }

    /// The contacts of all active devices.
    pub(crate) fn contacts<T: Tx>(
        &self,
        tx: &T,
        space_members: &SpaceMembers,
    ) -> Result<BTreeMap<DeviceKey, Contact>> {
        let mut contacts = tx.contacts()?;
        contacts.retain(|&device, _| space_members.is_active_device(device));
        Ok(contacts)
    }

    fn tell<T: Tx>(&self, tx: &T, to: DeviceKey) -> Result<Vec<Outgoing>> {
        Ok(vec![self.have(tx, to)?])
    }

    /// Tell all partners what this device has, and those that were removed meanwhile that they
    /// were. They are no partners anymore.
    fn tell_all<T: Tx>(&mut self, tx: &T) -> Result<Vec<Outgoing>> {
        if self.partners.is_empty() {
            return Ok(vec![]);
        }
        let meta = self.member().meta(tx)?;
        let removed = self.removed(tx, &meta)?;
        let (known, epochs) = (self.known(tx, &meta)?, tx.epochs()?);
        let mut messages = Vec::new();
        for &to in &self.partners {
            if removed.contains(&to) {
                messages.extend(self.notice(tx, to)?);
            } else {
                messages.push(self.have_with(&meta, &epochs, to, known.clone())?);
            }
        }
        self.partners.retain(|partner| !removed.contains(partner));
        Ok(messages)
    }

    fn have<T: Tx>(&self, tx: &T, to: DeviceKey) -> Result<Outgoing> {
        let meta = self.member().meta(tx)?;
        self.have_with(&meta, &tx.epochs()?, to, self.known(tx, &meta)?)
    }

    fn known<T: Tx>(&self, tx: &T, meta: &Meta) -> Result<Known> {
        let mut contacts = tx.contacts()?;
        if !contacts.is_empty() {
            let members = self.member().load_members(tx, meta)?;
            contacts.retain(|&device, _| members.is_active_device(device));
        }
        let number = |(device, contact): (DeviceKey, Contact)| (device, contact.number);
        let cards = self.cards(tx)?.into_iter();
        Ok(Known {
            seen: last_numbers(tx.seen()?, &tx.carried()?),
            own_end: self.own_end(tx)?,
            contacts: contacts.into_iter().map(number).collect(),
            cards: cards.map(|(person, card)| (person, card.number)).collect(),
        })
    }

    /// `known` may be from before the last own change.
    fn have_with(
        &self,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        to: DeviceKey,
        known: Known,
    ) -> Result<Outgoing> {
        let (epoch, _) = best_epoch_in_map(epochs, meta.epoch)?;
        // Only the tag tells the partner which space this is about.
        let theirs = self.epochs.get(&to).copied().unwrap_or(epoch);
        let (_, space_tag) = best_epoch_in_map(epochs, theirs.min(epoch))?;
        let Known {
            mut seen,
            own_end,
            contacts,
            cards,
        } = known;
        // The message that waits for anybody has to call the home too.
        let is_carrier = to != meta.home && to != self.device;
        let last = (meta.next_number - 1).min(own_end.filter(|_| is_carrier).unwrap_or(u64::MAX));
        if last > 0 {
            seen.insert(self.device, last);
        }
        let have = Have {
            space_tag,
            term: meta.term,
            epoch,
            said_ms: self.flood.now_ms(),
            log_number: meta.log_number,
            log_hash: meta.log_hash,
            row_hash: meta.row_hash(),
            checkpoint: meta.checkpoint,
            seen,
            contacts,
            cards,
            asks: meta.home == self.device && meta.arrived < meta.next_number - 1,
        };
        Ok(self.sign_outgoing(to, Message::Have(have)))
    }

    /// Collect home-signed [`OrderBatch`]es from `frt_log` following `after_log_number`.
    ///
    /// Tagged with `space_tag` (the recipient's known routing tag from `Have`) and restricted to
    /// batches whose envelopes use epochs `<= max_epoch` so we never flood a peer with entries it
    /// cannot decrypt yet before installing a newer [`KeyWrap`].
    ///
    /// Returns `Ok(None)` if this device joined via snapshot (or trimmed history) after
    /// `after_log_number`, or if the next stored batch requires an epoch newer than `max_epoch`.
    pub(crate) fn entries<T: Tx>(
        &self,
        tx: &T,
        space_tag: SpaceTag,
        after_log_number: u64,
        max_epoch: u64,
    ) -> Result<Option<Message>> {
        let first = after_log_number + 1;
        // A proof has about the size of what it proves, so this is enough for a full message. An
        // envelope can also bring little that is new. Then its proof is much larger.
        let limit = Limit {
            bytes: 2 * MESSAGE_LIMIT.bytes,
            ..MESSAGE_LIMIT
        };
        let stored = tx.log(first, limit)?;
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
    pub(crate) fn changes<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        last: u64,
        end: Option<u64>,
    ) -> Result<Option<Envelope>> {
        let Some(epoch_rec) = epochs.get(&meta.epoch) else {
            // Waiting for the rotated epoch's KeyWrap before encrypting new changes.
            return Ok(None);
        };
        let device = self.device;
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
            if end.is_some_and(|end| own.number > end) {
                break;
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
            self.space,
            meta.epoch,
            &epoch_rec.key,
            &self.secret,
            first,
            &items,
        )
        .map_err(|err| Error::Device(format!("failed to seal changes envelope: {err}")))?;
        Ok(Some(env))
    }

    /// The same for somebody who is not the home and says that it has those up to `theirs`.
    fn changes_to_carry<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        theirs: u64,
    ) -> Result<Option<Envelope>> {
        // This may be a lie. Nothing may follow from it but what is sent.
        let confirmed = tx.seen()?.get(&self.device).copied().unwrap_or(0);
        let last = theirs.max(confirmed);
        let end = self.own_end(tx)?.unwrap_or(meta.next_number - 1);
        if meta.home == self.device || last >= end {
            return Ok(None);
        }
        self.changes(tx, meta, epochs, last, Some(end))
    }

    /// The last own change that others can carry, if not all of them. A removal needs its key, which
    /// only its author gives to the home. So it waits until the two meet, and so does what follows.
    pub(crate) fn own_end<T: Tx>(&self, tx: &T) -> Result<Option<u64>> {
        let keys = tx.new_keys()?;
        if keys.is_empty() {
            return Ok(None);
        }
        let first = tx
            .outbox()?
            .into_iter()
            .find(|own| begins_epoch(&own.payload));
        Ok(first.map(|own| own.number - 1))
    }
}

fn begins_epoch(payload: &LogPayload) -> bool {
    matches!(payload, LogPayload::Governance(op) if op.op.new_tag().is_some())
}

/// Whether nothing is missing between two batches of the home.
fn follows(batch: &OrderBatch, previous: &OrderBatch) -> bool {
    let next = previous.last_number().map(|last| last + 1);
    Some(batch.first_number) == next && batch.before_hash == previous.after_hash
}

fn best_epoch_in_map(
    epochs: &BTreeMap<u64, EpochRecord>,
    target_epoch: u64,
) -> Result<(u64, SpaceTag)> {
    if let Some(rec) = epochs.get(&target_epoch) {
        return Ok((target_epoch, rec.space_tag));
    }
    // The key is still missing. Whoever has it sees that from the older epoch.
    epochs
        .range(..=target_epoch)
        .next_back()
        .or_else(|| epochs.iter().next())
        .map(|(&e, rec)| (e, rec.space_tag))
        .ok_or_else(|| Error::Bug(format!("missing epoch {target_epoch} key")))
}

/// How far the log of the home went, as others have shown.
fn lost_end(meta: &Meta) -> u64 {
    let claims = meta.lost.iter().flat_map(|lost| lost.claims.values());
    claims.map(|claim| claim.end).max().unwrap_or(0)
}

/// Whether our log has these entries. This needs no signature, because the hash says it all.
fn is_here<T: Tx>(tx: &T, meta: &Meta, batch: &OrderBatch) -> Result<bool> {
    let last = (batch.last_number()).filter(|&last| last <= meta.log_number);
    let Some(last) = last else {
        return Ok(false);
    };
    // A device that has joined has no log before that.
    Ok(hash_at(tx, meta, last)?.is_none_or(|ours| ours == batch.after_hash))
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
