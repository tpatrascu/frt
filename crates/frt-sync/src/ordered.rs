//! Changes and governance entries in an order that all devices agree on.
//!
//! One device of a space, its home, decides the order. Every device applies the log in that order,
//! enforcing deterministic membership, role, device, and epoch checks at each log index. Its own
//! changes that are not in the log yet wait in the outbox, and it shows them on top.
//!
//! Each function here is one transaction. If it fails, nothing has happened.

use std::collections::{BTreeMap, VecDeque};

use crate::apply::{Outcome, Reason, Refusal, apply_change};
use crate::carry::outdated;
use crate::change::Change;
use crate::crypto::{DeviceKey, DeviceSecret, EpochKey, PersonKey, SpaceTag, space_tag};
use crate::envelope::{Envelope, HomeCheckpoint, MAX_ORDER_BATCH_BYTES, OrderBatch, OrderedItem};
use crate::errors::{Error, Result, Stop};
use crate::governance::{DeviceRecord, LogPayload, Role, SignedGovOp, SpaceMembers};
use crate::hash::{LtHash16, SpaceState, after_entry};
use crate::identity::DeviceCert;
use crate::message::RemovedNotice;
use crate::rows::Rows;
use crate::schema::Schema;
use crate::tx::{
    EpochRecord, Hash, LogEntry, Meta, Origin, OutboxEntry, OutboxState, OutboxWrite, Records,
    RowChange, Tx,
};
use crate::value::Value;

/// The fewest new entries that one transaction takes, if there are as many.
///
/// Undoing and repeating own changes costs the same for one entry as for many. With as many entries
/// as own changes, it is about half of the work.
pub const MIN_PORTION: usize = 100;

/// After so many bytes of rows, a transaction takes no further change of others. Together with the
/// limit for a single change, this limits the memory. Devices may differ here.
pub const MAX_PORTION_ROW_BYTES: usize = 32_000_000;

/// Stored `order_sig` tag for a batch head (contains the serialized [`OrderBatch`]).
const ORDER_SIG_BATCH: u8 = 1;
/// Stored `order_sig` tag for a batch continuation entry (contains the batch head's log number).
const ORDER_SIG_REF: u8 = 0;

/// Decoded contents of a `LogEntry.order_sig` column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderSigRecord {
    /// Full home-signed [`OrderBatch`] stored on the first local entry of the batch.
    Batch(Box<OrderBatch>),
    /// Pointer to the log number holding the [`OrderSigRecord::Batch`] for this entry.
    Ref(u64),
}

pub fn encode_batch_head(batch: &OrderBatch) -> Vec<u8> {
    let body = batch.encode();
    let mut out = Vec::with_capacity(1 + body.len());
    out.push(ORDER_SIG_BATCH);
    out.extend_from_slice(&body);
    out
}

pub fn encode_batch_ref(head_log_number: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    out.push(ORDER_SIG_REF);
    out.extend_from_slice(&head_log_number.to_le_bytes());
    out
}

pub fn decode_order_sig(bytes: &[u8]) -> Result<OrderSigRecord> {
    match bytes.first().copied() {
        Some(ORDER_SIG_BATCH) => {
            let batch = OrderBatch::decode(&bytes[1..])
                .map_err(|err| Error::Bug(format!("corrupt stored OrderBatch: {err:?}")))?;
            Ok(OrderSigRecord::Batch(Box::new(batch)))
        }
        Some(ORDER_SIG_REF) if bytes.len() == 9 => {
            let num = u64::from_le_bytes(bytes[1..9].try_into().expect("8 bytes"));
            Ok(OrderSigRecord::Ref(num))
        }
        _ => Err(Error::Bug("corrupt stored order_sig".into())),
    }
}

/// One device and one space.
#[derive(Debug, Clone, Copy)]
pub struct Member<'a> {
    pub schema: &'a Schema,
    pub space: u64,
    pub device: DeviceKey,
}

/// A payload with its author, as the home has put it into the order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub device: DeviceKey,
    /// The number that the device gave the payload.
    pub device_number: u64,
    pub payload: LogPayload,
}

impl Entry {
    pub fn data(device: DeviceKey, device_number: u64, change: Change) -> Self {
        Self {
            device,
            device_number,
            payload: LogPayload::Data(change),
        }
    }

    pub fn governance(device: DeviceKey, device_number: u64, op: SignedGovOp) -> Self {
        Self {
            device,
            device_number,
            payload: LogPayload::Governance(Box::new(op)),
        }
    }
}

/// A change of this device that applies, but is not written yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computed {
    /// The rows that are different because of it, sorted by table and key.
    pub effect: Vec<RowChange>,
    /// What belongs into the same transaction.
    pub records: Records,
    /// The state of the space afterwards.
    pub(crate) meta: Meta,
}

impl Computed {
    /// The number of the change among those of this device.
    pub fn number(&self) -> u64 {
        self.meta.next_number - 1
    }
}

/// The key of the epoch that a removal begins, and what the removed devices are told.
///
/// Both are written together with the removal, or nobody would have the key after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotation {
    pub key: EpochKey,
    pub notices: BTreeMap<DeviceKey, RemovedNotice>,
}

impl Rotation {
    /// For tests that need nothing but the key.
    pub fn only_key(key: EpochKey) -> Self {
        Self {
            key,
            notices: BTreeMap::new(),
        }
    }
}

/// What happened to numbered changes or entries of another device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// Everything up to this number is saved now, or was before.
    UpTo(u64),
    /// Something is missing in between, so nothing was taken. This number should come next.
    Gap { next: u64 },
    /// The next one is a removal, and the key of its epoch is not here yet.
    NoKey,
}

impl Member<'_> {
    /// Begin a new governed space with its founding owner, certified device, epoch 1, and epoch key.
    pub fn create<T: Tx>(
        &self,
        tx: &mut T,
        home: DeviceKey,
        owner_cert: DeviceCert,
        epoch_key: EpochKey,
    ) -> Result<()> {
        owner_cert
            .verify()
            .map_err(|err| Error::Bug(format!("invalid founding DeviceCert: {err}")))?;
        let members = BTreeMap::from([(owner_cert.person, Role::Owner)]);
        let devices = vec![DeviceRecord::from_cert(owner_cert)];
        self.create_with_roster(tx, home, members, devices, epoch_key)
    }

    /// Initialize a space with a pre-agreed roster of members, certified devices, and epoch 1 key.
    pub fn create_with_roster<T: Tx>(
        &self,
        tx: &mut T,
        home: DeviceKey,
        members: BTreeMap<PersonKey, Role>,
        devices: Vec<DeviceRecord>,
        epoch_key: EpochKey,
    ) -> Result<()> {
        if tx.meta()?.is_some() {
            return Err(Error::Bug(format!("space {} exists", self.space)));
        }
        if !members.values().any(|role| role.is_owner()) {
            return Err(Error::Bug("a space must have at least one owner".into()));
        }
        let mut device_map = BTreeMap::new();
        for rec in devices {
            let cert = &rec.cert;
            cert.verify()
                .map_err(|err| Error::Bug(format!("invalid DeviceCert in roster: {err}")))?;
            if (cert.device, cert.person, cert.x25519) != (rec.device, rec.person, rec.x25519) {
                return Err(Error::Bug("DeviceRecord fields do not match cert".into()));
            }
            device_map.insert(rec.device, rec);
        }
        let tag = space_tag(&epoch_key, self.space);
        let meta = Meta {
            home,
            term: 1,
            name: None,
            server: None,
            epoch: 1,
            epoch_tag: tag,
            next_number: 1,
            log_number: 0,
            log_hash: Hash::default(),
            checkpoint: None,
            row_lthash: LtHash16::new(),
            stopped: None,
            lost: None,
            arrived: 0,
        };
        let records = Records {
            meta: Some(meta),
            members: members.into_iter().map(|(p, r)| (p, Some(r))).collect(),
            devices: device_map,
            epochs: BTreeMap::from([(
                1,
                EpochRecord {
                    epoch: 1,
                    key: epoch_key,
                    space_tag: tag,
                },
            )]),
            ..Records::default()
        };
        tx.write(&[], &records)
    }

    /// Make a data change on this device.
    ///
    /// One that does not apply (or whose author is not a Writer/Owner) is refused here. It gets no
    /// number, and nothing remains of it.
    pub fn local<T: Tx>(&self, tx: &mut T, change: &Change) -> Result<Outcome> {
        let (outcome, _) = self.local_with_meta(tx, change)?;
        Ok(outcome)
    }

    /// The same, and returns the state of the space afterwards. Nothing can fail once the change is
    /// saved.
    pub(crate) fn local_with_meta<T: Tx>(
        &self,
        tx: &mut T,
        change: &Change,
    ) -> Result<(Outcome, Meta)> {
        let computed = match self.compute(tx, change)? {
            Ok(computed) => computed,
            Err(reason) => return Ok((Outcome::DoesNotApply(reason), self.meta(tx)?)),
        };
        tx.write(&computed.effect, &computed.records)?;
        Ok((Outcome::Applied(computed.effect), computed.meta))
    }

    /// The same as [`Member::local`], with the signature of the home if this device is it.
    pub(crate) fn local_signed<T: Tx>(
        &self,
        tx: &mut T,
        home_secret: &DeviceSecret,
        change: &Change,
    ) -> Result<(Outcome, Meta)> {
        let mut computed = match self.compute(tx, change)? {
            Ok(computed) => computed,
            Err(reason) => return Ok((Outcome::DoesNotApply(reason), self.meta(tx)?)),
        };
        self.sign(tx, home_secret, &mut computed)?;
        tx.write(&computed.effect, &computed.records)?;
        Ok((Outcome::Applied(computed.effect), computed.meta))
    }

    /// The second part of [`Member::local`]: on the home, add its signature, so that others accept
    /// the entry. Everywhere else, there is nothing to sign yet.
    ///
    /// Nothing may have been written since [`Member::compute`].
    pub fn sign<T: Tx>(
        &self,
        tx: &T,
        home_secret: &DeviceSecret,
        computed: &mut Computed,
    ) -> Result<()> {
        if computed.meta.home != self.device {
            return Ok(());
        }
        let before = self.meta(tx)?;
        self.sign_entries(
            tx,
            home_secret,
            &before,
            &mut computed.meta,
            &mut computed.records,
        )?;
        computed.records.meta = Some(computed.meta.clone());
        Ok(())
    }

    /// Only on the home: put all new entries of `records`, which are its own, into one signed
    /// batch. `before` is the state of the space before them.
    fn sign_entries<T: Tx>(
        &self,
        tx: &T,
        home_secret: &DeviceSecret,
        before: &Meta,
        meta: &mut Meta,
        records: &mut Records,
    ) -> Result<()> {
        let Some(first) = records.log.first() else {
            return Err(Error::Bug("there is no entry to sign".into()));
        };
        let (first_number, first_own) = (first.number, first.device_number);
        let epoch = (tx.epochs()?.remove(&before.epoch)).ok_or_else(|| {
            Error::Device(format!("waiting for the key of epoch {}", before.epoch))
        })?;
        let payloads: Vec<_> = (records.log.iter())
            .map(|entry| entry.payload.encode())
            .collect();
        let envelope = Envelope::seal(
            self.space,
            before.epoch,
            &epoch.key,
            home_secret,
            first_own,
            &payloads,
        )
        .map_err(|err| Error::Device(format!("cannot seal own entries: {err}")))?;
        let batch = OrderBatch::sign(
            home_secret,
            self.space,
            epoch.space_tag,
            meta.term,
            first_number,
            before.log_hash,
            meta.log_hash,
            state_after(tx, meta, records)?,
            vec![OrderedItem::full(envelope)],
        )
        .map_err(|err| Error::Bug(format!("cannot sign own entries: {err}")))?;
        add_proof(&mut records.log, &batch);
        meta.checkpoint = batch.checkpoint();
        Ok(())
    }

    /// Submit a signed governance operation on this device.
    ///
    /// Returns `Ok(true)` if authorized locally (immediately applied to log on the home, or placed
    /// in the outbox on a non-home device). Returns `Ok(false)` and writes nothing if unauthorized
    /// or invalid.
    pub fn local_gov<T: Tx>(&self, tx: &mut T, op: &SignedGovOp) -> Result<bool> {
        let (ok, _) = self.local_gov_with_meta(tx, op, None)?;
        Ok(ok)
    }

    /// Submit a signed governance operation, optionally recording a fresh epoch key on the home
    /// in the same transaction when `op` rotates the epoch (`RemoveMember` / `RemoveDevice`).
    pub fn local_gov_with_epoch_key<T: Tx>(
        &self,
        tx: &mut T,
        op: &SignedGovOp,
        new_epoch_key: Option<EpochKey>,
    ) -> Result<bool> {
        let rotation = new_epoch_key.map(Rotation::only_key);
        let (ok, _) = self.local_gov_with_meta(tx, op, rotation)?;
        Ok(ok)
    }

    pub(crate) fn local_gov_with_meta<T: Tx>(
        &self,
        tx: &mut T,
        op: &SignedGovOp,
        rotation: Option<Rotation>,
    ) -> Result<(bool, Meta)> {
        self.local_gov_signed(tx, None, op, rotation)
    }

    pub(crate) fn local_gov_signed<T: Tx>(
        &self,
        tx: &mut T,
        home_secret: Option<&DeviceSecret>,
        op: &SignedGovOp,
        rotation: Option<Rotation>,
    ) -> Result<(bool, Meta)> {
        let before = self.meta(tx)?;
        let mut meta = before.clone();
        let mut space_members = self.expected_members(tx, &meta)?;
        let number = meta.next_number;
        let delta = match space_members.apply_gov(self.device, number, op) {
            Ok(delta) => delta,
            Err(_) => return Ok((false, meta)),
        };
        let mut records = Records::default();
        let mut new_epoch_key = None;
        if let (Some((_, tag)), Some(rotation)) = (delta.new_epoch, rotation) {
            if space_tag(&rotation.key, self.space) != tag {
                return Err(Error::Bug("the removal is for another key".into()));
            }
            new_epoch_key = Some(rotation.key);
            records.removals = rotation.notices;
        }
        meta.next_number += 1;
        let payload = LogPayload::Governance(Box::new(op.clone()));
        if meta.home == self.device {
            let entry = Entry {
                device: self.device,
                device_number: number,
                payload,
            };
            let entry_epoch = meta.epoch;
            apply_gov_delta(&mut meta, &mut records, delta, new_epoch_key);
            append(
                &mut meta,
                &mut records,
                entry_epoch,
                &entry,
                Some(&[]),
                None,
            );
            if let Some(secret) = home_secret {
                self.sign_entries(tx, secret, &before, &mut meta, &mut records)?;
            }
        } else {
            let write = OutboxWrite::Add(payload, OutboxState::Applied(Vec::new()));
            records.outbox.insert(number, write);
            // It gets its number with its place in the log.
            if let (Some((_, tag)), Some(key)) = (delta.new_epoch, new_epoch_key) {
                records.new_keys.insert(tag, Some(key));
            }
        }
        records.meta = Some(meta.clone());
        tx.write(&[], &records)?;
        Ok((true, meta))
    }

    /// Atomically apply one or more signed governance operations along with optional invitation
    /// table updates (e.g. marking an invitation `used = true` in the same transaction as
    /// `AddMember` + `AddDevice`).
    pub(crate) fn local_gov_batch_signed<T: Tx>(
        &self,
        tx: &mut T,
        home_secret: Option<&DeviceSecret>,
        ops: &[SignedGovOp],
        invites: BTreeMap<Hash, crate::tx::InviteRecord>,
    ) -> Result<(bool, Meta)> {
        let mut meta = self.meta(tx)?;
        if ops.is_empty() {
            return Ok((false, meta));
        }
        let before = meta.clone();
        let entry_epoch = meta.epoch;
        let mut space_members = self.expected_members(tx, &meta)?;
        let mut records = Records {
            invites,
            ..Records::default()
        };
        let is_home = meta.home == self.device;

        for op in ops {
            let number = meta.next_number;
            let delta = match space_members.apply_gov(self.device, number, op) {
                Ok(delta) => delta,
                Err(_) => return Ok((false, self.meta(tx)?)),
            };
            meta.next_number += 1;
            let payload = LogPayload::Governance(Box::new(op.clone()));
            if is_home {
                let entry = Entry {
                    device: self.device,
                    device_number: number,
                    payload,
                };
                apply_gov_delta(&mut meta, &mut records, delta, None);
                append(
                    &mut meta,
                    &mut records,
                    entry_epoch,
                    &entry,
                    Some(&[]),
                    None,
                );
            } else {
                let write = OutboxWrite::Add(payload, OutboxState::Applied(Vec::new()));
                records.outbox.insert(number, write);
            }
        }

        if is_home && let Some(secret) = home_secret {
            self.sign_entries(tx, secret, &before, &mut meta, &mut records)?;
        }
        records.meta = Some(meta.clone());
        tx.write(&[], &records)?;
        Ok((true, meta))
    }

    /// The first part of [`Member::local`]: work out what the change does, and write nothing.
    ///
    /// The caller can look at the effect and refuse it. Otherwise it writes effect and records
    /// together, before anything else is written to this space.
    pub fn compute<T: Tx>(
        &self,
        tx: &T,
        change: &Change,
    ) -> Result<std::result::Result<Computed, Reason>> {
        let mut meta = self.meta(tx)?;
        let space_members = self.load_members(tx, &meta)?;
        if !space_members.can_write(self.device) {
            return Ok(Err(Reason::NotAllowed));
        }
        let outcome = self.apply(&mut Rows::new(self.schema, tx), change)?;
        let effect = match &outcome {
            Outcome::Applied(effect) => effect.clone(),
            Outcome::DoesNotApply(reason) => return Ok(Err(*reason)),
        };
        let mut records = Records::default();
        let number = meta.next_number;
        meta.next_number += 1;
        let payload = LogPayload::Data(change.clone());
        if meta.home == self.device {
            let entry = Entry {
                device: self.device,
                device_number: number,
                payload,
            };
            let entry_epoch = meta.epoch;
            append(
                &mut meta,
                &mut records,
                entry_epoch,
                &entry,
                Some(&effect),
                None,
            );
        } else {
            let state = OutboxState::Applied(effect.clone());
            let write = OutboxWrite::Add(payload, state);
            records.outbox.insert(number, write);
        }
        records.meta = Some(meta.clone());
        Ok(Ok(Computed {
            effect,
            records,
            meta,
        }))
    }

    /// Only on the home: put payloads of another device at the end of the log. The first of them
    /// has the number `first`, and the others follow.
    ///
    /// A payload that does not apply gets its place too. Otherwise its author would wait for it
    /// forever.
    ///
    /// Takes only a part if the rows are large. Call it again until it has reached the last one.
    pub fn order<T: Tx>(
        &self,
        tx: &mut T,
        device: DeviceKey,
        first: u64,
        payloads: &[LogPayload],
    ) -> Result<Taken> {
        self.order_with_proof(tx, device, first, payloads, None, None)
    }

    /// Only on the home: order one or more verified, decrypted envelopes from `device`, signing
    /// an [`OrderBatch`] and trailing [`HomeCheckpoint`] atomically inside one transaction.
    ///
    /// Stops at `MAX_PORTION_ROW_BYTES` or immediately after an epoch-rotating governance entry
    /// so each `OrderBatch` stays within one encryption epoch. Call repeatedly until reaching the
    /// last payload number.
    ///
    /// `offered` is the key that the device has sent with its next removal. Without it, the removal
    /// has to wait. Otherwise the home could not order anything until the device comes back, and one
    /// that never gives anybody the key would stop the space.
    pub(crate) fn order_envelopes<T: Tx>(
        &self,
        tx: &mut T,
        home_secret: &DeviceSecret,
        device: DeviceKey,
        envelopes: &[(Envelope, Vec<LogPayload>)],
        offered: &BTreeMap<SpaceTag, EpochKey>,
    ) -> Result<Taken> {
        let mut meta = self.meta(tx)?;
        if meta.home != self.device || device == self.device {
            return Err(Error::Bug(
                "only the home orders changes, and only those of others".into(),
            ));
        }
        if envelopes.is_empty() {
            return Ok(Taken::UpTo(tx.seen()?.get(&device).copied().unwrap_or(0)));
        }
        let first = envelopes[0].0.number;
        let last_seen = tx.seen()?.get(&device).copied().unwrap_or(0);
        if first > last_seen + 1 {
            return Ok(Taken::Gap {
                next: last_seen + 1,
            });
        }
        let last_in_msg = envelopes
            .last()
            .map(|(e, _)| e.number + u64::from(e.count) - 1)
            .unwrap_or(0);
        if last_in_msg <= last_seen {
            return Ok(Taken::UpTo(last_seen));
        }

        let batch_epoch = meta.epoch;
        let epochs = tx.epochs()?;
        let batch_space_tag = epochs
            .get(&batch_epoch)
            .ok_or_else(|| Error::Bug(format!("missing epoch {batch_epoch} key on home")))?
            .space_tag;
        let before_hash = meta.log_hash;
        let first_log_number = meta.log_number + 1;

        let mut space_members = self.load_members(tx, &meta)?;
        let mut rows = Rows::new(self.schema, &*tx);
        let mut records = Records {
            origin: Origin::Others,
            ..Records::default()
        };
        let mut ordered_items = Vec::new();
        let mut batch_bytes = OrderBatch::EMPTY_LEN;
        let mut number = last_seen;
        let mut stop_batch = false;

        for (env, payloads) in envelopes {
            if env.epoch != batch_epoch {
                break;
            }
            let env_end = env.number + u64::from(env.count) - 1;
            if env_end <= number {
                continue;
            }
            // A batch has a limited size. What does not fit comes into the next one.
            batch_bytes += OrderedItem::len_with(env);
            if !ordered_items.is_empty() && batch_bytes > MAX_ORDER_BATCH_BYTES {
                break;
            }
            let start_idx = usize::try_from(number + 1 - env.number)
                .map_err(|_| Error::Bug("envelope start index overflow".into()))?;
            let mut taken_here = 0u32;
            for payload in &payloads[start_idx..] {
                if number > last_seen && rows.bytes() > MAX_PORTION_ROW_BYTES {
                    stop_batch = true;
                    break;
                }
                if let LogPayload::Governance(op) = payload
                    && let Ok(delta) = space_members.clone().apply_gov(device, number + 1, op)
                    && (delta.new_epoch).is_some_and(|(_, tag)| !offered.contains_key(&tag))
                {
                    stop_batch = true;
                    break;
                }
                number += 1;
                taken_here += 1;
                let entry = Entry {
                    device,
                    device_number: number,
                    payload: payload.clone(),
                };
                let entry_epoch = meta.epoch;
                let outcome = self.apply_entry(
                    &mut rows,
                    &mut space_members,
                    &mut meta,
                    &mut records,
                    offered,
                    &entry,
                )?;
                append(
                    &mut meta,
                    &mut records,
                    entry_epoch,
                    &entry,
                    outcome.as_deref().ok(),
                    None,
                );
                // Finish this OrderBatch immediately if a governance op rotated the epoch.
                if meta.epoch != batch_epoch {
                    stop_batch = true;
                    break;
                }
            }
            if taken_here > 0 {
                let item = OrderedItem::slice(env.clone(), start_idx as u32, taken_here)
                    .map_err(|err| Error::Bug(format!("invalid envelope slice: {err:?}")))?;
                ordered_items.push(item);
            }
            if stop_batch {
                break;
            }
        }

        if ordered_items.is_empty() {
            return Ok(if stop_batch {
                Taken::NoKey
            } else {
                Taken::UpTo(number)
            });
        }

        let state = state_after(&*tx, &meta, &records)?;
        let batch = OrderBatch::sign(
            home_secret,
            self.space,
            batch_space_tag,
            meta.term,
            first_log_number,
            before_hash,
            meta.log_hash,
            state,
            ordered_items,
        )
        .map_err(|err| Error::Bug(format!("failed to sign OrderBatch: {err}")))?;
        add_proof(&mut records.log, &batch);
        meta.checkpoint = batch.checkpoint();

        let difference = rows.difference();
        records.meta = Some(meta);
        tx.write(&difference, &records)?;
        Ok(Taken::UpTo(number))
    }

    pub(crate) fn order_with_proof<T: Tx>(
        &self,
        tx: &mut T,
        device: DeviceKey,
        first: u64,
        payloads: &[LogPayload],
        order_sig: Option<Vec<u8>>,
        checkpoint: Option<HomeCheckpoint>,
    ) -> Result<Taken> {
        let mut meta = self.meta(tx)?;
        if meta.home != self.device || device == self.device {
            return Err(Error::Bug(
                "only the home orders changes, and only those of others".into(),
            ));
        }
        let last = tx.seen()?.get(&device).copied().unwrap_or(0);
        let Some(new) = after(last, first, payloads) else {
            return Ok(Taken::Gap { next: last + 1 });
        };
        if new.is_empty() {
            return Ok(Taken::UpTo(last));
        }
        let mut space_members = self.load_members(tx, &meta)?;
        let mut rows = Rows::new(self.schema, &*tx);
        let mut records = Records {
            origin: Origin::Others,
            ..Records::default()
        };
        let mut number = last;
        for payload in new {
            if number > last && rows.bytes() > MAX_PORTION_ROW_BYTES {
                break;
            }
            number += 1;
            let entry = Entry {
                device,
                device_number: number,
                payload: payload.clone(),
            };
            let entry_epoch = meta.epoch;
            let outcome = self.apply_entry(
                &mut rows,
                &mut space_members,
                &mut meta,
                &mut records,
                &BTreeMap::new(),
                &entry,
            )?;
            append(
                &mut meta,
                &mut records,
                entry_epoch,
                &entry,
                outcome.as_deref().ok(),
                order_sig.clone(),
            );
        }
        if let Some(cp) = checkpoint {
            meta.checkpoint = Some(cp);
        }
        let difference = rows.difference();
        records.meta = Some(meta);
        tx.write(&difference, &records)?;
        Ok(Taken::UpTo(number))
    }

    /// Take entries of the log. The first of them has the number `first`, and the others follow.
    ///
    /// The home needs this only if it has returned to an older copy of its files. Then others still
    /// have the entries that it has lost.
    ///
    /// Takes only a part of many entries, so that the user can make a change in between. Call it
    /// again until it has reached the last one.
    pub fn receive<T: Tx>(&self, tx: &mut T, first: u64, entries: &[Entry]) -> Result<Taken> {
        self.receive_inner(tx, first, entries, &[])
    }

    /// Take the entries of several batches, which follow each other and whose signatures the caller
    /// has checked. `entries` are those of all of them.
    ///
    /// Each batch is stored once, with the first of its entries that is new.
    pub(crate) fn receive_batches<T: Tx>(
        &self,
        tx: &mut T,
        batches: &[&OrderBatch],
        entries: &[Entry],
    ) -> Result<Taken> {
        let first = batches.first().map_or(1, |batch| batch.first_number);
        self.receive_inner(tx, first, entries, batches)
    }

    fn receive_inner<T: Tx>(
        &self,
        tx: &mut T,
        first: u64,
        entries: &[Entry],
        batches: &[&OrderBatch],
    ) -> Result<Taken> {
        let mut meta = self.meta(tx)?;
        let Some(new) = after(meta.log_number, first, entries) else {
            let next = meta.log_number + 1;
            return Ok(Taken::Gap { next });
        };
        if new.is_empty() {
            return Ok(Taken::UpTo(meta.log_number));
        }

        let ends_after = |batch: &&OrderBatch, number| batch.last_number() > Some(number);
        let known = meta.log_number;
        let mut batches = (batches.iter().copied())
            .skip_while(|batch| !ends_after(batch, known))
            .peekable();
        // Where the batch of the next entry is stored, if an earlier portion has begun it.
        let mut head = match batches.peek() {
            Some(batch) if batch.first_number <= known => self.stored_batch(tx, batch, known)?,
            _ => None,
        };

        let epoch_before = meta.epoch;
        let new_keys = tx.new_keys()?;
        let mut seen = tx.seen()?;
        let mut outbox = VecDeque::from(tx.outbox()?);
        let mut space_members = self.load_members(tx, &meta)?;
        let new = &new[..new.len().min(MIN_PORTION.max(outbox.len()))];

        let mut rows = Rows::new(self.schema, &*tx);
        for own in outbox.iter().rev() {
            if let OutboxState::Applied(effect) = &own.state {
                rows.replace(&undone(effect))?;
            }
        }
        // Only confirmed changes are left in `rows` now.
        let own_bytes = rows.bytes();
        let mut records = Records {
            origin: Origin::Others,
            ..Records::default()
        };
        for (taken, entry) in new.iter().enumerate() {
            if taken > 0 && rows.bytes() - own_bytes > MAX_PORTION_ROW_BYTES {
                break;
            }
            self.check_number(&mut meta, &seen, &mut outbox, entry)?;
            if entry.device == self.device && meta.home != self.device {
                (records.outbox).insert(entry.device_number, OutboxWrite::Remove);
            }
            seen.insert(entry.device, entry.device_number);
            let entry_epoch = meta.epoch;
            let outcome = self.apply_entry(
                &mut rows,
                &mut space_members,
                &mut meta,
                &mut records,
                &new_keys,
                entry,
            )?;
            let number = meta.log_number + 1;
            while batches
                .next_if(|batch| !ends_after(batch, number - 1))
                .is_some()
            {
                head = None;
            }
            let order_sig = batches.peek().map(|batch| match head {
                Some(head) => encode_batch_ref(head),
                None => {
                    head = Some(number);
                    encode_batch_head(batch)
                }
            });
            append(
                &mut meta,
                &mut records,
                entry_epoch,
                entry,
                outcome.as_deref().ok(),
                order_sig,
            );
            if entry.device == self.device
                && let Err(reason) = outcome
            {
                records.refused.insert(entry.device_number, reason);
            }
            if let Some(batch) = batches.peek()
                && batch.last_number() == Some(number)
            {
                meta.checkpoint = batch.checkpoint();
            }
        }
        let waiting_removals: Vec<_> = (outbox.iter())
            .filter_map(|own| match &own.payload {
                LogPayload::Governance(op) => op.op.new_tag(),
                LogPayload::Data(_) => None,
            })
            .collect();
        for own in outbox {
            let state = match &own.payload {
                LogPayload::Data(change) => {
                    if !space_members.can_write(self.device) {
                        OutboxState::Blocked
                    } else {
                        match self.apply(&mut rows, change)? {
                            Outcome::Applied(effect) => OutboxState::Applied(effect),
                            // Only the log decides, and the change may apply again by then. So it stays.
                            Outcome::DoesNotApply(_) => OutboxState::Blocked,
                        }
                    }
                }
                LogPayload::Governance(_) => OutboxState::Applied(Vec::new()),
            };
            if state != own.state {
                let write = OutboxWrite::SetState(state);
                records.outbox.insert(own.number, write);
            }
        }
        if epoch_before != meta.epoch {
            // A mailbox has brought the others, and their epochs cannot begin anymore.
            let gone = new_keys
                .keys()
                .filter(|tag| !waiting_removals.contains(tag));
            (records.new_keys).extend(gone.map(|&tag| (tag, None)));
        }
        let carried = tx.carried()?;
        if !carried.is_empty() {
            records.carried = outdated(&carried, &seen, epoch_before != meta.epoch);
        }
        let difference = rows.difference();
        let number = meta.log_number;
        records.meta = Some(meta);
        tx.write(&difference, &records)?;
        Ok(Taken::UpTo(number))
    }

    /// The entry that `batch` is stored with, if the entry `number` belongs to it.
    fn stored_batch<T: Tx>(&self, tx: &T, batch: &OrderBatch, number: u64) -> Result<Option<u64>> {
        let entry = tx
            .log(number, crate::tx::Limit::count(1))?
            .into_iter()
            .next();
        let proof = entry.and_then(|entry| entry.order_sig);
        Ok(match proof.map(|bytes| decode_order_sig(&bytes)) {
            Some(Ok(OrderSigRecord::Batch(stored)))
                if stored.first_number == batch.first_number
                    && stored.last_number() == batch.last_number() =>
            {
                Some(number)
            }
            Some(Ok(OrderSigRecord::Ref(head))) if head >= batch.first_number => Some(head),
            _ => None,
        })
    }

    /// The state of the space, if it still takes changes.
    pub(crate) fn meta<T: Tx>(&self, tx: &T) -> Result<Meta> {
        let meta = (tx.meta()?)
            .ok_or_else(|| Error::Bug(format!("space {} does not exist", self.space)))?;
        match meta.stopped {
            Some(stop) => Err(Error::Stop(stop)),
            None => Ok(meta),
        }
    }

    /// Take no more changes from now on, also after a restart. The space can still be read.
    pub fn stop<T: Tx>(&self, tx: &mut T, stop: Stop) -> Result<()> {
        let mut meta = self.meta(tx)?;
        meta.stopped = Some(stop);
        let records = Records {
            meta: Some(meta),
            ..Records::default()
        };
        tx.write(&[], &records)
    }

    pub(crate) fn load_members<T: Tx>(&self, tx: &T, meta: &Meta) -> Result<SpaceMembers> {
        Ok(SpaceMembers::new(
            self.space,
            meta.home,
            meta.epoch,
            tx.members()?,
            tx.devices()?,
        )
        .with_server(meta.server.clone()))
    }

    /// The members as they will be once the home has taken the own decisions that still wait for
    /// it. On the home, these are the members as they are.
    ///
    /// The next own decision has to continue these, or two removals in a row would claim the same
    /// epoch, and the second one would not apply.
    pub(crate) fn expected_members<T: Tx>(&self, tx: &T, meta: &Meta) -> Result<SpaceMembers> {
        let mut members = self.load_members(tx, meta)?;
        for own in tx.outbox()? {
            if let LogPayload::Governance(op) = &own.payload {
                // If it does not apply here, it will not apply on the home either.
                let _ = members.apply_gov(self.device, own.number, op);
            }
        }
        Ok(members)
    }

    /// Deterministically evaluate a log entry (Data or Governance) at its place in the log.
    ///
    /// `new_keys` are keys whose epochs may begin here.
    fn apply_entry<T: Tx>(
        &self,
        rows: &mut Rows<'_, T>,
        space_members: &mut SpaceMembers,
        meta: &mut Meta,
        records: &mut Records,
        new_keys: &BTreeMap<SpaceTag, EpochKey>,
        entry: &Entry,
    ) -> Result<std::result::Result<Vec<RowChange>, Option<Refusal>>> {
        match &entry.payload {
            LogPayload::Data(change) => {
                let refused = |reason| Some(Refusal::new(self.schema, change, reason));
                if !space_members.can_write(entry.device) {
                    return Ok(Err(refused(Reason::NotAllowed)));
                }
                Ok(match self.apply(rows, change)? {
                    Outcome::Applied(effect) => Ok(effect),
                    Outcome::DoesNotApply(reason) => Err(refused(reason)),
                })
            }
            LogPayload::Governance(op) => {
                let known = op.op.new_tag().and_then(|tag| new_keys.get_key_value(&tag));
                if let Some((&tag, _)) = known {
                    // It waits no longer, whatever becomes of the removal.
                    records.new_keys.insert(tag, None);
                }
                match space_members.apply_gov(entry.device, entry.device_number, op) {
                    Ok(delta) => {
                        apply_gov_delta(meta, records, delta, known.map(|(_, key)| key.clone()));
                        Ok(Ok(Vec::new()))
                    }
                    Err(_) => Ok(Err(None)),
                }
            }
        }
    }

    /// Check that an entry continues the changes of its author. An own one leaves `outbox`.
    fn check_number(
        &self,
        meta: &mut Meta,
        seen: &BTreeMap<DeviceKey, u64>,
        outbox: &mut VecDeque<OutboxEntry>,
        entry: &Entry,
    ) -> Result<()> {
        let device = entry.device;
        let number = entry.device_number;
        let twice = Err(Error::Stop(Stop::NumberUsedTwice { device, number }));
        let next = seen.get(&device).copied().unwrap_or(0) + 1;
        if number < next {
            return twice;
        }
        if number > next {
            let number = next;
            return Err(Error::Stop(Stop::NumberMissing { device, number }));
        }
        if device != self.device {
            return Ok(());
        }
        if meta.home == self.device {
            // It has no outbox. All its changes are in the log, so it has lost this one.
            meta.next_number = number + 1;
            return Ok(());
        }
        if number >= meta.next_number {
            // This copy of the device has never given it out, so there was another one.
            return twice;
        }
        match outbox.pop_front() {
            Some(own) if own.number == number && own.payload == entry.payload => Ok(()),
            Some(own) if own.number == number => twice,
            _ => Err(Error::Bug(format!(
                "the own change {number} is neither in the outbox nor in the log"
            ))),
        }
    }

    /// Apply a change if it stays within its space.
    ///
    /// The space is part of every key, so the rows of others would not be protected otherwise. All
    /// devices see this the same way, so it is a result like any other.
    fn apply<T: Tx>(&self, rows: &mut Rows<'_, T>, change: &Change) -> Result<Outcome> {
        let space = Value::UInt64(self.space);
        let other = (change.steps().iter()).position(|step| step.key.0.first() != Some(&space));
        match other {
            Some(step) => Ok(Outcome::DoesNotApply(Reason::OtherSpace { step })),
            None => apply_change(rows, change),
        }
    }
}

/// `key` is the one of the new epoch, if this device has it already.
fn apply_gov_delta(
    meta: &mut Meta,
    records: &mut Records,
    delta: crate::governance::GovDelta,
    key: Option<EpochKey>,
) {
    for (person, role) in delta.members {
        records.members.insert(person, role);
    }
    for (device, rec) in delta.devices {
        records.devices.insert(device, rec);
    }
    if delta.space_name.is_some() {
        meta.name = delta.space_name;
    }
    if let Some(server) = delta.server {
        meta.server = server;
    }
    if let Some((epoch, space_tag)) = delta.new_epoch {
        meta.epoch = epoch;
        meta.epoch_tag = space_tag;
        if let Some(key) = key {
            let record = EpochRecord {
                epoch,
                key,
                space_tag,
            };
            records.epochs.insert(epoch, record);
        }
    }
}

/// Whatever of `items` comes after the number `last`, or `None` if something is missing in between.
/// The first of `items` has the number `first`.
fn after<T>(last: u64, first: u64, items: &[T]) -> Option<&[T]> {
    let known = (last + 1).checked_sub(first)?;
    let known = usize::try_from(known).unwrap_or(usize::MAX);
    Some(&items[known.min(items.len())..])
}

/// What the home signs: the state once `meta` and `records` are saved.
fn state_after<T: Tx>(tx: &T, meta: &Meta, records: &Records) -> Result<Hash> {
    let mut members = tx.members()?;
    for (&person, role) in &records.members {
        match role {
            Some(role) => members.insert(person, *role),
            None => members.remove(&person),
        };
    }
    let mut devices = tx.devices()?;
    devices.extend(records.devices.clone());
    let mut seen = tx.seen()?;
    seen.extend(&records.seen);
    let state = SpaceState {
        epoch: meta.epoch,
        epoch_tag: meta.epoch_tag,
        name: meta.name.as_ref(),
        server: meta.server.as_ref(),
        members: &members,
        devices: &devices,
        seen: &seen,
        rows: meta.row_hash(),
    };
    Ok(state.hash())
}

/// Store `batch` with its first entry, and with the others where to find it.
fn add_proof(entries: &mut [LogEntry], batch: &OrderBatch) {
    for (position, entry) in entries.iter_mut().enumerate() {
        entry.order_sig = Some(match position {
            0 => encode_batch_head(batch),
            _ => encode_batch_ref(batch.first_number),
        });
    }
}

/// Add an entry to the end of the log.
fn append(
    meta: &mut Meta,
    records: &mut Records,
    entry_epoch: u64,
    entry: &Entry,
    // `None` if it did not apply.
    effect: Option<&[RowChange]>,
    order_sig: Option<Vec<u8>>,
) {
    meta.log_number += 1;
    meta.log_hash = after_entry(
        meta.log_hash,
        meta.term,
        entry_epoch,
        entry.device,
        entry.device_number,
        &entry.payload.encode(),
    );
    if let Some(effect) = effect.filter(|effect| !effect.is_empty()) {
        meta.row_lthash.change(effect);
    }
    records.log.push(LogEntry {
        number: meta.log_number,
        term: meta.term,
        epoch: entry_epoch,
        device: entry.device,
        device_number: entry.device_number,
        payload: entry.payload.clone(),
        applied: effect.is_some(),
        hash: meta.log_hash,
        order_sig,
    });
    records.seen.insert(entry.device, entry.device_number);
}

/// The opposite of what a change did.
fn undone(effect: &[RowChange]) -> Vec<RowChange> {
    (effect.iter())
        .map(|change| RowChange {
            table: change.table,
            key: change.key.clone(),
            old: change.new.clone(),
            new: change.old.clone(),
        })
        .collect()
}
