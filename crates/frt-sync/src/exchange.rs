//! How the devices of a space get the same log.
//!
//! There is one rule: each device says what it has, and gets what it lacks. It says so when it meets
//! another one, and after everything that it has saved. This is also the only acknowledgement, so a
//! lost message does no harm: whoever lacks something says so the next time.
//!
//! Nothing here remembers what was sent. A repeated message is recognised by its numbers, and
//! changes nothing.
//!
//! **It comes to rest.** Only saving something new makes a device speak without being asked. An
//! answer to a [`Have`] is sent only if one of the two lacks something.

use std::collections::BTreeSet;

use crate::apply::Outcome;
use crate::change::Change;
use crate::errors::{Error, Result, Stop};
use crate::hash::after_entry;
use crate::message::{Changes, Entries, Have, MESSAGE_LIMIT, Message};
use crate::ordered::{Entry, Member, Taken};
use crate::tx::{DeviceId, Hash, Limit, Meta, Tx};

/// A message and the device that it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub to: DeviceId,
    pub message: Message,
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
    partners: BTreeSet<DeviceId>,
    /// Only on the home: somebody has the log up to this number, so it has lost entries.
    lost_up_to: u64,
}

impl<'a> Session<'a> {
    pub fn new(member: Member<'a>) -> Self {
        Self {
            member,
            partners: BTreeSet::new(),
            lost_up_to: 0,
        }
    }

    /// A device can be reached now. Also after the connection was interrupted for a moment, since
    /// messages may be lost.
    pub fn connect<T: Tx>(&mut self, tx: &T, partner: DeviceId) -> Result<Vec<Outgoing>> {
        let have = self.have(tx)?;
        self.partners.insert(partner);
        Ok(vec![Outgoing {
            to: partner,
            message: have,
        }])
    }

    pub fn disconnect(&mut self, partner: DeviceId) {
        self.partners.remove(&partner);
    }

    /// Make a change on this device, see [`Member::local`].
    ///
    /// While the home fetches entries that it has lost, it fails with [`Error::Device`]. The next
    /// number may be used already.
    pub fn local<T: Tx>(
        &mut self,
        tx: &mut T,
        change: &Change,
    ) -> Result<(Outcome, Vec<Outgoing>)> {
        let meta = self.member.meta(tx)?;
        if self.has_lost_entries(&meta) {
            return Err(Error::Device(format!(
                "the home first fetches the entries up to {}, which it has lost",
                self.lost_up_to
            )));
        }
        let outcome = self.member.local(tx, change)?;
        let messages = match outcome {
            Outcome::DoesNotApply(_) => vec![],
            Outcome::Applied(_) if meta.home == self.member.device => self.tell_all(tx)?,
            // Nobody else can do anything with it.
            Outcome::Applied(_) if self.partners.contains(&meta.home) => {
                self.tell(tx, meta.home)?
            }
            Outcome::Applied(_) => vec![],
        };
        Ok((outcome, messages))
    }

    /// Take a message of another device. Returns the answers and what others should know now.
    pub fn handle<T: Tx>(
        &mut self,
        tx: &mut T,
        from: DeviceId,
        message: &Message,
    ) -> Result<Vec<Outgoing>> {
        let meta = self.member.meta(tx)?;
        if message.space() != self.member.space {
            return Ok(vec![]);
        }
        let result = match message {
            Message::Have(have) => self.on_have(tx, &meta, from, have),
            Message::Changes(changes) => self.on_changes(tx, &meta, from, changes),
            Message::Entries(entries) => self.on_entries(tx, &meta, from, entries),
        };
        if let Err(Error::Stop(stop)) = result {
            self.member.stop(tx, stop)?;
        }
        result
    }

    fn has_lost_entries(&self, meta: &Meta) -> bool {
        meta.log_number < self.lost_up_to
    }

    fn on_have<T: Tx>(
        &mut self,
        tx: &T,
        meta: &Meta,
        from: DeviceId,
        have: &Have,
    ) -> Result<Vec<Outgoing>> {
        let me = self.member.device;
        // Only the longer log contains the hash of both. If ours is shorter, the other one compares.
        let number = have.log_number;
        if number <= meta.log_number && hash_at(tx, meta, number)? != Some(have.log_hash) {
            return Err(Error::Stop(Stop::HistoriesDiffer { number }));
        }
        if number == meta.log_number && have.row_hash != meta.row_hash {
            return Err(Error::Stop(Stop::RowsDiffer { number }));
        }
        let ours_there = have.seen.get(&me).copied().unwrap_or(0);
        if meta.home == me {
            self.lost_up_to = self.lost_up_to.max(number);
        } else if ours_there >= meta.next_number {
            let number = ours_there;
            return Err(Error::Stop(Stop::NumberUsedTwice { device: me, number }));
        }

        let mut answers = Vec::new();
        if number < meta.log_number {
            // Nothing else, even if something is missing here. The other one says what it has when it
            // has saved the entries. A `Have` could overtake them, and it would answer that it still
            // lacks them, again and again.
            let to = from;
            let message = self.entries(tx, have)?;
            return Ok(vec![Outgoing { to, message }]);
        }
        if from == meta.home {
            answers.extend(self.changes(tx, meta, ours_there)?);
        }
        let last_change = have.seen.get(&from).copied().unwrap_or(0);
        let lacks_changes = meta.home == me
            && !self.has_lost_entries(meta)
            && last_change > tx.seen()?.get(&from).copied().unwrap_or(0);
        if number > meta.log_number || lacks_changes {
            answers.push(self.have(tx)?);
        }
        let messages = answers.into_iter();
        Ok(messages
            .map(|message| Outgoing { to: from, message })
            .collect())
    }

    fn on_changes<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        from: DeviceId,
        changes: &Changes,
    ) -> Result<Vec<Outgoing>> {
        let me = self.member.device;
        // Without the lost entries, it could give their numbers to others. When it has them, it
        // tells everybody, and gets the changes again.
        if meta.home != me || changes.device == me || self.has_lost_entries(meta) {
            return Ok(vec![]);
        }
        let taken = (self.member).order(tx, changes.device, changes.first, &changes.changes)?;
        self.after(tx, meta, from, taken)
    }

    fn on_entries<T: Tx>(
        &mut self,
        tx: &mut T,
        meta: &Meta,
        from: DeviceId,
        entries: &Entries,
    ) -> Result<Vec<Outgoing>> {
        let first = entries.first;
        if first > meta.log_number + 1 {
            return self.tell(tx, from);
        }
        // The part that we have too must be the same, or the rest continues another history.
        let known = usize::try_from(meta.log_number + 1 - first).unwrap_or(usize::MAX);
        let known = &entries.entries[..known.min(entries.entries.len())];
        let hash = known.iter().fold(entries.before, |hash, entry| {
            let change = entry.change.encode();
            after_entry(hash, entry.device, entry.device_number, &change)
        });
        let number = first - 1 + known.len() as u64;
        if hash_at(tx, meta, number)? != Some(hash) {
            return Err(Error::Stop(Stop::HistoriesDiffer { number }));
        }
        let last = first - 1 + entries.entries.len() as u64;
        let mut taken = self.member.receive(tx, first, &entries.entries)?;
        while let Taken::UpTo(number) = taken
            && number < last
        {
            taken = self.member.receive(tx, first, &entries.entries)?;
        }
        self.after(tx, meta, from, taken)
    }

    /// What to say after taking something. `meta` is from before.
    fn after<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        from: DeviceId,
        taken: Taken,
    ) -> Result<Vec<Outgoing>> {
        match taken {
            Taken::Gap { .. } => self.tell(tx, from),
            // Nothing was new, so everybody knows it already.
            Taken::UpTo(_) if self.member.meta(tx)?.log_number == meta.log_number => Ok(vec![]),
            Taken::UpTo(_) => self.tell_all(tx),
        }
    }

    fn tell<T: Tx>(&self, tx: &T, to: DeviceId) -> Result<Vec<Outgoing>> {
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

    fn have<T: Tx>(&self, tx: &T) -> Result<Message> {
        let meta = self.member.meta(tx)?;
        let mut seen = tx.seen()?;
        if meta.next_number > 1 {
            seen.insert(self.member.device, meta.next_number - 1);
        }
        Ok(Message::Have(Have {
            space: self.member.space,
            log_number: meta.log_number,
            log_hash: meta.log_hash,
            row_hash: meta.row_hash,
            seen,
        }))
    }

    /// The entries that follow what the other one has.
    fn entries<T: Tx>(&self, tx: &T, have: &Have) -> Result<Message> {
        let first = have.log_number + 1;
        let entries = tx.log(first, MESSAGE_LIMIT)?.into_iter();
        Ok(Message::Entries(Entries {
            space: self.member.space,
            first,
            before: have.log_hash,
            entries: entries
                .map(|entry| Entry {
                    device: entry.device,
                    device_number: entry.device_number,
                    change: entry.change,
                })
                .collect(),
        }))
    }

    /// The own changes after the number `last`, which the home has already.
    fn changes<T: Tx>(&self, tx: &T, meta: &Meta, last: u64) -> Result<Option<Message>> {
        let device = self.member.device;
        let first = last + 1;
        if first == meta.next_number {
            return Ok(None);
        }
        let mut changes = Vec::new();
        let mut bytes = 0;
        for own in tx.outbox()? {
            if own.number < first {
                continue;
            }
            if own.number != first + changes.len() as u64 {
                // Our log has the change, but the home has never seen it.
                let number = first;
                return Err(Error::Stop(Stop::NumberMissing { device, number }));
            }
            let len = own.change.encoded_len();
            if !MESSAGE_LIMIT.fits(changes.len(), bytes, len) {
                break;
            }
            bytes += len;
            changes.push(own.change);
        }
        if changes.is_empty() {
            let number = first;
            return Err(Error::Stop(Stop::NumberMissing { device, number }));
        }
        Ok(Some(Message::Changes(Changes {
            space: self.member.space,
            device,
            first,
            changes,
        })))
    }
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
