//! Random tests of an app with several devices, compared with a simple model (`--test app-world`).
//!
//! Each run is a test as a developer writes it, with `frt-test`: 2 to 4 devices, ten commands, three
//! queries, and all disturbances. The model sees only what such a test sees. It notes the rows that
//! each device shows after every message and every command, and knows from the rows before a command
//! what the command must do.
//!
//! Which change came first is only known to the home, and no test can ask for it. So in the end,
//! [`order`] searches for an order of all changes that explains everything that was seen: each row on
//! each device at each moment, each command that did not count with its reason, and how far each
//! device had come. If there is none, `frt-test`, the library or the store has a mistake.

mod model;
mod order;
mod program;

use std::collections::BTreeMap;
use std::sync::Mutex;

use frt_test::private::{Database, Setup, explain, once};

use crate::rng::Rng;
use crate::shorten::shorten_events;
use program::Program;

/// How often something happened.
#[derive(Debug, Default)]
pub struct Counts {
    pub steps: u64,
    counts: BTreeMap<&'static str, u64>,
}

/// Everything that must happen again and again.
const EXPECTED: [&str; 27] = [
    "commands saved",
    "commands that a condition ended",
    "commands without their row",
    "commands that did not apply here",
    "commands of a reader",
    "commands without a connection",
    "conflicts: row missing",
    "conflicts: row exists",
    "conflicts: value changed",
    "conflicts: unique value taken",
    "conflicts: sum not possible",
    "conflicts: not allowed",
    "devices that joined",
    "roles changed",
    "devices disconnected",
    "devices stopped",
    "times that everything came to rest",
    "devices compared at rest",
    "changes that waited at rest",
    "views of the home",
    "views of others",
    "views with own changes on top",
    "views without a change that does not fit",
    "runs with two devices",
    "runs with three devices",
    "runs with four devices",
    "runs that were repeated",
];

impl Counts {
    fn add(&mut self, name: &'static str, count: u64) {
        debug_assert!(EXPECTED.contains(&name), "{name}");
        *self.counts.entry(name).or_default() += count;
    }

    pub fn all(&self) -> Vec<(&'static str, u64)> {
        let count = |name| (name, self.counts.get(name).copied().unwrap_or(0));
        EXPECTED.map(count).into()
    }

    pub fn too_rare(&self) -> Vec<&'static str> {
        let all = self.all().into_iter();
        all.filter(|(_, count)| *count < 20)
            .map(|(name, _)| name)
            .collect()
    }
}

/// One run in ten is done twice, and must be the same.
const REPEATED: usize = 10;

pub fn run(seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let program = Program::random(&mut rng);
    // Some runs have no disturbance.
    let disturbed = (!rng.percent(5)).then(|| rng.next() as u32);
    let repeated = rng.below(REPEATED) == 0;
    let setup = Setup {
        name: "app::world",
        database: Database {
            name: "",
            path: model::SCHEMA.path,
            text: model::SCHEMA.text,
        },
        home: Some(program.home()),
        runs: None,
    };
    let found = Mutex::new(Counts::default());
    let first = once(&setup, disturbed, |t| {
        program::play(t, &program, Some(&found))
    });
    let messages = match first {
        Ok(messages) => messages,
        Err(message) => return Err(failure(&setup, disturbed, &program, &message)),
    };
    let found = found.into_inner().expect("nobody has panicked");
    counts.steps += program.events.len() as u64;
    found
        .counts
        .iter()
        .for_each(|(name, count)| counts.add(name, *count));
    if repeated {
        let again = once(&setup, disturbed, |t| program::play(t, &program, None))
            .map_err(|message| format!("it fails only the second time: {message}"))?;
        if let Some(at) =
            (0..messages.len().max(again.len())).find(|&at| messages.get(at) != again.get(at))
        {
            return Err(format!(
                "message {at} is different the second time: {:?} and {:?}",
                messages.get(at),
                again.get(at)
            ));
        }
        counts.add("runs that were repeated", 1);
    }
    Ok(())
}

/// Leave out what is not necessary, first of the test and then of the disturbances.
fn failure(setup: &Setup, disturbed: Option<u32>, program: &Program, message: &str) -> String {
    let with = |events: &[program::Event]| Program {
        events: events.to_vec(),
        ..program.clone()
    };
    let attempt = |events: &[program::Event]| {
        let program = with(events);
        once(setup, disturbed, |t| program::play(t, &program, None)).err()
    };
    let (events, _) = shorten_events(program.events.clone(), |_| Vec::new(), attempt);
    let program = with(&events);
    match explain(setup, disturbed, |t| program::play(t, &program, None)) {
        Some(failure) => format!("{program:#?}\n\n{}", failure.text),
        None => format!("{message}\n\nBut not when it was repeated"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_tests_agree_with_the_model() {
        let mut counts = Counts::default();
        // Number 56 notices if a device is connected again that the test has disconnected, see
        // `crates/frt-test/tests/mistakes.py`. That is rare.
        for seed in 20..60 {
            run(seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert!(counts.steps > 400, "{counts:?}");
    }
}
