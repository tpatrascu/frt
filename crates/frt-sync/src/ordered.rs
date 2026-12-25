//! Changes in an order that all devices agree on.
//!
//! One device of a space, its home, decides the order. Every device applies the log in that order.
//! Its own changes that are not in the log yet wait in the outbox, and it shows them on top.
//!
//! Each function here is one transaction. If it fails, nothing has happened.

use std::collections::{BTreeMap, VecDeque};

use crate::apply::{Outcome, Reason, apply_change};
use crate::change::Change;
use crate::errors::{Error, Result, Stop};
use crate::hash::{RowSum, after_entry};
use crate::rows::Rows;
use crate::schema::Schema;
use crate::tx::{
    DeviceId, Hash, LogEntry, Meta, OutboxEntry, OutboxState, OutboxWrite, Records, RowChange, Tx,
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

/// One device and one space.
#[derive(Debug, Clone, Copy)]
pub struct Member<'a> {
    pub schema: &'a Schema,
    pub space: u64,
    pub device: DeviceId,
}

/// A change with its author, as the home has put it into the order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub device: DeviceId,
    /// The number that the device gave the change.
    pub device_number: u64,
    pub change: Change,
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

/// What happened to numbered changes or entries of another device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// Everything up to this number is saved now, or was before.
    UpTo(u64),
    /// Something is missing in between, so nothing was taken. This number should come next.
    Gap { next: u64 },
}

impl Member<'_> {
    /// Begin a space, or join one that is empty so far.
    pub fn create<T: Tx>(&self, tx: &mut T, home: DeviceId) -> Result<()> {
        if tx.meta()?.is_some() {
            return Err(Error::Bug(format!("space {} exists", self.space)));
        }
        let meta = Meta {
            home,
            next_number: 1,
            log_number: 0,
            log_hash: Hash::default(),
            row_hash: Hash::default(),
            stopped: None,
        };
        let records = Records {
            meta: Some(meta),
            ..Records::default()
        };
        tx.write(&[], &records)
    }

    /// Make a change on this device.
    ///
    /// One that does not apply is refused here. It gets no number, and nothing remains of it.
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
        let outcome = self.apply(&mut Rows::new(self.schema, tx), change)?;
        let effect = match &outcome {
            Outcome::Applied(effect) => effect.clone(),
            Outcome::DoesNotApply(reason) => return Ok(Err(*reason)),
        };
        let mut records = Records::default();
        let number = meta.next_number;
        meta.next_number += 1;
        if meta.home == self.device {
            let entry = Entry {
                device: self.device,
                device_number: number,
                change: change.clone(),
            };
            append(&mut meta, &mut records, &entry, &outcome);
        } else {
            let state = OutboxState::Applied(effect.clone());
            let write = OutboxWrite::Add(change.clone(), state);
            records.outbox.insert(number, write);
        }
        records.meta = Some(meta.clone());
        Ok(Ok(Computed {
            effect,
            records,
            meta,
        }))
    }

    /// Only on the home: put changes of another device at the end of the log. The first of them has
    /// the number `first`, and the others follow.
    ///
    /// A change that does not apply gets its place too. Otherwise its author would wait for it
    /// forever.
    ///
    /// Takes only a part if the rows are large. Call it again until it has reached the last one.
    pub fn order<T: Tx>(
        &self,
        tx: &mut T,
        device: DeviceId,
        first: u64,
        changes: &[Change],
    ) -> Result<Taken> {
        let mut meta = self.meta(tx)?;
        if meta.home != self.device || device == self.device {
            return Err(Error::Bug(
                "only the home orders changes, and only those of others".into(),
            ));
        }
        let last = tx.seen()?.get(&device).copied().unwrap_or(0);
        let Some(new) = after(last, first, changes) else {
            return Ok(Taken::Gap { next: last + 1 });
        };
        if new.is_empty() {
            return Ok(Taken::UpTo(last));
        }
        let mut rows = Rows::new(self.schema, &*tx);
        let mut records = Records::default();
        let mut number = last;
        for change in new {
            if number > last && rows.bytes() > MAX_PORTION_ROW_BYTES {
                break;
            }
            number += 1;
            let outcome = self.apply(&mut rows, change)?;
            let entry = Entry {
                device,
                device_number: number,
                change: change.clone(),
            };
            append(&mut meta, &mut records, &entry, &outcome);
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
        let mut meta = self.meta(tx)?;
        let Some(new) = after(meta.log_number, first, entries) else {
            let next = meta.log_number + 1;
            return Ok(Taken::Gap { next });
        };
        if new.is_empty() {
            return Ok(Taken::UpTo(meta.log_number));
        }
        let mut seen = tx.seen()?;
        let mut outbox = VecDeque::from(tx.outbox()?);
        let new = &new[..new.len().min(MIN_PORTION.max(outbox.len()))];

        let mut rows = Rows::new(self.schema, &*tx);
        for own in outbox.iter().rev() {
            if let OutboxState::Applied(effect) = &own.state {
                rows.replace(&undone(effect))?;
            }
        }
        // Only confirmed changes are left in `rows` now.
        let own_bytes = rows.bytes();
        let mut records = Records::default();
        for (taken, entry) in new.iter().enumerate() {
            if taken > 0 && rows.bytes() - own_bytes > MAX_PORTION_ROW_BYTES {
                break;
            }
            self.check_number(&mut meta, &seen, &mut outbox, entry)?;
            if entry.device == self.device && meta.home != self.device {
                (records.outbox).insert(entry.device_number, OutboxWrite::Remove);
            }
            seen.insert(entry.device, entry.device_number);
            let outcome = self.apply(&mut rows, &entry.change)?;
            append(&mut meta, &mut records, entry, &outcome);
        }
        for own in outbox {
            let state = match self.apply(&mut rows, &own.change)? {
                Outcome::Applied(effect) => OutboxState::Applied(effect),
                // Only the log decides, and the change may apply again by then. So it stays.
                Outcome::DoesNotApply(_) => OutboxState::Blocked,
            };
            if state != own.state {
                let write = OutboxWrite::SetState(state);
                records.outbox.insert(own.number, write);
            }
        }
        let difference = rows.difference();
        let number = meta.log_number;
        records.meta = Some(meta);
        tx.write(&difference, &records)?;
        Ok(Taken::UpTo(number))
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

    /// Check that an entry continues the changes of its author. An own one leaves `outbox`.
    fn check_number(
        &self,
        meta: &mut Meta,
        seen: &BTreeMap<DeviceId, u64>,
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
            Some(own) if own.number == number && own.change == entry.change => Ok(()),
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

/// Whatever of `items` comes after the number `last`, or `None` if something is missing in between.
/// The first of `items` has the number `first`.
fn after<T>(last: u64, first: u64, items: &[T]) -> Option<&[T]> {
    let known = (last + 1).checked_sub(first)?;
    let known = usize::try_from(known).unwrap_or(usize::MAX);
    Some(&items[known.min(items.len())..])
}

/// Add an entry to the end of the log.
fn append(meta: &mut Meta, records: &mut Records, entry: &Entry, outcome: &Outcome) {
    meta.log_number += 1;
    meta.log_hash = after_entry(
        meta.log_hash,
        entry.device,
        entry.device_number,
        &entry.change.encode(),
    );
    if let Outcome::Applied(effect) = outcome {
        let mut sum = RowSum(meta.row_hash);
        sum.change(effect);
        meta.row_hash = sum.0;
    }
    records.log.push(LogEntry {
        number: meta.log_number,
        device: entry.device,
        device_number: entry.device_number,
        change: entry.change.clone(),
        applied: matches!(outcome, Outcome::Applied(_)),
        hash: meta.log_hash,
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
