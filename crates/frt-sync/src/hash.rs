//! Hashes that show whether two devices have the same log and the same rows.
//!
//! [`LtHash16`] is an incremental, order-independent, SIS-collision-resistant multiset hash
//! (1,024 16-bit lanes = 2,048 bytes, expanded from BLAKE3 XOF), with a 32-byte BLAKE3 digest for
//! compact comparison in `Have` messages.

use std::collections::BTreeMap;
use std::fmt;

use blake3::Hasher;

use crate::change::encode_row;
use crate::crypto::{
    DOMAIN_LOG_ENTRY, DOMAIN_ROW_DIGEST, DOMAIN_ROW_LTHASH, DOMAIN_SPACE_STATE, DeviceKey,
    PersonKey, SpaceTag,
};
use crate::governance::{DeviceRecord, Role};
use crate::names::Name;
use crate::schema::TableNo;
use crate::server::Server;
use crate::tx::{Hash, RowChange};
use crate::value::Row;

/// Number of 16-bit lanes in [`LtHash16`].
pub const LTHASH_LANES: usize = 1024;
/// Serialized byte size of [`LtHash16`] (`1024 * 2 = 2048` bytes).
pub const LTHASH_BYTES: usize = LTHASH_LANES * 2;

/// Running log hash covering `(before, term, epoch, device, device_number, payload)`.
///
/// Whether the entry applied is not part of it: that follows deterministically from the log, and
/// any divergence shows in [`LtHash16`].
pub fn after_entry(
    before: Hash,
    term: u64,
    epoch: u64,
    device: DeviceKey,
    device_number: u64,
    payload: &[u8],
) -> Hash {
    let mut hasher = Hasher::new_derive_key(DOMAIN_LOG_ENTRY);
    hasher.update(&before.0);
    hasher.update(&term.to_le_bytes());
    hasher.update(&epoch.to_le_bytes());
    hasher.update(&device.0);
    hasher.update(&device_number.to_le_bytes());
    hasher.update(payload);
    Hash(hasher.finalize().into())
}

/// What the log of a space has led to: everything that a device gets with a copy, except for the log
/// hash, which the home signs next to it.
pub struct SpaceState<'a> {
    pub epoch: u64,
    pub epoch_tag: SpaceTag,
    pub name: Option<&'a Name>,
    pub server: Option<&'a Server>,
    pub members: &'a BTreeMap<PersonKey, Role>,
    pub devices: &'a BTreeMap<DeviceKey, DeviceRecord>,
    pub seen: &'a BTreeMap<DeviceKey, u64>,
    /// [`LtHash16::digest`] of all rows.
    pub rows: Hash,
}

impl SpaceState<'_> {
    /// The home signs this with each [`HomeCheckpoint`](crate::envelope::HomeCheckpoint). All parts
    /// have a fixed length or begin with it, so nothing can move from one to the next.
    pub fn hash(&self) -> Hash {
        let mut hasher = Hasher::new_derive_key(DOMAIN_SPACE_STATE);
        let count = |hasher: &mut Hasher, count: usize| {
            hasher.update(&(count as u64).to_le_bytes());
        };
        hasher.update(&self.epoch.to_le_bytes());
        hasher.update(&self.epoch_tag.0);
        hasher.update(&self.rows.0);
        // A name is never empty.
        let name = self.name.map_or("", Name::as_str);
        count(&mut hasher, name.len());
        hasher.update(name.as_bytes());
        // Nor is a server.
        let server = self.server.map_or(Vec::new(), Server::encode);
        count(&mut hasher, server.len());
        hasher.update(&server);
        count(&mut hasher, self.members.len());
        for (person, role) in self.members {
            hasher.update(&person.0);
            hasher.update(&role.as_i32().to_le_bytes());
        }
        count(&mut hasher, self.devices.len());
        for (device, record) in self.devices {
            hasher.update(&device.0);
            hasher.update(&record.person.0);
            hasher.update(&record.x25519.0);
            hasher.update(&record.cert.encode());
            hasher.update(&[u8::from(record.active)]);
        }
        count(&mut hasher, self.seen.len());
        for (device, number) in self.seen {
            hasher.update(&device.0);
            hasher.update(&number.to_le_bytes());
        }
        Hash(hasher.finalize().into())
    }
}

/// Tamper-resistant incremental multiset hash over all confirmed rows of a space.
///
/// Expands each row via `BLAKE3("frt v1 row lthash", encode_row(table, row))` XOF into 1,024
/// little-endian `u16` lanes and combines rows using lane-wise wrapping addition/subtraction.
#[derive(Clone, PartialEq, Eq)]
pub struct LtHash16 {
    lanes: [u16; LTHASH_LANES],
}

impl Default for LtHash16 {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for LtHash16 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LtHash16({:?})", self.digest())
    }
}

impl LtHash16 {
    pub const fn new() -> Self {
        Self {
            lanes: [0u16; LTHASH_LANES],
        }
    }

    /// Compute anew from all rows (in any order).
    pub fn of<'a>(rows: impl IntoIterator<Item = (TableNo, &'a Row)>) -> Self {
        let mut acc = Self::new();
        for (table, row) in rows {
            acc.add_row(table, row);
        }
        acc
    }

    /// Update incrementally from a row delta.
    pub fn change(&mut self, effect: &[RowChange]) {
        for change in effect {
            if let Some(old) = &change.old {
                self.sub_row(change.table, old);
            }
            if let Some(new) = &change.new {
                self.add_row(change.table, new);
            }
        }
    }

    pub fn add_row(&mut self, table: TableNo, row: &Row) {
        let elem = expand_row(table, row);
        self.add_bytes(&elem);
    }

    pub fn sub_row(&mut self, table: TableNo, row: &Row) {
        let elem = expand_row(table, row);
        self.sub_bytes(&elem);
    }

    fn add_bytes(&mut self, bytes: &[u8; LTHASH_BYTES]) {
        let (chunks, _) = bytes.as_chunks::<2>();
        for (lane, &chunk) in self.lanes.iter_mut().zip(chunks) {
            *lane = lane.wrapping_add(u16::from_le_bytes(chunk));
        }
    }

    fn sub_bytes(&mut self, bytes: &[u8; LTHASH_BYTES]) {
        let (chunks, _) = bytes.as_chunks::<2>();
        for (lane, &chunk) in self.lanes.iter_mut().zip(chunks) {
            *lane = lane.wrapping_sub(u16::from_le_bytes(chunk));
        }
    }

    /// Serialize the 1,024 lanes into 2,048 little-endian bytes for storage in `frt_space`.
    pub fn to_bytes(&self) -> [u8; LTHASH_BYTES] {
        let mut out = [0u8; LTHASH_BYTES];
        let (chunks, _) = out.as_chunks_mut::<2>();
        for (chunk, &lane) in chunks.iter_mut().zip(self.lanes.iter()) {
            *chunk = lane.to_le_bytes();
        }
        out
    }

    /// Restore from the 2,048 little-endian bytes stored in `frt_space`.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (chunks, []) = bytes.as_chunks::<2>() else {
            return None;
        };
        if chunks.len() != LTHASH_LANES {
            return None;
        }
        let mut lanes = [0u16; LTHASH_LANES];
        for (lane, &chunk) in lanes.iter_mut().zip(chunks) {
            *lane = u16::from_le_bytes(chunk);
        }
        Some(Self { lanes })
    }

    /// Compact 32-byte digest for comparison in `Have` messages.
    pub fn digest(&self) -> Hash {
        let bytes = self.to_bytes();
        let mut hasher = Hasher::new_derive_key(DOMAIN_ROW_DIGEST);
        hasher.update(&bytes);
        Hash(hasher.finalize().into())
    }
}

fn expand_row(table: TableNo, row: &Row) -> [u8; LTHASH_BYTES] {
    let mut hasher = Hasher::new_derive_key(DOMAIN_ROW_LTHASH);
    hasher.update(&encode_row(table, row));
    let mut out = [0u8; LTHASH_BYTES];
    hasher.finalize_xof().fill(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::test_tables::{TASKS, task, task_key};

    #[test]
    fn every_part_of_an_entry_counts() {
        let start = Hash::default();
        let d1 = DeviceKey([1u8; 32]);
        let d2 = DeviceKey([2u8; 32]);
        let hash = after_entry(start, 1, 1, d1, 2, b"payload");
        assert_ne!(hash, after_entry(hash, 1, 1, d1, 2, b"payload"));
        assert_ne!(hash, after_entry(start, 2, 1, d1, 2, b"payload"));
        assert_ne!(hash, after_entry(start, 1, 2, d1, 2, b"payload"));
        assert_ne!(hash, after_entry(start, 1, 1, d2, 2, b"payload"));
        assert_ne!(hash, after_entry(start, 1, 1, d1, 3, b"payload"));
        assert_ne!(hash, after_entry(start, 1, 1, d1, 2, b"payload2"));
    }

    #[test]
    fn lthash16_order_independent_reversible_and_roundtrips_bytes() {
        let r1 = task(1, "alpha", 10);
        let r2 = task(2, "beta", 20);
        let r3 = task(3, "gamma", -5);

        let a = LtHash16::of([(TASKS, &r1), (TASKS, &r2), (TASKS, &r3)]);
        let b = LtHash16::of([(TASKS, &r3), (TASKS, &r1), (TASKS, &r2)]);
        assert_eq!(a, b);
        assert_eq!(a.digest(), b.digest());
        assert_ne!(a.digest(), LtHash16::new().digest());
        assert_ne!(
            a.digest(),
            LtHash16::of([(TableNo(1), &r1), (TASKS, &r2), (TASKS, &r3)]).digest()
        );

        let bytes = a.to_bytes();
        assert_eq!(bytes.len(), LTHASH_BYTES);
        assert_eq!(LtHash16::from_bytes(&bytes), Some(a.clone()));
        assert_eq!(LtHash16::from_bytes(&bytes[..LTHASH_BYTES - 1]), None);

        let mut c = a.clone();
        c.sub_row(TASKS, &r2);
        c.sub_row(TASKS, &r1);
        c.sub_row(TASKS, &r3);
        assert_eq!(c, LtHash16::new());
    }

    /// Exit check: LtHash16 matches fresh recomputation across 100,000 random row deltas.
    #[test]
    fn lthash16_matches_recomputation_across_100k_random_deltas() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };

        let mut live: BTreeMap<u64, Row> = BTreeMap::new();
        let mut incremental = LtHash16::new();

        for step in 0..100_000u64 {
            let id = next() % 64;
            let op = next() % 3;
            let old = live.get(&id).cloned();
            let new = match op {
                0 => None,
                _ => {
                    let votes = (next() % 1000) as i64 - 500;
                    let title = format!("t{}", next() % 10_000);
                    Some(task(id, &title, votes))
                }
            };
            let delta = RowChange {
                table: TASKS,
                key: task_key(id),
                old,
                new: new.clone(),
            };
            incremental.change(&[delta]);
            match new {
                Some(row) => {
                    live.insert(id, row);
                }
                None => {
                    live.remove(&id);
                }
            }
            if step % 10_000 == 9_999 {
                let recomputed = LtHash16::of(live.values().map(|row| (TASKS, row)));
                assert_eq!(incremental, recomputed, "mismatch at step {step}");
                assert_eq!(incremental.digest(), recomputed.digest());
            }
        }
        let recomputed = LtHash16::of(live.values().map(|row| (TASKS, row)));
        assert_eq!(incremental, recomputed);
        assert_eq!(incremental.digest(), recomputed.digest());
    }
}
