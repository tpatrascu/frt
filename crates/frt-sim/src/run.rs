//! One random run: the same changes in the library and in the simple version.

use std::collections::BTreeMap;

use frt_sync::apply::{Outcome, Problem, Reason, apply_change};
use frt_sync::change::Change;
use frt_sync::rows::Rows;
use frt_sync::schema::Schema;
use frt_sync::tx::{RowChange, Tx};
use frt_sync::tx_mem::MemTx;

use crate::bytes::{self, Decoded};
use crate::reference::{Reference, Tables};
use crate::rng::Rng;
use crate::script::random_change;

/// What happened in all runs. Without it, a test could pass because it never tried anything.
#[derive(Debug, Default)]
pub struct Counts {
    pub changes: u64,
    pub decoded: Decoded,
    outcomes: BTreeMap<&'static str, u64>,
}

/// Every outcome. A new one does not compile until it is added here or in [`name`].
const OUTCOMES: [&str; 10] = [
    "applied",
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
        Outcome::DoesNotApply(Reason::UniqueTaken(_)) => "unique value taken",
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
    pub fn outcomes(&self) -> impl Iterator<Item = (&'static str, u64)> {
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

/// Apply 5 to 20 random changes in portions, and compare after each change and each portion.
pub fn run(schema: &Schema, seed: u64, counts: &mut Counts) -> Result<(), String> {
    let rng = &mut Rng::new(seed);
    let mut reference = Reference::new(schema);
    let mut tx = MemTx::new(schema);
    let mut log = Vec::new();
    let total = 5 + rng.below(16);
    while log.len() < total {
        let start = reference.tables().clone();
        let mut rows = Rows::new(schema, &tx);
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
        }
        let written = rows.difference();
        if written != difference(&start, reference.tables()) {
            let text = format!("wrong difference after the last portion: {written:#?}");
            return Err(failure(&log, &text));
        }
        tx.write(&written).map_err(|err| failure(&log, &err))?;
        if tx.rows() != reference.tables() {
            return Err(failure(&log, &"the rows differ after writing"));
        }
    }
    Ok(())
}

fn failure(log: &[Change], text: &dyn std::fmt::Display) -> String {
    format!("changes: {log:#?}\nafter the last of them: {text}")
}

/// The rows that differ, found by looking at every row.
fn difference(old: &Tables, new: &Tables) -> Vec<RowChange> {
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
            run(&schema, seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert_eq!(counts.too_rare(), Vec::<&str>::new(), "{counts:?}");
    }
}
