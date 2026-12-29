//! One test for each rule of [`crate::ordered`]. The random runs in `frt-sim` mix them.

use std::collections::BTreeMap;

use crate::apply::{Outcome, Reason};
use crate::change::{Change, Step};
use crate::crypto::{DeviceKey, DeviceSecret, EpochKey, PersonSecret, SpaceTag};
use crate::errors::{Error, Result, Stop};
use crate::governance::{DeviceRecord, GovOp, LogPayload, Role, SignedGovOp};
use crate::hash::LtHash16;
use crate::identity::DeviceCert;
use crate::ordered::{Entry, MAX_PORTION_ROW_BYTES, MIN_PORTION, Member, Taken};
use crate::schema::Schema;
use crate::test_tables::{
    NOTE, TASKS, TITLE, VOTES, delete, insert, schema, task, task_key, text, update,
};
use crate::tx::{Limit, OutboxState, RowChange, Tx};
use crate::tx_mem::MemTx;
use crate::value::{Row, Value, row_bytes};

pub(crate) struct Roster {
    home_person: PersonSecret,
    home_dev: DeviceSecret,
    me_person: PersonSecret,
    me_dev: DeviceSecret,
    other_person: PersonSecret,
    other_dev: DeviceSecret,
    reader_person: PersonSecret,
    reader_dev: DeviceSecret,
    epoch_key: EpochKey,
}

impl Roster {
    pub(crate) fn new() -> Self {
        Self {
            home_person: PersonSecret::from_seed([1; 32]),
            home_dev: DeviceSecret::from_seed([11; 32]),
            me_person: PersonSecret::from_seed([2; 32]),
            me_dev: DeviceSecret::from_seed([12; 32]),
            other_person: PersonSecret::from_seed([3; 32]),
            other_dev: DeviceSecret::from_seed([13; 32]),
            reader_person: PersonSecret::from_seed([4; 32]),
            reader_dev: DeviceSecret::from_seed([14; 32]),
            epoch_key: EpochKey::from_bytes([0x55; 32]),
        }
    }

    pub(crate) fn home(&self) -> DeviceKey {
        self.home_dev.public()
    }

    pub(crate) fn me(&self) -> DeviceKey {
        self.me_dev.public()
    }

    pub(crate) fn other(&self) -> DeviceKey {
        self.other_dev.public()
    }

    fn reader(&self) -> DeviceKey {
        self.reader_dev.public()
    }

    pub(crate) fn init<T: Tx>(&self, member: &Member<'_>, tx: &mut T) {
        let members = BTreeMap::from([
            (self.home_person.public(), Role::Owner),
            (self.me_person.public(), Role::Writer),
            (self.other_person.public(), Role::Writer),
            (self.reader_person.public(), Role::Reader),
        ]);
        let devices = vec![
            DeviceRecord::from_cert(DeviceCert::for_device(&self.home_person, &self.home_dev)),
            DeviceRecord::from_cert(DeviceCert::for_device(&self.me_person, &self.me_dev)),
            DeviceRecord::from_cert(DeviceCert::for_device(&self.other_person, &self.other_dev)),
            DeviceRecord::from_cert(DeviceCert::for_device(
                &self.reader_person,
                &self.reader_dev,
            )),
        ];
        member
            .create_with_roster(tx, self.home(), members, devices, self.epoch_key.clone())
            .unwrap();
    }
}

struct Test<'a> {
    roster: Roster,
    member: Member<'a>,
    tx: MemTx<'a>,
}

fn change(steps: Vec<Step>) -> Change {
    Change::new(&schema(), steps).unwrap()
}

fn data_payload(steps: Vec<Step>) -> LogPayload {
    LogPayload::Data(change(steps))
}

fn entry(device: DeviceKey, device_number: u64, steps: Vec<Step>) -> Entry {
    Entry::data(device, device_number, change(steps))
}

impl<'a> Test<'a> {
    fn new(schema: &'a Schema, pick: fn(&Roster) -> DeviceKey) -> Self {
        let roster = Roster::new();
        let device = pick(&roster);
        let member = Member {
            schema,
            space: 7,
            device,
        };
        let mut tx = MemTx::new(schema);
        roster.init(&member, &mut tx);
        Self { roster, member, tx }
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
    fn log(&self) -> Vec<(DeviceKey, u64, bool)> {
        let entries = self.tx.log(1, Limit::NONE).unwrap().into_iter();
        entries
            .map(|entry| (entry.device, entry.device_number, entry.applied))
            .collect()
    }

    /// Whether the LtHash16 of the rows is the one of exactly these.
    fn confirmed(&self, rows: &[Row]) -> bool {
        let expected = LtHash16::of(rows.iter().map(|row| (TASKS, row)));
        self.tx.meta().unwrap().unwrap().row_lthash == expected
    }

    /// Run something that must change nothing.
    fn unchanged<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        let read = |test: &Self| {
            let tx = &test.tx;
            let records = (
                tx.meta(),
                tx.outbox(),
                tx.log(1, Limit::NONE),
                tx.seen(),
                tx.members(),
                tx.devices(),
            );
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
    let mut test = Test::new(&schema, Roster::me);
    let me = test.roster.me();
    assert!(test.local(vec![insert(1, "a")]));
    assert!(test.local(vec![update(1, &[(TITLE, text("b"))])]));
    assert_eq!(test.title(1), Some(text("b")));
    assert_eq!(test.outbox(), [(1, true), (2, true)]);
    assert_eq!(test.log(), []);
    assert!(test.confirmed(&[]));

    let first = entry(me, 1, vec![insert(1, "a")]);
    assert_eq!(test.receive(1, &[first]), Ok(Taken::UpTo(1)));
    assert_eq!(test.title(1), Some(text("b")));
    assert_eq!(test.outbox(), [(2, true)]);
    assert_eq!(test.log(), [(me, 1, true)]);
    assert!(test.confirmed(&[task(1, "a", 0)]));
}

#[test]
fn a_change_that_does_not_apply_here_gets_no_number() {
    let schema = schema();
    for pick in [Roster::home as fn(&Roster) -> DeviceKey, Roster::me] {
        let mut test = Test::new(&schema, pick);
        assert!(!test.unchanged(|test| test.local(vec![delete(1)])));
        assert!(test.local(vec![insert(1, "a")]));
        assert_eq!(test.tx.meta().unwrap().unwrap().next_number, 2);
    }
}

#[test]
fn own_changes_on_the_home_are_confirmed_at_once() {
    let schema = schema();
    let mut test = Test::new(&schema, Roster::home);
    let home = test.roster.home();
    assert!(test.local(vec![insert(1, "a")]));
    assert!(test.local(vec![insert(2, "b")]));
    assert_eq!(test.outbox(), []);
    assert_eq!(test.log(), [(home, 1, true), (home, 2, true)]);
    assert!(test.confirmed(&[task(1, "a", 0), task(2, "b", 0)]));
}

#[test]
fn the_home_orders_each_change_once_and_without_gaps() {
    let schema = schema();
    let mut test = Test::new(&schema, Roster::home);
    let me = test.roster.me();
    let changes = [
        data_payload(vec![insert(1, "a")]),
        data_payload(vec![insert(1, "b")]),
        data_payload(vec![insert(2, "b")]),
    ];
    let order = |test: &mut Test, first, changes: &[LogPayload]| {
        test.member.order(&mut test.tx, me, first, changes).unwrap()
    };
    let gap = test.unchanged(|test| order(test, 2, &changes[1..]));
    assert_eq!(gap, Taken::Gap { next: 1 });
    assert_eq!(order(&mut test, 1, &changes[..2]), Taken::UpTo(2));
    // Again, the first two are known.
    assert_eq!(order(&mut test, 1, &changes), Taken::UpTo(3));
    let known = test.unchanged(|test| order(test, 1, &changes));
    assert_eq!(known, Taken::UpTo(3));
    // The second one does not apply, but has its place.
    assert_eq!(test.log(), [(me, 1, true), (me, 2, false), (me, 3, true)]);
    assert!(test.confirmed(&[task(1, "a", 0), task(2, "b", 0)]));
}

#[test]
fn a_blocked_change_stays_and_can_apply_in_the_end() {
    let schema = schema();
    let mut test = Test::new(&schema, Roster::me);
    let me = test.roster.me();
    let other = test.roster.other();
    let start = entry(other, 1, vec![insert(1, "a")]);
    test.receive(1, &[start]).unwrap();
    let mut mine = update(1, &[(VOTES, Value::Int64(5))]);
    mine.expect = vec![(TITLE, text("a"))];
    assert!(test.local(vec![mine.clone()]));
    assert!(test.local(vec![insert(2, "z")]));

    let rename = entry(other, 2, vec![update(1, &[(TITLE, text("b"))])]);
    test.receive(2, &[rename]).unwrap();
    assert_eq!(test.outbox(), [(1, false), (2, true)]);
    assert_eq!(test.title(1), Some(text("b")));

    // Whoever renamed the task takes it back, so our change applies after all.
    let back = entry(other, 3, vec![update(1, &[(TITLE, text("a"))])]);
    test.receive(3, &[back]).unwrap();
    assert_eq!(test.outbox(), [(1, true), (2, true)]);
    test.receive(4, &[entry(me, 1, vec![mine])]).unwrap();
    assert_eq!(test.outbox(), [(2, true)]);
    assert_eq!(test.log()[3], (me, 1, true));
    assert!(test.confirmed(&[task(1, "a", 5)]));
}

#[test]
fn own_changes_are_repeated_on_top_of_new_entries() {
    let schema = schema();
    let mut test = Test::new(&schema, Roster::me);
    let other = test.roster.other();
    let start = entry(other, 1, vec![insert(1, "a"), insert(2, "b")]);
    test.receive(1, &[start]).unwrap();
    // Each of them needs the one before.
    for title in ["c", "d", "e"] {
        let step = update(1, &[(TITLE, text(title))]);
        assert!(test.local(vec![step]));
    }
    // The other device takes "e", which has been free in the log so far, and votes for our task.
    let vote = update(1, &[(VOTES, Value::Int64(9))]);
    let taken = entry(other, 2, vec![update(2, &[(TITLE, text("e"))]), vote]);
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
    let mut test = Test::new(&schema, Roster::me);
    let other = test.roster.other();
    let entries: Vec<_> = (1..=4)
        .map(|id| entry(other, id, vec![insert(id, &id.to_string())]))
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
    let mut test = Test::new(&schema, Roster::me);
    let me = test.roster.me();
    let other = test.roster.other();
    test.local(vec![insert(1, "a")]);
    let first = entry(other, 1, vec![insert(3, "c")]);
    test.receive(1, &[first]).unwrap();
    let twice = |device, number| Err(Error::Stop(Stop::NumberUsedTwice { device, number }));
    let missing = |device, number| Err(Error::Stop(Stop::NumberMissing { device, number }));
    let good = entry(other, 2, vec![insert(4, "d")]);
    for (wrong, error) in [
        // The own change has other content in the log.
        (entry(me, 1, vec![insert(1, "b")]), twice(me, 1)),
        (entry(other, 2, vec![insert(5, "e")]), twice(other, 2)),
        (entry(other, 4, vec![insert(5, "e")]), missing(other, 3)),
        (entry(me, 2, vec![insert(5, "e")]), missing(me, 1)),
    ] {
        let entries = [good.clone(), wrong];
        assert_eq!(test.unchanged(|test| test.receive(2, &entries)), error);
    }
    // Never given out by this copy of the device.
    let own = [
        entry(me, 1, vec![insert(1, "a")]),
        entry(me, 2, vec![insert(2, "b")]),
    ];
    assert_eq!(test.unchanged(|test| test.receive(2, &own)), twice(me, 2));
    assert_eq!(test.receive(2, &own[..1]), Ok(Taken::UpTo(2)));
}

#[test]
fn a_change_of_another_space_never_applies() {
    let schema = schema();
    let mut other_step = insert(1, "a");
    other_step.key.0[0] = Value::UInt64(8);
    let steps = vec![insert(2, "b"), other_step];

    let mut test = Test::new(&schema, Roster::me);
    let other = test.roster.other();
    let local = change(steps.clone());
    let outcome = test.unchanged(|test| test.member.local(&mut test.tx, &local));
    let reason = Reason::OtherSpace { step: 1 };
    assert_eq!(outcome, Ok(Outcome::DoesNotApply(reason)));
    test.receive(1, &[entry(other, 1, steps)]).unwrap();
    assert_eq!(test.log(), [(other, 1, false)]);
    assert_eq!(test.title(2), None);
}

#[test]
fn many_entries_are_taken_in_portions() {
    let schema = schema();
    let mut test = Test::new(&schema, Roster::me);
    let other = test.roster.other();
    let entries: Vec<_> = (1..=2 * MIN_PORTION as u64 + 30)
        .map(|id| entry(other, id, vec![insert(id, &id.to_string())]))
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
    for (is_home, pick) in [
        (true, Roster::home as fn(&Roster) -> DeviceKey),
        (false, Roster::me),
    ] {
        let mut test = Test::new(&schema, pick);
        let other = test.roster.other();
        for id in 1..=6 {
            let steps = vec![insert(id, &id.to_string()), {
                update(id, &[(NOTE, text(&long))])
            }];
            let taken = if is_home {
                let changes = [data_payload(steps)];
                (test.member).order(&mut test.tx, other, id, &changes)
            } else {
                test.receive(id, &[entry(other, id, steps)])
            };
            assert_eq!(taken, Ok(Taken::UpTo(id)));
        }
        let small = |id: u64| vec![update(id, &[(TITLE, text(&format!("x{id}")))])];
        // The last one does not apply, but reads a row too.
        let mut steps: Vec<_> = (1..=6).map(small).collect();
        steps[4].push(insert(5, "a"));
        let take = |test: &mut Test| {
            if is_home {
                let changes: Vec<_> = steps.iter().cloned().map(data_payload).collect();
                (test.member).order(&mut test.tx, other, 7, &changes)
            } else {
                let entries: Vec<_> = (7..).zip(steps.clone()).collect();
                let entries = entries
                    .into_iter()
                    .map(|(no, steps)| entry(other, no, steps));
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
    let mut test = Test::new(&schema, Roster::me);
    let other = test.roster.other();
    let changes = [data_payload(vec![insert(1, "a")])];
    let cert = DeviceCert::for_device(&test.roster.home_person, &test.roster.home_dev);
    let key = test.roster.epoch_key.clone();
    test.unchanged(|test| {
        let member = test.member;
        let result = member.order(&mut test.tx, other, 1, &changes);
        assert!(matches!(result, Err(Error::Bug(_))));
        assert!(matches!(
            member.create(&mut test.tx, member.device, cert, key),
            Err(Error::Bug(_))
        ));
    });
    let mut nowhere = MemTx::new(&schema);
    let result = test
        .member
        .local(&mut nowhere, &change(vec![insert(1, "a")]));
    assert!(matches!(result, Err(Error::Bug(_))));
}

/// Its files are an old copy, and others still have the rest of the log.
#[test]
fn the_home_takes_back_entries_and_continues_after_its_own_numbers() {
    let schema = schema();
    let mut home = Test::new(&schema, Roster::home);
    let home_key = home.roster.home();
    let other = home.roster.other();
    assert!(home.local(vec![insert(1, "a")]));
    let lost = [
        entry(other, 1, vec![insert(2, "b")]),
        entry(home_key, 2, vec![insert(3, "c")]),
        entry(home_key, 3, vec![insert(1, "x")]),
    ];
    assert_eq!(home.receive(2, &lost), Ok(Taken::UpTo(4)));
    assert_eq!(home.outbox(), []);
    assert_eq!(home.log()[3], (home_key, 3, false));
    assert!(home.confirmed(&[task(1, "a", 0), task(2, "b", 0), task(3, "c", 0)]));
    assert!(home.local(vec![delete(1)]));
    assert_eq!(home.log()[4], (home_key, 4, true));
}

#[test]
fn a_stopped_space_can_be_read_but_not_changed() {
    let schema = schema();
    let stop = Stop::HistoriesDiffer { number: 1 };
    for pick in [Roster::home as fn(&Roster) -> DeviceKey, Roster::me] {
        let mut test = Test::new(&schema, pick);
        let other = test.roster.other();
        assert!(test.local(vec![insert(1, "a")]));
        test.member.stop(&mut test.tx, stop).unwrap();
        test.unchanged(|test| {
            let stopped = Err(Error::Stop(stop));
            let first = entry(other, 1, vec![insert(2, "b")]);
            assert_eq!(test.receive(1, &[first]), stopped);
            let local = test.member.local(&mut test.tx, &change(vec![delete(1)]));
            assert_eq!(local, Err(Error::Stop(stop)));
            assert_eq!(test.title(1), Some(text("a")));
        });
    }
}

/// Phase C exit check: a Reader's change is refused both locally and in the log identically everywhere.
#[test]
fn reader_change_is_refused_locally_and_in_log() {
    let schema = schema();
    let mut reader = Test::new(&schema, Roster::reader);
    let local = reader.unchanged(|t| t.member.local(&mut t.tx, &change(vec![insert(1, "x")])));
    assert_eq!(local, Ok(Outcome::DoesNotApply(Reason::NotAllowed)));

    let mut home = Test::new(&schema, Roster::home);
    let mut peer = Test::new(&schema, Roster::me);
    let reader_key = home.roster.reader();

    let payload = [data_payload(vec![insert(1, "x")])];
    assert_eq!(
        home.member.order(&mut home.tx, reader_key, 1, &payload),
        Ok(Taken::UpTo(1))
    );
    assert_eq!(home.log(), [(reader_key, 1, false)]);
    assert_eq!(home.title(1), None);

    let log_entry = entry(reader_key, 1, vec![insert(1, "x")]);
    assert_eq!(peer.receive(1, &[log_entry]), Ok(Taken::UpTo(1)));
    assert_eq!(peer.log(), [(reader_key, 1, false)]);
    assert_eq!(peer.title(1), None);
    assert_eq!(
        home.tx.meta().unwrap().unwrap().row_lthash,
        peer.tx.meta().unwrap().unwrap().row_lthash
    );
}

/// Phase C exit check: demoting a Writer to Reader at log #50 applies #49 and refuses #51 everywhere.
#[test]
fn demoting_writer_at_log_50_applies_49_and_refuses_51_everywhere() {
    let schema = schema();
    let mut home = Test::new(&schema, Roster::home);
    let mut peer = Test::new(&schema, Roster::me);
    let other = home.roster.other();
    let other_person = home.roster.other_person.public();
    let home_key = home.roster.home();

    let mut all_entries = Vec::new();
    // 1..=49: Writer `other` inserts tasks 1..=49.
    for i in 1..=49u64 {
        let e = entry(other, i, vec![insert(i, &format!("t{i}"))]);
        all_entries.push(e);
    }
    // #50: Owner demotes `other_person` to Reader.
    let demote = SignedGovOp::sign(
        7,
        &home.roster.home_person,
        home_key,
        1,
        GovOp::SetRole {
            person: other_person,
            role: Role::Reader,
        },
    );
    all_entries.push(Entry::governance(home_key, 1, demote.clone()));
    // #51: `other` attempts task 51 after demotion -> MUST NOT APPLY!
    all_entries.push(entry(other, 50, vec![insert(51, "t51")]));

    // Apply on home via order + local_gov + order.
    let before_payloads: Vec<_> = (1..=49u64)
        .map(|i| data_payload(vec![insert(i, &format!("t{i}"))]))
        .collect();
    home.member
        .order(&mut home.tx, other, 1, &before_payloads)
        .unwrap();
    assert!(home.member.local_gov(&mut home.tx, &demote).unwrap());
    home.member
        .order(
            &mut home.tx,
            other,
            50,
            &[data_payload(vec![insert(51, "t51")])],
        )
        .unwrap();

    // Apply all 51 entries in one batch on peer via receive.
    assert_eq!(peer.receive(1, &all_entries), Ok(Taken::UpTo(51)));

    // Both agree: #49 applied, #50 applied (demotion), #51 refused!
    assert_eq!(home.log(), peer.log());
    assert!(home.log()[48].2);
    assert!(home.log()[49].2);
    assert!(!home.log()[50].2);
    assert_eq!(home.title(49), Some(text("t49")));
    assert_eq!(peer.title(49), Some(text("t49")));
    assert_eq!(home.title(51), None);
    assert_eq!(peer.title(51), None);
    assert_eq!(
        home.tx.meta().unwrap().unwrap().row_lthash,
        peer.tx.meta().unwrap().unwrap().row_lthash
    );
}

/// Phase C exit check: removing the last Owner is refused everywhere; a person can add and revoke
/// their own devices without an owner.
#[test]
fn last_owner_protected_and_self_device_add_revoke_works_without_owner() {
    let schema = schema();
    let mut home = Test::new(&schema, Roster::home);
    let mut peer = Test::new(&schema, Roster::me);
    let home_key = home.roster.home();
    let me_key = home.roster.me();

    // Trying to remove or demote the last owner is refused locally AND in the log.
    let remove_last = SignedGovOp::sign(
        7,
        &home.roster.home_person,
        home_key,
        1,
        GovOp::RemoveMember {
            person: home.roster.home_person.public(),
            new_tag: SpaceTag([2; 32]),
        },
    );
    assert!(!home.member.local_gov(&mut home.tx, &remove_last).unwrap());
    // Even if somehow placed in a received log entry, peer refuses it deterministically.
    assert_eq!(
        peer.receive(1, &[Entry::governance(home_key, 1, remove_last.clone())]),
        Ok(Taken::UpTo(1))
    );
    assert!(!peer.log()[0].2);
    assert_eq!(
        peer.tx
            .members()
            .unwrap()
            .get(&home.roster.home_person.public()),
        Some(&Role::Owner)
    );

    // Non-owner `me` adds and revokes their own second device without any owner involvement.
    let me_dev2 = DeviceSecret::from_seed([99; 32]);
    let add_dev2 = SignedGovOp::sign(
        7,
        &home.roster.me_person,
        me_key,
        1,
        GovOp::AddDevice {
            cert: DeviceCert::for_device(&home.roster.me_person, &me_dev2),
        },
    );
    let revoke_dev2 = SignedGovOp::sign(
        7,
        &home.roster.me_person,
        me_key,
        2,
        GovOp::RemoveDevice {
            person: home.roster.me_person.public(),
            device: me_dev2.public(),
            new_tag: SpaceTag([2; 32]),
        },
    );

    home.member
        .order(
            &mut home.tx,
            me_key,
            1,
            &[
                LogPayload::Governance(Box::new(add_dev2)),
                LogPayload::Governance(Box::new(revoke_dev2)),
            ],
        )
        .unwrap();
    assert_eq!(home.log(), [(me_key, 1, true), (me_key, 2, true)]);
    assert_eq!(home.tx.meta().unwrap().unwrap().epoch, 2);
    assert!(!home.tx.devices().unwrap()[&me_dev2.public()].active);
}
