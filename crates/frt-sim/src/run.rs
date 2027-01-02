//! One random run of changes: the same ones in the library and in the simple version.

use std::collections::BTreeMap;

use frt_sync::apply::{Outcome, Problem, Reason, apply_change};
use frt_sync::change::Change;
use frt_sync::crypto::{DeviceKey, SpaceTag};
use frt_sync::errors::Stop;
use frt_sync::governance::LogPayload;
use frt_sync::hash::LtHash16;
use frt_sync::rows::Rows;
use frt_sync::schema::Schema;
use frt_sync::tx::{
    Hash, Limit, LogEntry, Meta, OutboxEntry, OutboxState, OutboxWrite, Records, RowChange,
};
use frt_sync::tx_mem::MemTx;

use crate::bytes::{self, Decoded};
use crate::reference::{Reference, Tables};
use crate::rng::Rng;
use crate::script::random_change;
use crate::store::{self, Store, StoreKind, TempDir};

/// What happened in all runs. Without it, a test could pass because it never tried anything.
#[derive(Debug, Default)]
pub struct Counts {
    pub changes: u64,
    pub decoded: Decoded,
    outcomes: BTreeMap<&'static str, u64>,
}

/// Every outcome. A new one does not compile until it is added here or in [`name`].
const OUTCOMES: [&str; 11] = [
    "applied",
    "rows too large",
    "unique value taken",
    "row missing",
    "row exists",
    "not expected",
    "wrong type",
    "too long",
    "NULL not allowed",
    "add to NULL",
    "add overflows",
];

fn name(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Applied(_) => "applied",
        Outcome::DoesNotApply(Reason::RowsTooLarge { .. }) => "rows too large",
        Outcome::DoesNotApply(Reason::UniqueTaken(_)) => "unique value taken",
        // Only the rules for the log know about the space and roles.
        Outcome::DoesNotApply(Reason::OtherSpace { .. }) => "other space",
        Outcome::DoesNotApply(Reason::NotAllowed) => "not allowed",
        Outcome::DoesNotApply(Reason::Step { problem, .. }) => match problem {
            Problem::RowMissing => "row missing",
            Problem::RowExists => "row exists",
            Problem::NotExpected(_) => "not expected",
            Problem::WrongType(_) => "wrong type",
            Problem::TooLong(_) => "too long",
            Problem::NullNotAllowed(_) => "NULL not allowed",
            Problem::AddToNull(_) => "add to NULL",
            Problem::AddOverflow(_) => "add overflows",
        },
    }
}

impl Counts {
    pub fn all(&self) -> Vec<(&'static str, u64)> {
        let bytes = [
            ("altered bytes accepted", self.decoded.accepted),
            ("altered bytes refused", self.decoded.refused),
        ];
        self.outcomes().chain(bytes).collect()
    }

    fn outcomes(&self) -> impl Iterator<Item = (&'static str, u64)> {
        OUTCOMES
            .into_iter()
            .map(|name| (name, self.outcomes.get(name).copied().unwrap_or(0)))
    }

    /// Everything that must happen again and again, but did not.
    pub fn too_rare(&self) -> Vec<&'static str> {
        let least = self.changes / 1_000;
        let mut rare: Vec<_> = (self.outcomes())
            .filter(|(_, count)| *count < least)
            .map(|(name, _)| name)
            .collect();
        if self.decoded.accepted < least {
            rare.push("altered bytes that are a change");
        }
        if self.decoded.refused < least {
            rare.push("altered bytes that are not a change");
        }
        rare
    }
}

/// The space whose records are written. The rows belong to others too.
const SPACE: u64 = 1;

pub fn run(kind: StoreKind, schema: &Schema, seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut reference = Reference::new(schema);
    let mut kept = Kept::default();
    match kind {
        StoreKind::Memory => {
            let mut tx = MemTx::new(schema);
            run_with(&mut tx, seed, &mut reference, &mut kept, counts)
        }
        StoreKind::Fdb => {
            let dir = TempDir::new();
            let open = || store::open(dir.path(), schema).map_err(|err| err.to_string());
            let mut result = {
                let store = open()?;
                run_with(
                    &mut store.space(SPACE),
                    seed,
                    &mut reference,
                    &mut kept,
                    counts,
                )
            };
            // Everything must still be there after closing the database.
            if result.is_ok() {
                let store = open()?;
                result = same(&store.space(SPACE), &reference, &kept)
                    .map_err(|err| format!("after opening the database again: {err}"));
            }
            result
        }
    }
}

/// The records that a store must have.
#[derive(Debug, Default)]
struct Kept {
    meta: Option<Meta>,
    outbox: BTreeMap<u64, OutboxEntry>,
    log: Vec<LogEntry>,
    seen: BTreeMap<DeviceKey, u64>,
}

impl Kept {
    /// Write some records for changes that were just applied. They have no meaning yet, but every
    /// kind of writing occurs.
    fn random_records(&mut self, rng: &mut Rng, changes: &[(Change, OutboxState)]) -> Records {
        let mut records = Records::default();
        for number in self.outbox.keys().copied().collect::<Vec<_>>() {
            let entry = self.outbox.get_mut(&number).expect("one of its keys");
            match rng.below(4) {
                0 => {
                    self.outbox.remove(&number);
                    records.outbox.insert(number, OutboxWrite::Remove);
                }
                1 => {
                    entry.state = rng.pick(changes).1.clone();
                    let write = OutboxWrite::SetState(entry.state.clone());
                    records.outbox.insert(number, write);
                }
                _ => {}
            }
        }
        let mut meta = self.meta.clone().unwrap_or(Meta {
            home: DeviceKey::from_u64_id(rng.next()),
            term: 1,
            name: None,
            server: None,
            epoch: 1,
            epoch_tag: SpaceTag([1; 32]),
            next_number: 1,
            log_number: 0,
            log_hash: Hash::default(),
            checkpoint: None,
            row_lthash: LtHash16::new(),
            stopped: None,
            lost: None,
            arrived: 0,
        });
        let (device, number) = (DeviceKey::from_u64_id(rng.next()), rng.next());
        meta.stopped = *rng.pick(&[
            None,
            Some(Stop::NumberUsedTwice { device, number }),
            Some(Stop::NumberMissing { device, number }),
            Some(Stop::HistoriesDiffer { number }),
            Some(Stop::RowsDiffer { number }),
        ]);
        for (change, state) in changes {
            let device = DeviceKey::from_u64_id(rng.below(3) as u64);
            let payload = LogPayload::Data(change.clone());
            if rng.percent(60) {
                let number = meta.next_number;
                meta.next_number += 1;
                let entry = OutboxEntry {
                    number,
                    payload: payload.clone(),
                    state: state.clone(),
                };
                self.outbox.insert(number, entry);
                let write = OutboxWrite::Add(payload, state.clone());
                records.outbox.insert(number, write);
            } else {
                meta.log_number += 1;
                meta.log_hash.0[rng.below(32)] ^= rng.next() as u8;
                let device_number = rng.next();
                let entry = LogEntry {
                    number: meta.log_number,
                    term: meta.term,
                    epoch: meta.epoch,
                    device,
                    device_number,
                    payload,
                    applied: matches!(state, OutboxState::Applied(_)),
                    hash: meta.log_hash,
                    order_sig: None,
                };
                self.log.push(entry.clone());
                records.log.push(entry);
                self.seen.insert(device, device_number);
                records.seen.insert(device, device_number);
            }
        }
        // Whatever is left out must stay as it is. The first transaction creates the space.
        if self.meta.as_ref() != Some(&meta) {
            self.meta = Some(meta.clone());
            records.meta = Some(meta);
        }
        records
    }
}

/// Compare everything in a store with what must be there.
fn same<T: Store>(tx: &T, reference: &Reference, kept: &Kept) -> Result<(), String> {
    let read = || -> frt_sync::errors::Result<_> {
        let outbox: Vec<_> = kept.outbox.values().cloned().collect();
        let middle = kept.log.len() as u64 / 2 + 1;
        let some: Vec<_> = (kept.log.iter())
            .filter(|entry| entry.number >= middle)
            .take(2)
            .cloned()
            .collect();
        Ok([
            (tx.all_rows()? == *reference.tables(), "rows"),
            (tx.meta()? == kept.meta, "numbers and hashes"),
            (tx.outbox()? == outbox, "outbox"),
            (tx.log(0, Limit::NONE)? == kept.log, "log"),
            (tx.log(middle, Limit::count(2))? == some, "part of the log"),
            (tx.seen()? == kept.seen, "numbers of the devices"),
        ])
    };
    for (equal, name) in read().map_err(|err| err.to_string())? {
        if !equal {
            return Err(format!("the store has other content than expected: {name}"));
        }
    }
    Ok(())
}

/// Apply 5 to 20 random changes in portions, and compare after each change and each portion.
fn run_with<T: Store>(
    tx: &mut T,
    seed: u64,
    reference: &mut Reference,
    kept: &mut Kept,
    counts: &mut Counts,
) -> Result<(), String> {
    let schema = reference.schema();
    let rng = &mut Rng::new(seed);
    // Of its own, so that the changes do not depend on the records.
    let record_rng = &mut Rng::new(!seed);
    let mut log = Vec::new();
    let total = 5 + rng.below(16);
    while log.len() < total {
        let start = reference.tables().clone();
        let mut rows = Rows::new(schema, &*tx);
        let mut portion = Vec::new();
        for _ in 0..=rng.below(4) {
            let change = random_change(rng, schema, reference.tables());
            bytes::check(rng, schema, &change, &mut counts.decoded)?;
            log.push(change);
            let change = &log[log.len() - 1];

            let before = reference.tables().clone();
            let expected = match reference.apply(change) {
                Ok(()) => Outcome::Applied(difference(&before, reference.tables())),
                Err(reason) => Outcome::DoesNotApply(reason),
            };
            let outcome = apply_change(&mut rows, change).map_err(|err| failure(&log, &err))?;
            if outcome != expected {
                let text = format!("got {outcome:#?}\ninstead of {expected:#?}");
                return Err(failure(&log, &text));
            }
            counts.changes += 1;
            *counts.outcomes.entry(name(&outcome)).or_default() += 1;
            let state = match outcome {
                Outcome::Applied(effect) => OutboxState::Applied(effect),
                Outcome::DoesNotApply(_) => OutboxState::Blocked,
            };
            portion.push((change.clone(), state));
        }
        let written = rows.difference();
        if written != difference(&start, reference.tables()) {
            let text = format!("wrong difference after the last portion: {written:#?}");
            return Err(failure(&log, &text));
        }
        let records = kept.random_records(record_rng, &portion);
        (tx.write(&written, &records)).map_err(|err| failure(&log, &err))?;
        same(tx, reference, kept).map_err(|err| failure(&log, &err))?;
    }
    Ok(())
}

fn failure(log: &[Change], text: &dyn std::fmt::Display) -> String {
    format!("changes: {log:#?}\nafter the last of them: {text}")
}

/// The rows that differ, found by looking at every row.
pub fn difference(old: &Tables, new: &Tables) -> Vec<RowChange> {
    let mut difference = Vec::new();
    for (&table, old) in old {
        let new = &new[&table];
        let mut keys: Vec<_> = old.keys().chain(new.keys()).collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            if old.get(key) != new.get(key) {
                difference.push(RowChange {
                    table,
                    key: key.clone(),
                    old: old.get(key).cloned(),
                    new: new.get(key).cloned(),
                });
            }
        }
    }
    difference
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables;

    #[test]
    fn random_changes_have_the_same_result_in_the_simple_version() {
        let schema = tables::schema();
        let mut counts = Counts::default();
        for seed in 0..1_000 {
            run(StoreKind::Memory, &schema, seed, &mut counts)
                .unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert_eq!(counts.too_rare(), Vec::<&str>::new(), "{counts:?}");
    }

    /// Only a few, because each run creates a database. The program does the rest.
    #[test]
    fn fdb_gives_the_same_results() {
        let schema = tables::schema();
        let mut counts = Counts::default();
        for seed in 0..20 {
            run(StoreKind::Fdb, &schema, seed, &mut counts)
                .unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
    }
}
