//! Changes of others that are not in the log yet.
//!
//! Only the home gives a change its place in the log. If its author cannot reach the home, somebody
//! else may meet both, perhaps one after the other. So every device keeps what it gets from others,
//! as the author has signed and encrypted it, until the log has it. Nobody can change anything on the
//! way, and it does not matter for the home who brings it.
//!
//! What is kept follows the last change of its author that is in the log, without a gap. So a single
//! number says all that a device has of an author, see [`Have::seen`](crate::message::Have::seen).

use std::collections::BTreeMap;

use crate::crypto::DeviceKey;
use crate::envelope::{Envelope, MAX_ENVELOPE_BODY_BYTES};
use crate::errors::{Error, Result};
use crate::message::MESSAGE_LIMIT;
use crate::tx::{Carried, Tx};

/// The most that is kept in one space.
pub const MAX_CARRIED_BYTES: u64 = 64 * 1024 * 1024;
/// The most that is kept of one author, so that nobody uses up the share of all others.
pub const MAX_CARRIED_OF_AUTHOR: u64 = 16 * 1024 * 1024;
/// The most envelopes of one message. With more, it would exceed what each device may send at once.
pub(crate) const MAX_ENVELOPES: usize = 32;
/// Longer than any envelope.
const LONGEST: u64 = MAX_ENVELOPE_BODY_BYTES as u64 + 1024;

/// What is kept of each author, by the number of the first change of each envelope.
pub(crate) type AllCarried = BTreeMap<(DeviceKey, u64), Carried>;

/// The last number of each author that this device has, in the log or behind it.
pub(crate) fn last_numbers(
    mut seen: BTreeMap<DeviceKey, u64>,
    carried: &AllCarried,
) -> BTreeMap<DeviceKey, u64> {
    for (&(author, _), envelope) in carried {
        let last = seen.entry(author).or_default();
        *last = envelope.last.max(*last);
    }
    seen
}

/// How much is kept already.
pub(crate) struct Room {
    authors: BTreeMap<DeviceKey, u64>,
    all: u64,
}

impl Room {
    pub fn new(carried: &AllCarried) -> Self {
        let mut room = Self {
            authors: BTreeMap::new(),
            all: 0,
        };
        for (&(author, _), envelope) in carried {
            room.take(author, envelope.bytes);
        }
        room
    }

    /// Whether any envelope of this author fits. This does not depend on its length, so that nobody
    /// asks for one that is then too long.
    pub fn has_some_for(&self, author: DeviceKey) -> bool {
        let of_author = self.authors.get(&author).copied().unwrap_or(0);
        of_author + LONGEST <= MAX_CARRIED_OF_AUTHOR && self.all + LONGEST <= MAX_CARRIED_BYTES
    }

    pub fn take(&mut self, author: DeviceKey, bytes: u64) {
        *self.authors.entry(author).or_default() += bytes;
        self.all += bytes;
    }
}

/// Add what somebody lacks who has these numbers, as much as fits into the message. Whoever gets a
/// part says again what it has.
pub(crate) fn add_lacking<T: Tx>(
    tx: &T,
    carried: &AllCarried,
    theirs: &BTreeMap<DeviceKey, u64>,
    is_wanted: impl Fn(DeviceKey) -> bool,
    envelopes: &mut Vec<Envelope>,
) -> Result<()> {
    let mut count: usize = envelopes.iter().map(|e| e.count as usize).sum();
    let mut bytes: usize = envelopes.iter().map(Envelope::encoded_len).sum();
    let mut full = None;
    let mut last: BTreeMap<DeviceKey, u64> = BTreeMap::new();
    for (&(author, number), about) in carried {
        let last = (last.entry(author)).or_insert(theirs.get(&author).copied().unwrap_or(0));
        // What follows something that does not fit is useless without it.
        if about.last <= *last || full == Some(author) || !is_wanted(author) {
            continue;
        }
        let changes = usize::try_from(about.last - number + 1).unwrap_or(usize::MAX);
        let length = usize::try_from(about.bytes).unwrap_or(usize::MAX);
        let fits = count.saturating_add(changes) <= MESSAGE_LIMIT.count
            && (envelopes.is_empty() || bytes.saturating_add(length) <= MESSAGE_LIMIT.bytes);
        // With a gap, something of this author has just come into the log of the other one only.
        if envelopes.len() == MAX_ENVELOPES || !fits || number > *last + 1 {
            full = Some(author);
            continue;
        }
        let envelope = (tx.carried_envelope(author, number)?)
            .ok_or_else(|| Error::Bug(format!("the envelope {number} of {author:?} is missing")))?;
        envelopes.push(envelope);
        count += changes;
        bytes += length;
        *last = about.last;
    }
    Ok(())
}

/// What is no longer needed: the log has it, or its epoch is over. The home refuses an older epoch, and
/// the author encrypts again.
pub(crate) fn outdated(
    carried: &AllCarried,
    seen: &BTreeMap<DeviceKey, u64>,
    new_epoch: bool,
) -> BTreeMap<(DeviceKey, u64), Option<Envelope>> {
    let is_in_log = |author: &DeviceKey, last| seen.get(author).is_some_and(|&n| n >= last);
    (carried.iter())
        .filter(|((author, _), about)| new_epoch || is_in_log(author, about.last))
        .map(|(&key, _)| (key, None))
        .collect()
}
