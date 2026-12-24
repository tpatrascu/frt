//! Makes a failing script short, and prints it as a test.

use std::fmt::Write as _;

use frt_sync::change::{Change, Op, Step};
use frt_sync::schema::{ColumnNo, Schema};
use frt_sync::value::Value;

use crate::files::Trouble;
use crate::store::StoreKind;
use crate::world::{Event, Script};

/// Leave out as much as possible while it still fails. `attempt` runs a script and returns its
/// failure. Returns the last failure too, or none if not even the whole script fails.
pub fn shorten(
    schema: &Schema,
    script: Script,
    attempt: impl Fn(&Script) -> Option<String>,
) -> (Script, Option<String>) {
    let Some(failure) = attempt(&script) else {
        return (script, None);
    };
    // Each attempt can panic, and the first one has said enough.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut size = script.events.len().div_ceil(2);
    let mut best = Best {
        script,
        failure,
        attempt,
    };
    while size > 1 {
        best.leave_out(size);
        size = size.div_ceil(2);
    }
    while best.leave_out(1) || best.simplify(schema) {}
    std::panic::set_hook(hook);
    (best.script, Some(best.failure))
}

/// The shortest script so far that fails.
struct Best<F> {
    script: Script,
    failure: String,
    attempt: F,
}

impl<F: Fn(&Script) -> Option<String>> Best<F> {
    /// Take another script if it fails too.
    fn replace(&mut self, change: impl FnOnce(&mut Vec<Event>)) -> bool {
        let mut script = self.script.clone();
        change(&mut script.events);
        let Some(failure) = (self.attempt)(&script) else {
            return false;
        };
        (self.script, self.failure) = (script, failure);
        true
    }

    /// Try to leave out `size` events at each place. Returns whether it is shorter now.
    fn leave_out(&mut self, size: usize) -> bool {
        let before = self.script.events.len();
        let mut at = 0;
        while at < self.script.events.len() {
            let end = self.script.events.len().min(at + size);
            if !self.replace(|events| drop(events.drain(at..end))) {
                at += size;
            }
        }
        self.script.events.len() < before
    }

    /// Try to leave out parts of each event. Returns whether something is simpler now.
    fn simplify(&mut self, schema: &Schema) -> bool {
        let mut any = false;
        for at in 0..self.script.events.len() {
            while (simpler(schema, &self.script.events[at]).into_iter())
                .any(|event| self.replace(|events| events[at] = event))
            {
                any = true;
            }
        }
        any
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
                for steps in shorter {
                    if let Ok(change) = Change::new(schema, steps) {
                        add(change, *trouble);
                    }
                }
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
        _ => vec![],
    }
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
        star,
        latest_first,
        events,
    } = script;
    let store_name = store.name();
    // Writing into a string never fails.
    let _ = write!(
        out,
        "/// From seed {seed}.\n#[test]\nfn seed_{seed}_{store_name}() {{\n    \
         let script = Script {{ devices: {devices}, home: {home}, star: {star}, \
         latest_first: {latest_first}, events: vec![\n"
    );
    for event in events {
        let _ = match event {
            Event::Change {
                device,
                change,
                trouble,
            } => {
                let steps: Vec<_> = change.steps().iter().map(rust_step).collect();
                writeln!(
                    out,
                    "        Event::Change {{ device: {device}, change: change(vec![\n            \
                     {},\n        ]), trouble: {} }},",
                    steps.join(",\n            "),
                    rust_trouble(trouble)
                )
            }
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
