//! Hashes that show whether two devices have the same log and the same rows.
//!
//! They find mistakes and damaged files. The sum over the rows does not stop somebody who wants to
//! deceive others, because rows with a given sum can be constructed.

use blake3::Hasher;

use crate::change::encode_row;
use crate::schema::TableNo;
use crate::tx::{DeviceId, Hash, RowChange};
use crate::value::Row;

/// The hash of the log after an entry. Whether the change applied is not part of it: that follows
/// from the log, and a difference shows in the rows.
pub fn after_entry(before: Hash, device: DeviceId, device_number: u64, change: &[u8]) -> Hash {
    let mut hasher = Hasher::new_derive_key("frt 2026-12-24 log entry");
    hasher.update(&before.0);
    hasher.update(&device.0.to_le_bytes());
    hasher.update(&device_number.to_le_bytes());
    hasher.update(change);
    Hash(hasher.finalize().into())
}

/// The sum of the hashes of rows, so that a change only subtracts old rows and adds new ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RowSum(pub Hash);

impl RowSum {
    /// Computed anew from all rows.
    pub fn of<'a>(rows: impl IntoIterator<Item = (TableNo, &'a Row)>) -> Self {
        let mut sum = Self::default();
        for (table, row) in rows {
            sum.add(row_hash(table, row));
        }
        sum
    }

    /// The sum after a change that did this.
    pub fn change(&mut self, effect: &[RowChange]) {
        for change in effect {
            if let Some(old) = &change.old {
                self.subtract(row_hash(change.table, old));
            }
            if let Some(new) = &change.new {
                self.add(row_hash(change.table, new));
            }
        }
    }

    /// Numbers of 256 bits, little-endian. What does not fit is dropped.
    fn add(&mut self, hash: Hash) {
        let mut carry = 0;
        for (byte, other) in self.0.0.iter_mut().zip(hash.0) {
            let sum = u16::from(*byte) + u16::from(other) + carry;
            *byte = sum as u8;
            carry = sum >> 8;
        }
    }

    fn subtract(&mut self, hash: Hash) {
        // The negative number is the one with all bits inverted, plus 1.
        self.add(Hash(hash.0.map(|byte| !byte)));
        let mut one = Hash::default();
        one.0[0] = 1;
        self.add(one);
    }
}

fn row_hash(table: TableNo, row: &Row) -> Hash {
    let mut hasher = Hasher::new_derive_key("frt 2026-12-24 row");
    hasher.update(&encode_row(table, row));
    Hash(hasher.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tables::{TASKS, task, task_key};

    #[test]
    fn subtracting_undoes_adding() {
        let numbers = [[0; 32], [255; 32], [1; 32], {
            let mut one = [0; 32];
            one[0] = 1;
            one
        }];
        for a in numbers {
            for b in numbers {
                let mut sum = RowSum(Hash(a));
                sum.add(Hash(b));
                sum.subtract(Hash(b));
                assert_eq!(sum.0.0, a);
            }
        }
        let mut sum = RowSum(Hash([255; 32]));
        sum.add(Hash(numbers[3]));
        assert_eq!(sum, RowSum::default(), "the carry goes through all bytes");
    }

    #[test]
    fn the_sum_depends_on_the_rows_and_not_on_the_way() {
        let row = |id, old: Option<&str>, new: Option<&str>| RowChange {
            table: TASKS,
            key: task_key(id),
            old: old.map(|title| task(id, title, 0)),
            new: new.map(|title| task(id, title, 0)),
        };
        let mut sum = RowSum::default();
        sum.change(&[row(1, None, Some("a")), row(2, None, Some("b"))]);
        sum.change(&[row(1, Some("a"), None), row(2, Some("b"), Some("c"))]);
        let rows = [task(2, "c", 0)];
        assert_eq!(sum, RowSum::of(rows.iter().map(|row| (TASKS, row))));
        assert_ne!(sum, RowSum::default());
        assert_ne!(sum, RowSum::of([(TableNo(1), &rows[0])]));
    }

    #[test]
    fn every_part_of_an_entry_counts() {
        let start = Hash::default();
        let hash = after_entry(start, DeviceId(1), 2, b"change");
        assert_ne!(hash, after_entry(hash, DeviceId(1), 2, b"change"));
        assert_ne!(hash, after_entry(start, DeviceId(2), 2, b"change"));
        assert_ne!(hash, after_entry(start, DeviceId(1), 3, b"change"));
        assert_ne!(hash, after_entry(start, DeviceId(1), 2, b"changed"));
    }
}
