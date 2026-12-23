//! Checks of the encoding: valid, altered and random bytes.

use frt_sync::change::{Change, MAX_CHANGE_BYTES};
use frt_sync::schema::Schema;

use crate::memory;
use crate::rng::Rng;

/// Memory for the decoded change, as a multiple of its bytes. See [`Change::decode`].
const MEMORY_FACTOR: usize = 6;

/// How often bytes that nobody encoded were a change nevertheless, and how often not.
#[derive(Debug, Default)]
pub struct Decoded {
    pub accepted: u64,
    pub refused: u64,
}

pub fn check(
    rng: &mut Rng,
    schema: &Schema,
    change: &Change,
    decoded: &mut Decoded,
) -> Result<(), String> {
    let bytes = change.encode();
    if bytes.len() != change.encoded_len() {
        return Err(format!("wrong length for {change:?}"));
    }
    if decode(schema, &bytes)?.as_ref() != Some(change) {
        return Err(format!("does not decode to itself: {change:?}"));
    }
    let random = (0..rng.below(100)).map(|_| rng.next() as u8).collect();
    for bytes in [alter(rng, bytes.clone()), alter(rng, bytes), random] {
        match decode(schema, &bytes)? {
            Some(_) => decoded.accepted += 1,
            None => decoded.refused += 1,
        }
    }
    Ok(())
}

/// Decode bytes and check what must hold for any bytes.
fn decode(schema: &Schema, bytes: &[u8]) -> Result<Option<Change>, String> {
    let (change, usage) = memory::measure(|| Change::decode(schema, bytes));
    if usage.largest > MAX_CHANGE_BYTES || usage.peak > (MEMORY_FACTOR * bytes.len()) as isize {
        return Err(format!("{usage:?} for the bytes {bytes:?}"));
    }
    let Ok(change) = change else {
        return Ok(None);
    };
    // A change has one encoding. If the decoder accepts only that one, two different byte strings
    // can never decode to the same change.
    if change.encode() != bytes {
        return Err(format!("not the encoding of {change:?}: {bytes:?}"));
    }
    Ok(Some(change))
}

/// Change one to three places.
fn alter(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    for _ in 0..=rng.below(3) {
        let at = rng.below(bytes.len().max(1));
        match rng.below(6) {
            _ if bytes.is_empty() => bytes.push(rng.next() as u8),
            0 => bytes[at] ^= 1 << rng.below(8),
            1 => bytes[at] = rng.next() as u8,
            2 => bytes.truncate(at),
            3 => bytes.insert(at, *rng.pick(&[0, 1, 255])),
            4 => {
                bytes.remove(at);
            }
            // A length or number that promises far too much.
            _ => {
                let end = bytes.len().min(at + 4);
                bytes[at..end].fill(*rng.pick(&[127, 255]));
            }
        }
    }
    bytes
}
