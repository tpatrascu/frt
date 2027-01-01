//! Changes of others that are not in the log yet.
//!
//! Only the home gives a change its place in the log. If its author cannot reach the home, somebody
//! else may meet both, perhaps one after the other. So every device keeps what it gets from others,
//! as the author has signed and encrypted it, until the log has it. Nobody can change anything on the
//! way, and it does not matter for the home who brings it.
//!
//! What is kept follows the last change of its author that is in the log, without a gap. So a single
//! number says all that a device has of an author, see [`Have::seen`](crate::message::Have::seen).

use std::collections::{BTreeMap, VecDeque};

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

/// An envelope that somebody lacks.
enum Lacking {
    Own(Box<Envelope>),
    Kept { number: u64, about: Carried },
}

/// What somebody lacks who has these numbers, as much as fits into a message. Whoever gets a part says
/// again what it has.
///
/// The partner says nothing about what it refuses. So the authors take turns, this device among them,
/// and the message begins with `first`. Returns with whom the next one begins: whoever had to wait.
pub(crate) fn lacking<T: Tx>(
    tx: &T,
    carried: &AllCarried,
    theirs: &BTreeMap<DeviceKey, u64>,
    is_wanted: impl Fn(DeviceKey) -> bool,
    own: Option<Envelope>,
    first: Option<DeviceKey>,
) -> Result<(Vec<Envelope>, Option<DeviceKey>)> {
    let mut all: BTreeMap<DeviceKey, VecDeque<Lacking>> = BTreeMap::new();
    let mut last: BTreeMap<DeviceKey, u64> = BTreeMap::new();
    for (&(author, number), about) in carried {
        let last = (last.entry(author)).or_insert(theirs.get(&author).copied().unwrap_or(0));
        // With a gap, something of this author has just come into the log of the other one only. What
        // follows is useless without it.
        if about.last > *last && number <= *last + 1 && is_wanted(author) {
            *last = about.last;
            let about = about.clone();
            (all.entry(author).or_default()).push_back(Lacking::Kept { number, about });
        }
    }
    if let Some(own) = own {
        all.insert(own.from, [Lacking::Own(Box::new(own))].into());
    }

    let (mut count, mut bytes, mut envelopes) = (0usize, 0usize, 0);
    let mut taken: BTreeMap<DeviceKey, Vec<Envelope>> = BTreeMap::new();
    let mut waits = None;
    let mut turns: VecDeque<_> = all.keys().copied().collect();
    let begin = turns.iter().position(|author| Some(*author) >= first);
    turns.rotate_left(begin.unwrap_or(0));
    while let Some(author) = turns.pop_front() {
        let Some(next) = all.get_mut(&author).and_then(VecDeque::pop_front) else {
            continue;
        };
        let (changes, length) = match &next {
            Lacking::Own(own) => (own.count as usize, own.encoded_len()),
            Lacking::Kept { number, about } => (
                usize::try_from(about.last - number + 1).unwrap_or(usize::MAX),
                usize::try_from(about.bytes).unwrap_or(usize::MAX),
            ),
        };
        let fits = envelopes < MAX_ENVELOPES
            && count.saturating_add(changes) <= MESSAGE_LIMIT.count
            && (envelopes == 0 || bytes.saturating_add(length) <= MESSAGE_LIMIT.bytes);
        if !fits {
            waits.get_or_insert(author);
            continue;
        }
        let envelope = match next {
            Lacking::Own(own) => *own,
            Lacking::Kept { number, .. } => {
                (tx.carried_envelope(author, number)?).ok_or_else(|| {
                    Error::Bug(format!("the envelope {number} of {author:?} is missing"))
                })?
            }
        };
        taken.entry(author).or_default().push(envelope);
        (count, bytes, envelopes) = (count + changes, bytes + length, envelopes + 1);
        turns.push_back(author);
    }
    Ok((taken.into_values().flatten().collect(), waits))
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
