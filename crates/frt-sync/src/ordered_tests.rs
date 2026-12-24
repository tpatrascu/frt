//! One test for each rule of [`crate::ordered`]. The random runs in `frt-sim` mix them.

use crate::apply::{Outcome, Reason};
use crate::change::{Change, Step};
use crate::errors::{Error, Result, Stop};
use crate::hash::RowSum;
use crate::ordered::{Entry, MAX_PORTION_ROW_BYTES, MIN_PORTION, Member, Taken};
use crate::schema::Schema;
use crate::test_tables::{
    NOTE, TASKS, TITLE, VOTES, delete, insert, schema, task, task_key, text, update,
};
use crate::tx::{DeviceId, Limit, OutboxState, RowChange, Tx};
use crate::tx_mem::MemTx;
use crate::value::{Row, Value, row_bytes};

const HOME: DeviceId = DeviceId(1);
const ME: DeviceId = DeviceId(2);
const OTHER: DeviceId = DeviceId(3);

struct Test<'a> {
    member: Member<'a>,
    tx: MemTx<'a>,
}

fn change(steps: Vec<Step>) -> Change {
    Change::new(&schema(), steps).unwrap()
}

fn entry(device: DeviceId, device_number: u64, steps: Vec<Step>) -> Entry {
    Entry {
        device,
        device_number,
        change: change(steps),
    }
}

impl<'a> Test<'a> {
    fn new(schema: &'a Schema, device: DeviceId) -> Self {
        let member = Member {
            schema,
            space: 7,
            device,
        };
        let mut tx = MemTx::new(schema);
        member.create(&mut tx, HOME).unwrap();
        Self { member, tx }
    }

    fn local(&mut self, steps: Vec<Step>) -> bool {
        let outcome = self.member.local(&mut self.tx, &change(steps)).unwrap();
        matches!(outcome, Outcome::Applied(_))
    }

    fn receive(&mut self, first: u64, entries: &[Entry]) -> Result<Taken> {
        self.member.receive(&mut self.tx, first, entries)
    }

    fn title(&self, id: u64) -> Option<Value> {
        let row = self.tx.get(TASKS, &task_key(id)).unwrap()?;
        Some(row[usize::from(TITLE.0)].clone())
    }

    /// The numbers in the outbox, and whether the change applies at the moment.
    fn outbox(&self) -> Vec<(u64, bool)> {
        let entries = self.tx.outbox().unwrap().into_iter();
        entries
            .map(|entry| (entry.number, entry.state != OutboxState::Blocked))
            .collect()
    }

    /// The device, its number and the result of each entry.
    fn log(&self) -> Vec<(DeviceId, u64, bool)> {
        let entries = self.tx.log(1, Limit::NONE).unwrap().into_iter();
        entries
            .map(|entry| (entry.device, entry.device_number, entry.applied))
            .collect()
    }

    /// Whether the sum of the rows is the one of exactly these.
    fn confirmed(&self, rows: &[Row]) -> bool {
        let sum = RowSum::of(rows.iter().map(|row| (TASKS, row)));
        self.tx.meta().unwrap().unwrap().row_hash == sum.0
    }

    /// Run something that must change nothing.
    fn unchanged<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        let read = |test: &Self| {
            let tx = &test.tx;
            let records = (tx.meta(), tx.outbox(), tx.log(1, Limit::NONE), tx.seen());
            (tx.rows().clone(), records)
        };
        let before = read(self);
        let result = run(self);
        assert_eq!(read(self), before);
        result
    }
}

#[test]
fn an_own_change_waits_in_the_outbox_and_does_not_count_as_confirmed() {
    let schema = schema();
    let mut test = Test::new(&schema, ME);
    assert!(test.local(vec![insert(1, "a")]));
    assert!(test.local(vec![update(1, &[(TITLE, text("b"))])]));
    assert_eq!(test.title(1), Some(text("b")));
    assert_eq!(test.outbox(), [(1, true), (2, true)]);
    assert_eq!(test.log(), []);
    assert!(test.confirmed(&[]));

    let first = entry(ME, 1, vec![insert(1, "a")]);
    assert_eq!(test.receive(1, &[first]), Ok(Taken::UpTo(1)));
    assert_eq!(test.title(1), Some(text("b")));
    assert_eq!(test.outbox(), [(2, true)]);
    assert_eq!(test.log(), [(ME, 1, true)]);
    assert!(test.confirmed(&[task(1, "a", 0)]));
}

#[test]
fn a_change_that_does_not_apply_here_gets_no_number() {
    let schema = schema();
    for device in [HOME, ME] {
        let mut test = Test::new(&schema, device);
        assert!(!test.unchanged(|test| test.local(vec![delete(1)])));
        assert!(test.local(vec![insert(1, "a")]));
        assert_eq!(test.tx.meta().unwrap().unwrap().next_number, 2);
    }
}

#[test]
fn own_changes_on_the_home_are_confirmed_at_once() {
    let schema = schema();
    let mut test = Test::new(&schema, HOME);
    assert!(test.local(vec![insert(1, "a")]));
    assert!(test.local(vec![insert(2, "b")]));
    assert_eq!(test.outbox(), []);
    assert_eq!(test.log(), [(HOME, 1, true), (HOME, 2, true)]);
    assert!(test.confirmed(&[task(1, "a", 0), task(2, "b", 0)]));
}

#[test]
fn the_home_orders_each_change_once_and_without_gaps() {
    let schema = schema();
    let mut test = Test::new(&schema, HOME);
    let changes = [
        change(vec![insert(1, "a")]),
        change(vec![insert(1, "b")]),
        change(vec![insert(2, "b")]),
    ];
    let order = |test: &mut Test, first, changes: &[Change]| {
        test.member.order(&mut test.tx, ME, first, changes).unwrap()
    };
    let gap = test.unchanged(|test| order(test, 2, &changes[1..]));
    assert_eq!(gap, Taken::Gap { next: 1 });
    assert_eq!(order(&mut test, 1, &changes[..2]), Taken::UpTo(2));
    // Again, the first two are known.
    assert_eq!(order(&mut test, 1, &changes), Taken::UpTo(3));
    let known = test.unchanged(|test| order(test, 1, &changes));
    assert_eq!(known, Taken::UpTo(3));
    // The second one does not apply, but has its place.
    assert_eq!(test.log(), [(ME, 1, true), (ME, 2, false), (ME, 3, true)]);
    assert!(test.confirmed(&[task(1, "a", 0), task(2, "b", 0)]));
}

#[test]
fn a_blocked_change_stays_and_can_apply_in_the_end() {
    let schema = schema();
    let mut test = Test::new(&schema, ME);
    let start = entry(OTHER, 1, vec![insert(1, "a")]);
    test.receive(1, &[start]).unwrap();
    let mut mine = update(1, &[(VOTES, Value::Int64(5))]);
    mine.expect = vec![(TITLE, text("a"))];
    assert!(test.local(vec![mine.clone()]));
    assert!(test.local(vec![insert(2, "z")]));

    let rename = entry(OTHER, 2, vec![update(1, &[(TITLE, text("b"))])]);
    test.receive(2, &[rename]).unwrap();
    assert_eq!(test.outbox(), [(1, false), (2, true)]);
    assert_eq!(test.title(1), Some(text("b")));

    // Whoever renamed the task takes it back, so our change applies after all.
    let back = entry(OTHER, 3, vec![update(1, &[(TITLE, text("a"))])]);
    test.receive(3, &[back]).unwrap();
    assert_eq!(test.outbox(), [(1, true), (2, true)]);
    test.receive(4, &[entry(ME, 1, vec![mine])]).unwrap();
    assert_eq!(test.outbox(), [(2, true)]);
    assert_eq!(test.log()[3], (ME, 1, true));
    assert!(test.confirmed(&[task(1, "a", 5)]));
}

#[test]
fn own_changes_are_repeated_on_top_of_new_entries() {
    let schema = schema();
    let mut test = Test::new(&schema, ME);
    let start = entry(OTHER, 1, vec![insert(1, "a"), insert(2, "b")]);
    test.receive(1, &[start]).unwrap();
    // Each of them needs the one before.
    for title in ["c", "d", "e"] {
        let step = update(1, &[(TITLE, text(title))]);
        assert!(test.local(vec![step]));
    }
    // The other device takes "e", which has been free in the log so far, and votes for our task.
    let vote = update(1, &[(VOTES, Value::Int64(9))]);
    let taken = entry(OTHER, 2, vec![update(2, &[(TITLE, text("e"))]), vote]);
    test.receive(2, &[taken]).unwrap();
    assert_eq!(test.outbox(), [(1, true), (2, true), (3, false)]);
    assert_eq!(test.title(1), Some(text("d")));
    assert_eq!(test.title(2), Some(text("e")));
    let effect = |number: usize| test.tx.outbox().unwrap()[number].state.clone();
    let expected = RowChange {
        table: TASKS,
        key: task_key(1),
        old: Some(task(1, "a", 9)),
        new: Some(task(1, "c", 9)),
    };
    assert_eq!(effect(0), OutboxState::Applied(vec![expected]));
}

#[test]
fn known_entries_are_skipped_and_gaps_refused() {
    let schema = schema();
    let mut test = Test::new(&schema, ME);
    let entries: Vec<_> = (1..=4)
        .map(|id| entry(OTHER, id, vec![insert(id, &id.to_string())]))
        .collect();
    let gap = test.unchanged(|test| test.receive(2, &entries[1..]));
    assert_eq!(gap, Ok(Taken::Gap { next: 1 }));
    assert_eq!(test.receive(1, &entries[..2]), Ok(Taken::UpTo(2)));
    assert_eq!(test.receive(1, &entries[..3]), Ok(Taken::UpTo(3)));
    let known = test.unchanged(|test| test.receive(1, &entries[..2]));
    assert_eq!(known, Ok(Taken::UpTo(3)));
    assert_eq!(test.receive(3, &entries[2..]), Ok(Taken::UpTo(4)));
    assert_eq!(test.log().len(), 4);
}

#[test]
fn a_number_with_two_changes_stops_the_space() {
    let schema = schema();
    let mut test = Test::new(&schema, ME);
    test.local(vec![insert(1, "a")]);
    let first = entry(OTHER, 1, vec![insert(3, "c")]);
    test.receive(1, &[first]).unwrap();
    let twice = |device, number| Err(Error::Stop(Stop::NumberUsedTwice { device, number }));
    let missing = |device, number| Err(Error::Stop(Stop::NumberMissing { device, number }));
    let good = entry(OTHER, 2, vec![insert(4, "d")]);
    for (wrong, error) in [
        // The own change has other content in the log.
        (entry(ME, 1, vec![insert(1, "b")]), twice(ME, 1)),
        (entry(OTHER, 2, vec![insert(5, "e")]), twice(OTHER, 2)),
        (entry(OTHER, 4, vec![insert(5, "e")]), missing(OTHER, 3)),
        (entry(ME, 2, vec![insert(5, "e")]), missing(ME, 1)),
    ] {
        let entries = [good.clone(), wrong];
        assert_eq!(test.unchanged(|test| test.receive(2, &entries)), error);
    }
    // Never given out by this copy of the device.
    let own = [
        entry(ME, 1, vec![insert(1, "a")]),
        entry(ME, 2, vec![insert(2, "b")]),
    ];
    assert_eq!(test.unchanged(|test| test.receive(2, &own)), twice(ME, 2));
    assert_eq!(test.receive(2, &own[..1]), Ok(Taken::UpTo(2)));
}

#[test]
fn a_change_of_another_space_never_applies() {
    let schema = schema();
    let mut other = insert(1, "a");
    other.key.0[0] = Value::UInt64(8);
    let steps = vec![insert(2, "b"), other];

    let mut test = Test::new(&schema, ME);
    let local = change(steps.clone());
    let outcome = test.unchanged(|test| test.member.local(&mut test.tx, &local));
    let reason = Reason::OtherSpace { step: 1 };
    assert_eq!(outcome, Ok(Outcome::DoesNotApply(reason)));
    test.receive(1, &[entry(OTHER, 1, steps)]).unwrap();
    assert_eq!(test.log(), [(OTHER, 1, false)]);
    assert_eq!(test.title(2), None);
}

#[test]
fn many_entries_are_taken_in_portions() {
    let schema = schema();
    let mut test = Test::new(&schema, ME);
    let entries: Vec<_> = (1..=2 * MIN_PORTION as u64 + 30)
        .map(|id| entry(OTHER, id, vec![insert(id, &id.to_string())]))
        .collect();
    let portion = MIN_PORTION as u64;
    assert_eq!(test.receive(1, &entries), Ok(Taken::UpTo(portion)));
    // With more own changes, a portion is as large as their number.
    let own = portion + 20;
    for id in 0..own {
        assert!(test.local(vec![insert(1_000 + id, &format!("x{id}"))]));
    }
    let next = Ok(Taken::UpTo(portion + own));
    assert_eq!(test.receive(1, &entries), next);
    let all = entries.len() as u64;
    assert_eq!(test.receive(1, &entries), Ok(Taken::UpTo(all)));
    assert_eq!(test.log().len(), entries.len());
}

/// Short changes to long rows. Each reads and writes about 8 MB.
#[test]
fn a_transaction_takes_no_more_after_too_many_bytes_of_rows() {
    let schema = schema();
    let long = "x".repeat(3_900_000);
    for device in [HOME, ME] {
        let mut test = Test::new(&schema, device);
        for id in 1..=6 {
            let steps = vec![insert(id, &id.to_string()), {
                update(id, &[(NOTE, text(&long))])
            }];
            let taken = if device == HOME {
                let changes = [change(steps)];
                (test.member).order(&mut test.tx, OTHER, id, &changes)
            } else {
                test.receive(id, &[entry(OTHER, id, steps)])
            };
            assert_eq!(taken, Ok(Taken::UpTo(id)));
        }
        let small = |id: u64| vec![update(id, &[(TITLE, text(&format!("x{id}")))])];
        // The last one does not apply, but reads a row too.
        let mut steps: Vec<_> = (1..=6).map(small).collect();
        steps[4].push(insert(5, "a"));
        let take = |test: &mut Test| {
            if device == HOME {
                let changes: Vec<_> = steps.iter().cloned().map(change).collect();
                (test.member).order(&mut test.tx, OTHER, 7, &changes)
            } else {
                let entries: Vec<_> = (7..).zip(steps.clone()).collect();
                let entries = entries
                    .into_iter()
                    .map(|(no, steps)| entry(OTHER, no, steps));
                test.receive(7, &entries.collect::<Vec<_>>())
            }
        };
        let bytes = 4 * 2 * row_bytes(&vec![text(&long)]);
        assert!((MAX_PORTION_ROW_BYTES - 5_000_000..MAX_PORTION_ROW_BYTES).contains(&bytes));
        assert_eq!(take(&mut test), Ok(Taken::UpTo(11)));
        assert_eq!(take(&mut test), Ok(Taken::UpTo(12)));
        let applied: Vec<_> = test.log().iter().map(|entry| entry.2).collect();
        let expected: Vec<_> = (1..=12).map(|number| number != 11).collect();
        assert_eq!(applied, expected);
    }
}

#[test]
fn only_the_home_orders_and_a_space_begins_once() {
    let schema = schema();
    let mut test = Test::new(&schema, ME);
    let changes = [change(vec![insert(1, "a")])];
    test.unchanged(|test| {
        let member = test.member;
        let result = member.order(&mut test.tx, OTHER, 1, &changes);
        assert!(matches!(result, Err(Error::Bug(_))));
        assert!(matches!(
            member.create(&mut test.tx, ME),
            Err(Error::Bug(_))
        ));
    });
    let mut nowhere = MemTx::new(&schema);
    let result = test.member.local(&mut nowhere, &changes[0]);
    assert!(matches!(result, Err(Error::Bug(_))));
}

/// Its files are an old copy, and others still have the rest of the log.
#[test]
fn the_home_takes_back_entries_and_continues_after_its_own_numbers() {
    let schema = schema();
    let mut home = Test::new(&schema, HOME);
    assert!(home.local(vec![insert(1, "a")]));
    let lost = [
        entry(OTHER, 1, vec![insert(2, "b")]),
        entry(HOME, 2, vec![insert(3, "c")]),
        entry(HOME, 3, vec![insert(1, "x")]),
    ];
    assert_eq!(home.receive(2, &lost), Ok(Taken::UpTo(4)));
    assert_eq!(home.outbox(), []);
    assert_eq!(home.log()[3], (HOME, 3, false));
    assert!(home.confirmed(&[task(1, "a", 0), task(2, "b", 0), task(3, "c", 0)]));
    assert!(home.local(vec![delete(1)]));
    assert_eq!(home.log()[4], (HOME, 4, true));
}

#[test]
fn a_stopped_space_can_be_read_but_not_changed() {
    let schema = schema();
    let stop = Stop::HistoriesDiffer { number: 1 };
    for device in [HOME, ME] {
        let mut test = Test::new(&schema, device);
        assert!(test.local(vec![insert(1, "a")]));
        test.member.stop(&mut test.tx, stop).unwrap();
        test.unchanged(|test| {
            let stopped = Err(Error::Stop(stop));
            let first = entry(OTHER, 1, vec![insert(2, "b")]);
            assert_eq!(test.receive(1, &[first]), stopped);
            let local = test.member.local(&mut test.tx, &change(vec![delete(1)]));
            assert_eq!(local, Err(Error::Stop(stop)));
            assert_eq!(test.title(1), Some(text("a")));
        });
    }
}
