//! Makes a failing script short, and prints it as a test.
//!
//! Runs of `frt-store` depend on much more than their events, such as threads. Their events are
//! only the [seeds of their steps](Seeded), so they are repeated and not printed as a test.

use std::fmt::Write as _;

use frt_sync::change::{Change, Op, Step};
use frt_sync::schema::{ColumnNo, Schema};
use frt_sync::value::Value;

use crate::files::Trouble;
use crate::rng::Rng;
use crate::store::StoreKind;
use crate::world::{Event, Script};

/// Leave out as much as possible while it still fails. `attempt` runs a script and returns its
/// failure. Returns the last failure too, or none if not even the whole script fails.
pub fn shorten(
    schema: &Schema,
    script: Script,
    attempt: impl Fn(&Script) -> Option<String>,
) -> (Script, Option<String>) {
    let with = |events: &[Event]| Script {
        events: events.to_vec(),
        ..script
    };
    let simpler = |event: &Event| simpler(schema, event);
    let events = script.events.clone();
    let (events, failure) = shorten_events(events, simpler, |events| attempt(&with(events)));
    (with(&events), failure)
}

/// The same for events of any kind. `simpler` returns the same event with a bit less in it.
pub fn shorten_events<E: Clone>(
    events: Vec<E>,
    simpler: impl Fn(&E) -> Vec<E>,
    attempt: impl Fn(&[E]) -> Option<String>,
) -> (Vec<E>, Option<String>) {
    let Some(failure) = attempt(&events) else {
        return (events, None);
    };
    // Each attempt can panic, and the first one has said enough.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut size = events.len().div_ceil(2);
    let mut best = Best {
        events,
        failure,
        attempt,
    };
    while size > 1 {
        best.leave_out(size);
        size = size.div_ceil(2);
    }
    while best.leave_out(1) || best.simplify(&simpler) {}
    std::panic::set_hook(hook);
    (best.events, Some(best.failure))
}

/// The shortest list so far that fails.
struct Best<E, F> {
    events: Vec<E>,
    failure: String,
    attempt: F,
}

impl<E: Clone, F: Fn(&[E]) -> Option<String>> Best<E, F> {
    /// Take another list if it fails too.
    fn replace(&mut self, change: impl FnOnce(&mut Vec<E>)) -> bool {
        let mut events = self.events.clone();
        change(&mut events);
        let Some(failure) = (self.attempt)(&events) else {
            return false;
        };
        (self.events, self.failure) = (events, failure);
        true
    }

    /// Try to leave out `size` events at each place. Returns whether it is shorter now.
    fn leave_out(&mut self, size: usize) -> bool {
        let before = self.events.len();
        let mut at = 0;
        while at < self.events.len() {
            let end = self.events.len().min(at + size);
            if !self.replace(|events| drop(events.drain(at..end))) {
                at += size;
            }
        }
        self.events.len() < before
    }

    /// Try to leave out parts of each event. Returns whether something is simpler now.
    fn simplify(&mut self, simpler: impl Fn(&E) -> Vec<E>) -> bool {
        let mut any = false;
        for at in 0..self.events.len() {
            while (simpler(&self.events[at]).into_iter())
                .any(|event| self.replace(|events| events[at] = event))
            {
                any = true;
            }
        }
        any
    }
}

/// A step that is made up while it is played, from its seed and what is there then. So it is still
/// possible if earlier ones are left out, but it can become another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seeded {
    pub seed: u64,
    /// Without crashes and failures of the device.
    pub calm: bool,
}

impl Seeded {
    pub fn some(rng: &mut Rng, count: usize) -> Vec<Self> {
        let step = |_| Self {
            seed: rng.next(),
            calm: false,
        };
        (0..count).map(step).collect()
    }

    /// Play steps. If that fails, try with fewer of them, and return what the shortest list says.
    pub fn play(
        steps: Vec<Self>,
        play: impl FnMut(&[Self]) -> Result<(), String>,
    ) -> Result<(), String> {
        let count = steps.len();
        let play = std::cell::RefCell::new(play);
        let attempt = |steps: &[Self]| {
            let play = std::panic::AssertUnwindSafe(|| (play.borrow_mut())(steps));
            let result = std::panic::catch_unwind(play);
            result
                .unwrap_or_else(|_| Err("panic, see above".into()))
                .err()
        };
        let Some(err) = attempt(&steps) else {
            return Ok(());
        };
        let simpler = |step: &Self| {
            let calm = Self {
                calm: true,
                ..*step
            };
            if step.calm { vec![] } else { vec![calm] }
        };
        let (short, failure) = shorten_events(steps, simpler, attempt);
        Err(match failure {
            Some(failure) if short.len() < count => {
                format!(
                    "{err}\n\n{} of {count} steps are enough:\n{failure}",
                    short.len()
                )
            }
            Some(_) => err,
            None => format!("{err}\n\nIt did not fail again, so it depends on something else."),
        })
    }
}

/// The same event with a bit less in it.
fn simpler(schema: &Schema, event: &Event) -> Vec<Event> {
    match event {
        Event::Change {
            device,
            change,
            trouble,
        } => {
            let mut events = Vec::new();
            let mut add = |change: Change, trouble| {
                events.push(Event::Change {
                    device: *device,
                    change,
                    trouble,
                });
            };
            if trouble.is_some() {
                add(change.clone(), None);
            }
            for change in simpler_changes(schema, change) {
                add(change, *trouble);
            }
            events
        }
        Event::Deliver {
            letter,
            again,
            trouble,
        } => {
            let mut events = Vec::new();
            let event = |letter, again, trouble| Event::Deliver {
                letter,
                again,
                trouble,
            };
            if trouble.is_some() {
                events.push(event(*letter, *again, None));
            }
            if *again {
                events.push(event(*letter, false, *trouble));
            }
            if *letter > 0 {
                events.push(event(0, *again, *trouble));
            }
            events
        }
        Event::Join {
            donor,
            joiner,
            beside: Some(change),
        } => {
            let changes = simpler_changes(schema, change).into_iter().map(Some);
            (std::iter::once(None).chain(changes))
                .map(|beside| Event::Join {
                    donor: *donor,
                    joiner: *joiner,
                    beside,
                })
                .collect()
        }
        _ => vec![],
    }
}

fn simpler_changes(schema: &Schema, change: &Change) -> Vec<Change> {
    let mut changes = Vec::new();
    let steps = change.steps();
    for number in 0..steps.len() {
        let mut shorter = Vec::new();
        if steps.len() > 1 {
            let mut steps = steps.to_vec();
            steps.remove(number);
            shorter.push(steps);
        }
        for part in simpler_steps(&steps[number]) {
            let mut steps = steps.to_vec();
            steps[number] = part;
            shorter.push(steps);
        }
        changes.extend((shorter.into_iter()).filter_map(|s| Change::new(schema, s).ok()));
    }
    changes
}

fn simpler_steps(step: &Step) -> Vec<Step> {
    let mut steps = Vec::new();
    for at in 0..step.set.len() {
        let mut step = step.clone();
        step.set.remove(at);
        steps.push(step);
    }
    for at in 0..step.add.len() {
        let mut step = step.clone();
        step.add.remove(at);
        steps.push(step);
    }
    for at in 0..step.expect.len() {
        let mut step = step.clone();
        step.expect.remove(at);
        steps.push(step);
    }
    steps
}

/// The script as a test for `world.rs`.
pub fn rust_test(seed: u64, store: StoreKind, script: &Script) -> String {
    let mut out = String::new();
    let Script {
        devices,
        home,
        end,
        latest_first,
        unjoined,
        owner,
        second,
        events,
    } = script;
    let store_name = store.name();
    // Writing into a string never fails.
    let _ = write!(
        out,
        "/// From seed {seed}.\n#[test]\nfn seed_{seed}_{store_name}() {{\n    \
         let script = Script {{ devices: {devices}, home: {home}, end: End::{end:?}, \
         latest_first: {latest_first}, unjoined: {unjoined:?}, owner: {owner:?}, \
         second: {second:?}, events: vec![\n"
    );
    for event in events {
        let _ = match event {
            Event::Change {
                device,
                change,
                trouble,
            } => {
                writeln!(
                    out,
                    "        Event::Change {{ device: {device}, change: {}, trouble: {} }},",
                    rust_change(change),
                    rust_trouble(trouble)
                )
            }
            Event::Join {
                donor,
                joiner,
                beside: Some(change),
            } => writeln!(
                out,
                "        Event::Join {{ donor: {donor}, joiner: {joiner}, beside: Some({}) }},",
                rust_change(change)
            ),
            Event::Deliver {
                letter,
                again,
                trouble,
            } => writeln!(
                out,
                "        Event::Deliver {{ letter: {letter}, again: {again}, trouble: {} }},",
                rust_trouble(trouble)
            ),
            // These are printed as they are written.
            _ => writeln!(out, "        Event::{event:?},"),
        };
    }
    let _ = write!(
        out,
        "    ] }};\n    replay(StoreKind::{store:?}, &tables::schema(), &script).unwrap();\n}}\n"
    );
    out
}

fn rust_change(change: &Change) -> String {
    let steps: Vec<_> = change.steps().iter().map(rust_step).collect();
    let steps = steps.join(",\n            ");
    format!("change(vec![\n            {steps},\n        ])")
}

fn rust_trouble(trouble: &Option<Trouble>) -> String {
    match trouble {
        None => "None".into(),
        Some(Trouble::Crash(moment)) => format!("Some(Trouble::Crash(Moment::{moment:?}))"),
        Some(Trouble::Failure(calls)) => format!("Some(Trouble::Failure({calls}))"),
    }
}

fn rust_step(step: &Step) -> String {
    let key: Vec<_> = step.key.0.iter().map(rust_value).collect();
    let values = |values: &[(ColumnNo, Value)]| {
        let values: Vec<_> = (values.iter())
            .map(|(no, value)| format!("({no:?}, {})", rust_value(value)))
            .collect();
        format!("vec![{}]", values.join(", "))
    };
    let op = match step.op {
        Op::Insert => "Op::Insert",
        Op::Update => "Op::Update",
        Op::Delete => "Op::Delete",
    };
    format!(
        "Step {{ table: {:?}, key: Key(vec![{}]), op: {op}, set: {}, add: vec!{:?}, expect: {} }}",
        step.table,
        key.join(", "),
        values(&step.set),
        step.add,
        values(&step.expect)
    )
}

fn rust_value(value: &Value) -> String {
    match value {
        Value::Text(text) => format!("Value::Text({text:?}.into())"),
        Value::Bytes(bytes) => format!("Value::Bytes(vec!{bytes:?})"),
        Value::Float32(number) => {
            format!("Value::Float32(f32::from_bits({:#x}))", number.to_bits())
        }
        Value::Float64(number) => {
            format!("Value::Float64(f64::from_bits({:#x}))", number.to_bits())
        }
        // `Bool(true)` and so on.
        _ => format!("Value::{value:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn few_steps_are_left_of_a_failing_run() {
        let steps = Seeded::some(&mut Rng::new(1), 40);
        let (first, second) = (steps[7].seed, steps[30].seed);
        let result = Seeded::play(steps.clone(), |steps| {
            let has = |seed| steps.iter().any(|step| step.seed == seed);
            if has(first) && has(second) {
                let calm = steps.iter().filter(|step| step.calm).count();
                return Err(format!("{} steps, {calm} of them calm", steps.len()));
            }
            Ok(())
        });
        let err = result.unwrap_err();
        assert!(err.starts_with("40 steps, 0 of them calm"), "{err}");
        let short = "2 of 40 steps are enough:\n2 steps, 2 of them calm";
        assert!(err.ends_with(short), "{err}");

        let mut turns = 0;
        let result = Seeded::play(steps, |_| {
            turns += 1;
            if turns == 1 {
                Err("once".into())
            } else {
                Ok(())
            }
        });
        assert!(result.unwrap_err().contains("did not fail again"));
    }
}
