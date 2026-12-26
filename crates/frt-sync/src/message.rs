//! What two devices send each other, and its encoding.
//!
//! ```text
//! Message = Have | Changes | Entries
//! Have    = record { space: u64, log_number: u64, log_hash: hash, row_hash: hash,
//!                    seen: [record { device: key32, number: u64 }] }
//! Changes = record { space: u64, device: key32, first: u64, changes: [LogPayload] }
//! Entries = record { space: u64, first: u64, before: hash,
//!                    entries: [record { device: key32, device_number: u64, payload: LogPayload }] }
//! hash / key32   32 bytes
//! ```
//!
//! The rest is as in [`change`](crate::change). Each message has exactly one encoding too.

use std::collections::BTreeMap;

use crate::change::{MAX_CHANGE_BYTES, Malformed, Reader, Writer};
use crate::crypto::DeviceKey;
use crate::governance::LogPayload;
use crate::ordered::Entry;
use crate::schema::Schema;
use crate::tx::{Hash, Limit};

/// The most changes or entries of one message. One change always fits, however large.
pub const MESSAGE_LIMIT: Limit = Limit {
    count: 500,
    bytes: MAX_CHANGE_BYTES,
};
/// The most bytes of an encoded message, with room for everything around the changes.
pub const MAX_MESSAGE_BYTES: usize = MAX_CHANGE_BYTES + 200_000;

const LENGTH: usize = 4;
const NUMBER: usize = 8;
const KEY_LEN: usize = 32;
/// Case (2) + len (4) + Change len (4) + empty steps (4).
const MIN_PAYLOAD: usize = 2 + LENGTH + 2 * LENGTH;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Have(Have),
    Changes(Changes),
    Entries(Entries),
}

/// What a device has safely on its disk. Whoever gets it answers with what is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Have {
    pub space: u64,
    /// The number of the last entry in the log.
    pub log_number: u64,
    pub log_hash: Hash,
    /// Of the confirmed rows (`LtHash16::digest()`).
    pub row_hash: Hash,
    /// The number of the last change of each device, for the sender including its outbox.
    pub seen: BTreeMap<DeviceKey, u64>,
}

/// Payloads of one device for the home, without a place in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub space: u64,
    pub device: DeviceKey,
    /// The number of the first one. The others follow.
    pub first: u64,
    pub changes: Vec<LogPayload>,
}

/// A part of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entries {
    pub space: u64,
    /// The number of the first one. The others follow.
    pub first: u64,
    /// The hash of the log before the first one, so that nobody continues another history.
    pub before: Hash,
    pub entries: Vec<Entry>,
}

impl Message {
    pub fn space(&self) -> u64 {
        match self {
            Message::Have(have) => have.space,
            Message::Changes(changes) => changes.space,
            Message::Entries(entries) => entries.space,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut content = Writer(Vec::new());
        let out = &mut content;
        let case = match self {
            Message::Have(have) => {
                out.long(have.space);
                out.long(have.log_number);
                out.bytes(&have.log_hash.0);
                out.bytes(&have.row_hash.0);
                out.length(have.seen.len());
                for (device, number) in &have.seen {
                    out.length(KEY_LEN + NUMBER);
                    out.bytes(&device.0);
                    out.long(*number);
                }
                0
            }
            Message::Changes(changes) => {
                out.long(changes.space);
                out.bytes(&changes.device.0);
                out.long(changes.first);
                out.length(changes.changes.len());
                for payload in &changes.changes {
                    payload.write_to(out);
                }
                1
            }
            Message::Entries(entries) => {
                out.long(entries.space);
                out.long(entries.first);
                out.bytes(&entries.before.0);
                out.length(entries.entries.len());
                for entry in &entries.entries {
                    let payload_bytes = entry.payload.encode();
                    out.length(KEY_LEN + NUMBER + payload_bytes.len());
                    out.bytes(&entry.device.0);
                    out.long(entry.device_number);
                    out.bytes(&payload_bytes);
                }
                2
            }
        };
        let mut message = Writer(Vec::with_capacity(2 + LENGTH + content.0.len()));
        message.number(case);
        message.length(content.0.len());
        message.bytes(&content.0);
        message.0
    }

    /// Read a message of an untrusted sender. Memory is limited as for [`Change::decode`].
    pub fn decode(schema: &Schema, bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let case = input.number()?;
        let mut content = input.record()?;
        input.end()?;
        let input = &mut content;
        let message = match case {
            0 => Message::Have(Have::decode(input)?),
            1 => {
                let space = input.long()?;
                let device = DeviceKey(input.array()?);
                let first = input.long()?;
                let count = count(input, first)?;
                let changes = input.list(count, MIN_PAYLOAD, |input| {
                    LogPayload::read_from(schema, input)
                })?;
                Message::Changes(Changes {
                    space,
                    device,
                    first,
                    changes,
                })
            }
            2 => {
                let (space, first) = (input.long()?, input.long()?);
                let before = Hash(input.array()?);
                let count = count(input, first)?;
                let min_len = LENGTH + KEY_LEN + NUMBER + MIN_PAYLOAD;
                let entries = input.list(count, min_len, |input| {
                    let mut input = input.record()?;
                    let entry = Entry {
                        device: DeviceKey(input.array()?),
                        device_number: input.long()?,
                        payload: LogPayload::read_from(schema, &mut input)?,
                    };
                    input.end()?;
                    Ok(entry)
                })?;
                Message::Entries(Entries {
                    space,
                    first,
                    before,
                    entries,
                })
            }
            case => return Err(Malformed::UnknownMessage(case)),
        };
        content.end()?;
        Ok(message)
    }
}

impl Have {
    fn decode(input: &mut Reader) -> Result<Self, Malformed> {
        let (space, log_number) = (input.long()?, input.long()?);
        if log_number == u64::MAX {
            return Err(Malformed::WrongNumber(log_number));
        }
        let (log_hash, row_hash) = (Hash(input.array()?), Hash(input.array()?));
        let count = input.length()?;
        let list = input.list(count, LENGTH + KEY_LEN + NUMBER, |input| {
            let mut input = input.record()?;
            let device = DeviceKey(input.array()?);
            let number = input.long()?;
            input.end()?;
            Ok((device, number))
        })?;
        let mut seen = BTreeMap::new();
        for (device, number) in list {
            if number == 0 || number == u64::MAX {
                return Err(Malformed::WrongNumber(number));
            }
            if (seen.last_key_value()).is_some_and(|(last, _)| *last >= device) {
                return Err(Malformed::DeviceOrder(device));
            }
            seen.insert(device, number);
        }
        Ok(Self {
            space,
            log_number,
            log_hash,
            row_hash,
            seen,
        })
    }
}

/// How many changes or entries follow, of which the first has the number `first`.
fn count(input: &mut Reader, first: u64) -> Result<usize, Malformed> {
    let count = input.length()?;
    if count == 0 || count > MESSAGE_LIMIT.count {
        return Err(Malformed::WrongCount(count));
    }
    // So no number of them can overflow, nor the one after the last.
    if first == 0 || first.checked_add(count as u64).is_none() {
        return Err(Malformed::WrongNumber(first));
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::{Change, Step};
    use crate::test_tables::{NOTE, delete, insert, schema, text};

    fn change(steps: Vec<Step>) -> Change {
        Change::new(&schema(), steps).unwrap()
    }

    fn messages() -> [Message; 3] {
        let entry = |device_number| Entry {
            device: DeviceKey::from_u64_id(9),
            device_number,
            payload: LogPayload::Data(change(vec![delete(device_number)])),
        };
        [
            Message::Have(Have {
                space: 7,
                log_number: 3,
                log_hash: Hash([1; 32]),
                row_hash: Hash([2; 32]),
                seen: BTreeMap::from([(DeviceKey::from_u64_id(1), 2), (DeviceKey([255; 32]), 5)]),
            }),
            Message::Changes(Changes {
                space: 7,
                device: DeviceKey::from_u64_id(1),
                first: 4,
                changes: vec![
                    LogPayload::Data(change(vec![insert(1, "a")])),
                    LogPayload::Data(change(vec![])),
                ],
            }),
            Message::Entries(Entries {
                space: 7,
                first: 1,
                before: Hash::default(),
                entries: vec![entry(1), entry(2)],
            }),
        ]
    }

    #[test]
    fn every_message_decodes_to_itself() {
        let schema = schema();
        for message in messages() {
            let decoded = Message::decode(&schema, &message.encode());
            assert_eq!(decoded, Ok(message));
        }
    }

    /// Whatever is accepted must have the same bytes again, so there is only one encoding.
    #[test]
    fn altered_messages_are_refused_or_are_other_messages() {
        let schema = schema();
        for message in messages() {
            let bytes = message.encode();
            for at in 0..bytes.len() {
                assert!(Message::decode(&schema, &bytes[..at]).is_err());
                for value in [0, 1, 2, 127, 255] {
                    let mut altered = bytes.clone();
                    altered[at] = value;
                    if let Ok(other) = Message::decode(&schema, &altered) {
                        assert_eq!(other.encode(), altered);
                    }
                }
            }
            let longer = [&bytes[..], &[0]].concat();
            assert_eq!(
                Message::decode(&schema, &longer),
                Err(Malformed::BytesLeftOver)
            );
        }
    }

    #[test]
    fn numbers_that_could_overflow_are_refused() {
        let schema = schema();
        let [_, Message::Changes(changes), Message::Entries(entries)] = messages() else {
            unreachable!()
        };
        for first in [0, u64::MAX - 1, u64::MAX] {
            let changes = Message::Changes(Changes {
                first,
                ..changes.clone()
            });
            let entries = Message::Entries(Entries {
                first,
                ..entries.clone()
            });
            for message in [changes, entries] {
                let decoded = Message::decode(&schema, &message.encode());
                assert_eq!(decoded, Err(Malformed::WrongNumber(first)));
            }
        }
    }

    /// Otherwise the same content would have several encodings.
    #[test]
    fn devices_come_once_and_in_order() {
        let schema = schema();
        let [Message::Have(mut have), _, _] = messages() else {
            unreachable!()
        };
        let d1 = DeviceKey([1u8; 32]);
        let d2 = DeviceKey([2u8; 32]);
        have.seen = BTreeMap::from([(d1, 5), (d2, 5)]);
        let bytes = Message::Have(have).encode();
        let last_device_start = bytes.len() - (KEY_LEN + NUMBER);
        for fill in [0u8, 1u8] {
            let mut altered = bytes.clone();
            altered[last_device_start..last_device_start + KEY_LEN].fill(fill);
            let refused = Err(Malformed::DeviceOrder(DeviceKey([fill; 32])));
            assert_eq!(Message::decode(&schema, &altered), refused);
        }
    }

    #[test]
    fn the_largest_change_fits_into_a_message() {
        let schema = schema();
        let with_note = |len: usize| {
            let mut step = insert(1, "a");
            step.set.push((NOTE, text(&"x".repeat(len))));
            Change::new(&schema, vec![step])
        };
        let around = with_note(0).unwrap().encoded_len();
        let largest = with_note(MAX_CHANGE_BYTES - around).unwrap();
        assert_eq!(largest.encoded_len(), MAX_CHANGE_BYTES);
        let message = Message::Entries(Entries {
            space: 7,
            first: 1,
            before: Hash::default(),
            entries: vec![Entry {
                device: DeviceKey::from_u64_id(1),
                device_number: 1,
                payload: LogPayload::Data(largest),
            }],
        });
        assert_eq!(Message::decode(&schema, &message.encode()), Ok(message));
    }
}
