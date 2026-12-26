//! One test for each rule of [`crate::exchange`], and everything that can happen to messages on
//! their way. Every message is encoded and decoded.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};

use crate::apply::Outcome;
use crate::change::{Change, Step};
use crate::crypto::{DeviceKey, DeviceSecret, EpochKey, PersonSecret};
use crate::errors::{Error, Result, Stop};
use crate::exchange::{Outgoing, Session};
use crate::governance::{DeviceRecord, LogPayload, Role};
use crate::hash::LtHash16;
use crate::identity::DeviceCert;
use crate::message::{Changes, Entries, MESSAGE_LIMIT, Message};
use crate::ordered::{Entry, MIN_PORTION, Member};
use crate::schema::{IndexNo, Schema, TableNo};
use crate::test_tables::{
    NOTE, TASKS, TITLE, delete, insert, schema, task, task_key, text, update,
};
use crate::tx::{
    EpochRecord, Hash, InviteRecord, Limit, LogEntry, Meta, OutboxEntry, Records, RowChange, Tx,
};
use crate::tx_mem::MemTx;
use crate::value::{Key, Row, Value};

fn test_keys() -> ([PersonSecret; 3], [DeviceSecret; 3]) {
    let people = [
        PersonSecret::from_seed([1; 32]),
        PersonSecret::from_seed([2; 32]),
        PersonSecret::from_seed([3; 32]),
    ];
    let devices = [
        DeviceSecret::from_seed([11; 32]),
        DeviceSecret::from_seed([12; 32]),
        DeviceSecret::from_seed([13; 32]),
    ];
    (people, devices)
}

fn dev_home() -> DeviceKey {
    DeviceSecret::from_seed([11; 32]).public()
}
fn dev_ana() -> DeviceKey {
    DeviceSecret::from_seed([12; 32]).public()
}
fn dev_bob() -> DeviceKey {
    DeviceSecret::from_seed([13; 32]).public()
}
fn all_devs() -> [DeviceKey; 3] {
    [dev_home(), dev_ana(), dev_bob()]
}

struct Letter {
    from: DeviceKey,
    to: DeviceKey,
    bytes: Vec<u8>,
}

/// Three devices and the messages on their way. `HOME` is the home.
struct World<'a, T> {
    schema: &'a Schema,
    txs: Vec<T>,
    sessions: Vec<Session<'a>>,
    letters: VecDeque<Letter>,
}

fn index(device: DeviceKey) -> usize {
    all_devs().iter().position(|one| *one == device).unwrap()
}

fn change(steps: Vec<Step>) -> Change {
    Change::new(&schema(), steps).unwrap()
}

fn session(schema: &Schema, device: DeviceKey) -> Session<'_> {
    Session::new(Member {
        schema,
        space: 7,
        device,
    })
}

fn in_memory(schema: &Schema) -> World<'_, MemTx<'_>> {
    World::new(schema, all_devs().map(|_| MemTx::new(schema)).into())
}

impl<'a, T: Tx> World<'a, T> {
    fn new(schema: &'a Schema, mut txs: Vec<T>) -> Self {
        let (people, devices) = test_keys();
        let all = all_devs();
        let members = BTreeMap::from([
            (people[0].public(), Role::Owner),
            (people[1].public(), Role::Writer),
            (people[2].public(), Role::Writer),
        ]);
        let dev_records: Vec<DeviceRecord> = people
            .iter()
            .zip(&devices)
            .map(|(p, d)| DeviceRecord::from_cert(DeviceCert::for_device(p, d)))
            .collect();
        let epoch_key = EpochKey::from_bytes([0x55; 32]);
        for (device, tx) in all.into_iter().zip(&mut txs) {
            let member = Member {
                schema,
                space: 7,
                device,
            };
            member
                .create_with_roster(
                    tx,
                    dev_home(),
                    members.clone(),
                    dev_records.clone(),
                    epoch_key.clone(),
                )
                .unwrap();
        }
        Self {
            schema,
            txs,
            sessions: all.map(|device| session(schema, device)).into(),
            letters: VecDeque::new(),
        }
    }

    fn post(&mut self, from: DeviceKey, messages: Vec<Outgoing>) {
        for Outgoing { to, message } in messages {
            let bytes = message.encode();
            self.letters.push_back(Letter { from, to, bytes });
        }
    }

    fn connect(&mut self, a: DeviceKey, b: DeviceKey) {
        for (from, to) in [(a, b), (b, a)] {
            let at = index(from);
            let messages = self.sessions[at].connect(&self.txs[at], to).unwrap();
            self.post(from, messages);
        }
    }

    fn try_local(&mut self, device: DeviceKey, steps: Vec<Step>) -> Result<bool> {
        let at = index(device);
        let (outcome, messages) = self.sessions[at].local(&mut self.txs[at], &change(steps))?;
        self.post(device, messages);
        Ok(matches!(outcome, Outcome::Applied(_)))
    }

    fn local(&mut self, device: DeviceKey, steps: Vec<Step>) {
        assert_eq!(self.try_local(device, steps), Ok(true));
    }

    fn deliver(&mut self, letter: &Letter) -> Result<()> {
        let message = Message::decode(self.schema, &letter.bytes).unwrap();
        let at = index(letter.to);
        let answers = self.sessions[at].handle(&mut self.txs[at], letter.from, &message)?;
        self.post(letter.to, answers);
        Ok(())
    }

    /// Deliver everything, until nobody sends anything more. Returns the number of messages.
    fn settle(&mut self) -> Result<usize> {
        let mut count = 0;
        while let Some(letter) = self.letters.pop_front() {
            self.deliver(&letter)?;
            count += 1;
            assert!(count < 10_000, "the exchange does not come to rest");
        }
        Ok(count)
    }

    fn meta(&self, device: DeviceKey) -> Meta {
        self.txs[index(device)].meta().unwrap().unwrap()
    }

    fn row(&self, device: DeviceKey, id: u64) -> Option<Row> {
        self.txs[index(device)].get(TASKS, &task_key(id)).unwrap()
    }

    /// All logs have `entries` entries and are the same, and nothing waits in an outbox.
    fn assert_equal(&self, entries: u64) {
        let log = self.txs[0].log(1, Limit::NONE).unwrap();
        assert_eq!(log.len() as u64, entries);
        for (device, tx) in all_devs().into_iter().zip(&self.txs) {
            assert_eq!(tx.log(1, Limit::NONE).unwrap(), log, "{device:?}");
            assert_eq!(tx.outbox().unwrap(), [], "{device:?}");
            assert_eq!(
                self.meta(device).row_lthash,
                self.meta(dev_home()).row_lthash
            );
            assert_eq!(self.meta(device).stopped, None);
            for id in 0..10 {
                assert_eq!(
                    self.row(device, id),
                    self.row(dev_home(), id),
                    "{device:?} {id}"
                );
            }
        }
        for own in log.iter().filter(|entry| entry.applied) {
            let mut same = log.iter().filter(|entry| {
                (entry.device, entry.device_number) == (own.device, own.device_number)
            });
            assert!(same.next().is_some() && same.next().is_none());
        }
    }

    /// Everybody has made changes without the others. Two of them collide.
    fn change_apart(&mut self) {
        let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
        self.local(home, vec![insert(1, "a")]);
        self.local(home, vec![insert(2, "b")]);
        self.local(ana, vec![insert(3, "c")]);
        self.local(ana, vec![insert(1, "x")]);
        self.local(ana, vec![update(3, &[(TITLE, text("d"))])]);
        self.local(bob, vec![insert(4, "c")]);
        self.local(bob, vec![insert(5, "a")]);
    }
}

const APART: u64 = 7;

/// `HOME` – `ANA` – `BOB`, and `HOME` – `BOB`.
fn connect_all<T: Tx>(world: &mut World<T>) {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    world.connect(home, ana);
    world.connect(ana, bob);
    world.connect(bob, home);
}

fn everything_arrives<T: Tx>(world: &mut World<T>) {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    world.change_apart();
    connect_all(world);
    world.settle().unwrap();
    world.assert_equal(APART);
    assert_eq!(world.row(bob, 1), Some(task(1, "a", 0)));

    // While they are connected, changes arrive without anything else.
    world.local(ana, vec![insert(6, "f")]);
    world.local(home, vec![delete(2)]);
    world.settle().unwrap();
    world.assert_equal(APART + 2);
    assert_eq!(world.row(bob, 6), Some(task(6, "f", 0)));
}

#[test]
fn both_sides_send_at_once_and_everything_arrives() {
    let schema = schema();
    everything_arrives(&mut in_memory(&schema));
}

#[test]
fn the_same_with_fdb() {
    let schema = schema();
    let dirs = all_devs().map(|_| crate::tx_tests::TempDir::new());
    let stores = dirs.each_ref().map(crate::tx_tests::open);
    let txs = stores.iter().map(|store| store.space(7)).collect();
    everything_arrives(&mut World::new(&schema, txs));
}

/// If nobody lacks anything, a new contact costs one message in each direction.
#[test]
fn the_exchange_comes_to_rest() {
    let schema = schema();
    let mut world = in_memory(&schema);
    world.change_apart();
    connect_all(&mut world);
    world.settle().unwrap();
    connect_all(&mut world);
    assert_eq!(world.settle(), Ok(6));
    world.assert_equal(APART);
}

#[test]
fn every_message_twice() {
    let schema = schema();
    let mut world = in_memory(&schema);
    world.change_apart();
    connect_all(&mut world);
    let mut count = 0;
    while let Some(letter) = world.letters.pop_front() {
        world.deliver(&letter).unwrap();
        world.deliver(&letter).unwrap();
        count += 1;
        assert!(count < 1_000, "the exchange does not come to rest");
    }
    world.assert_equal(APART);
}

#[test]
fn the_latest_message_first() {
    let schema = schema();
    let mut world = in_memory(&schema);
    world.change_apart();
    connect_all(&mut world);
    let mut count = 0;
    while let Some(letter) = world.letters.pop_back() {
        world.deliver(&letter).unwrap();
        count += 1;
        assert!(count < 1_000, "the exchange does not come to rest");
    }
    world.assert_equal(APART);
}

/// The same content in messages with at most `size` changes or entries, each beginning with the
/// last one of the message before.
fn cut(message: Message, size: usize) -> Vec<Message> {
    let starts = |len: usize| {
        (0..len)
            .step_by(size - 1)
            .map(move |at| (at, len.min(at + size)))
    };
    match message {
        Message::Have(_) => vec![message],
        Message::Changes(all) => (starts(all.changes.len()))
            .map(|(from, to)| {
                Message::Changes(Changes {
                    first: all.first + from as u64,
                    changes: all.changes[from..to].to_vec(),
                    ..all
                })
            })
            .collect(),
        Message::Entries(all) => (starts(all.entries.len()))
            .map(|(from, to)| {
                let before = all.entries[..from].iter().fold(all.before, |hash, entry| {
                    let payload = entry.payload.encode();
                    crate::hash::after_entry(
                        hash,
                        1,
                        1,
                        entry.device,
                        entry.device_number,
                        &payload,
                    )
                });
                Message::Entries(Entries {
                    first: all.first + from as u64,
                    before,
                    entries: all.entries[from..to].to_vec(),
                    ..all
                })
            })
            .collect(),
    }
}

fn next_random(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    usize::try_from(*state >> 33).unwrap()
}

/// Any order, some messages twice, lost, or cut into other portions that overlap.
#[test]
fn messages_in_any_order_lost_repeated_and_cut() {
    let schema = schema();
    for seed in 1..=300 {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed);
        let mut world = in_memory(&schema);
        world.change_apart();
        connect_all(&mut world);
        for _ in 0..60 {
            if world.letters.is_empty() {
                break;
            }
            let at = next_random(&mut state) % world.letters.len();
            let letter = world.letters.swap_remove_back(at).unwrap();
            match next_random(&mut state) % 4 {
                0 => {}
                1 => {
                    world.deliver(&letter).unwrap();
                    world.letters.push_back(letter);
                }
                2 => {
                    let message = Message::decode(&schema, &letter.bytes).unwrap();
                    for part in cut(message, 2).into_iter().rev() {
                        let bytes = part.encode();
                        world.letters.push_back(Letter { bytes, ..letter });
                    }
                }
                _ => world.deliver(&letter).unwrap(),
            }
        }
        world.letters.clear();
        connect_all(&mut world);
        world.settle().unwrap();
        world.assert_equal(APART);
    }
}

/// Whichever message is lost, the next contact makes up for it.
#[test]
fn a_lost_message_is_made_up_for() {
    let schema = schema();
    for lost in 0.. {
        let mut world = in_memory(&schema);
        world.change_apart();
        connect_all(&mut world);
        let mut count = 0;
        while let Some(letter) = world.letters.pop_front() {
            if count != lost {
                world.deliver(&letter).unwrap();
            }
            count += 1;
        }
        connect_all(&mut world);
        world.settle().unwrap();
        world.assert_equal(APART);
        if lost >= count {
            assert!(lost > 10);
            return;
        }
    }
}

#[test]
fn entries_come_through_a_third_device() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let schema = schema();
    let mut world = in_memory(&schema);
    world.local(home, vec![insert(1, "a")]);
    world.local(bob, vec![insert(2, "b")]);
    world.connect(home, bob);
    world.settle().unwrap();
    for (a, b) in [(home, bob), (bob, home)] {
        world.sessions[index(a)].disconnect(b);
    }
    world.connect(bob, ana);
    world.settle().unwrap();
    world.assert_equal(2);

    // Bob is not the home, so Ana keeps her change until she meets it.
    world.local(ana, vec![insert(3, "c")]);
    assert_eq!(world.settle(), Ok(0));
    assert_eq!(world.txs[index(ana)].outbox().unwrap().len(), 1);
    world.connect(ana, home);
    world.settle().unwrap();
    world.assert_equal(3);
}

#[test]
fn a_message_has_a_limited_size() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    let count = MESSAGE_LIMIT.count as u64 + 20;
    for id in 0..count {
        world.local(home, vec![insert(id, &format!("h{:03}", id % 1000))]);
        world.local(ana, vec![insert(1_000 + id, &format!("a{:03}", id % 1000))]);
    }
    let large = "x".repeat(MESSAGE_LIMIT.bytes / 3);
    for id in 0..4 {
        let note = [(NOTE, text(&large))];
        world.local(home, vec![update(id, &note)]);
        world.local(ana, vec![update(1_000 + id, &note)]);
    }
    connect_all(&mut world);
    let (mut most, mut portions) = (0, 0);
    while let Some(letter) = world.letters.pop_front() {
        // Decoding refuses more than 500, or too many bytes.
        let count = match Message::decode(&schema, &letter.bytes).unwrap() {
            Message::Have(_) => 0,
            Message::Changes(changes) => changes.changes.len(),
            Message::Entries(entries) => entries.entries.len(),
        };
        most = most.max(count);
        portions += usize::from(count > 0);
        world.deliver(&letter).unwrap();
    }
    assert_eq!(most, MESSAGE_LIMIT.count);
    assert!(portions > 6);
    world.assert_equal(2 * (count + 4));
}

#[test]
fn messages_of_another_space_have_no_effect() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    world.local(home, vec![insert(1, "a")]);
    world.connect(home, ana);
    let letters = std::mem::take(&mut world.letters);
    for letter in letters {
        let Message::Have(mut have) = Message::decode(&schema, &letter.bytes).unwrap() else {
            unreachable!()
        };
        have.space = 8;
        have.log_hash = Hash([1; 32]);
        let bytes = Message::Have(have).encode();
        world.deliver(&Letter { bytes, ..letter }).unwrap();
    }
    assert_eq!(world.letters.len(), 0);
}

/// Whether the device has stopped for good, although it can still be read.
fn assert_stopped(world: &mut World<MemTx>, device: DeviceKey, stop: Stop) {
    let at = index(device);
    assert_eq!(world.meta(device).stopped, Some(stop));
    let before = world.txs[at].rows().clone();
    // Also after a restart.
    let member = Member {
        schema: world.schema,
        space: 7,
        device,
    };
    let mut again = Session::new(member);
    let tx = &mut world.txs[at];
    let local = again.local(tx, &change(vec![insert(9, "z")]));
    assert_eq!(local, Err(Error::Stop(stop)));
    assert_eq!(again.connect(tx, dev_home()), Err(Error::Stop(stop)));
    assert_eq!(*world.txs[at].rows(), before);
}

/// Deliver everything, although some have stopped.
fn settle_with_stops(world: &mut World<MemTx>) {
    let mut count = 0;
    while let Some(letter) = world.letters.pop_front() {
        match world.deliver(&letter) {
            Ok(()) | Err(Error::Stop(_)) => {}
            Err(err) => panic!("{err}"),
        }
        count += 1;
        assert!(count < 1_000, "the exchange does not come to rest");
    }
}

/// The home continued with an old copy and gave the same place in the log to something else.
#[test]
fn different_histories_stop_the_longer_log() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    for more_at_home in [0, 2] {
        let mut world = in_memory(&schema);
        world.local(home, vec![insert(1, "a")]);
        let old = world.txs[0].clone();
        world.local(home, vec![insert(2, "b")]);
        world.connect(home, ana);
        world.settle().unwrap();

        world.txs[0] = old;
        world.sessions[0] = session(&schema, home);
        world.local(home, vec![insert(3, "c")]);
        for id in 0..more_at_home {
            world.local(home, vec![insert(4 + id, &format!("{id}"))]);
        }
        let mut stops = vec![];
        world.connect(home, ana);
        settle_with_stops(&mut world);
        for device in [home, ana] {
            stops.extend(world.meta(device).stopped);
        }
        let differ = Stop::HistoriesDiffer { number: 2 };
        assert!(stops.contains(&differ), "{stops:?}");
        assert!(stops.iter().all(|stop| *stop == differ), "{stops:?}");
        let device = if world.meta(home).stopped.is_some() {
            home
        } else {
            ana
        };
        assert_stopped(&mut world, device, differ);
        assert_eq!(world.row(ana, 2), Some(task(2, "b", 0)));
        assert_eq!(world.row(ana, 3), None);
    }
}

/// Entries that continue another history are refused, even without a `Have` before.
#[test]
fn entries_of_another_history_are_not_taken() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    for (first, before) in [(2, Hash([1; 32])), (1, Hash::default())] {
        let mut world = in_memory(&schema);
        world.local(home, vec![insert(1, "a")]);
        world.connect(home, ana);
        world.settle().unwrap();
        let entry = |device_number, id| {
            Entry::data(
                home,
                device_number,
                change(vec![insert(id, &format!("{id}"))]),
            )
        };
        let mut entries = vec![entry(1, 8), entry(2, 9)];
        if first == 2 {
            entries.remove(0);
        }
        let message = Message::Entries(Entries {
            space: 7,
            first,
            before,
            entries,
        });
        let bytes = message.encode();
        let (from, to) = (home, ana);
        let stop = Stop::HistoriesDiffer { number: 1 };
        let result = world.deliver(&Letter { from, to, bytes });
        assert_eq!(result, Err(Error::Stop(stop)));
        assert_eq!(world.row(ana, 9), None);
        assert_stopped(&mut world, ana, stop);
    }
}

#[test]
fn different_rows_with_the_same_log_stop() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    world.local(home, vec![insert(1, "a")]);
    world.connect(home, ana);
    world.settle().unwrap();
    // As if Ana's program had calculated something else.
    let mut meta = world.meta(ana);
    meta.row_lthash = LtHash16::of([(TASKS, &task(1, "a", 1))]);
    let wrong = RowChange {
        table: TASKS,
        key: task_key(1),
        old: Some(task(1, "a", 0)),
        new: Some(task(1, "a", 1)),
    };
    let records = Records {
        meta: Some(meta),
        ..Records::default()
    };
    world.txs[index(ana)].write(&[wrong], &records).unwrap();
    world.connect(home, ana);
    settle_with_stops(&mut world);
    let stop = Stop::RowsDiffer { number: 1 };
    assert_stopped(&mut world, home, stop);
    assert_stopped(&mut world, ana, stop);
}

/// Ana's device continues with an old copy of its files.
#[test]
fn a_device_notices_that_it_is_an_old_copy() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    // Without a new change, with one that collides, and with more changes than the lost ones.
    for new in [0, 1, 3] {
        let mut world = in_memory(&schema);
        world.local(ana, vec![insert(1, "a")]);
        world.connect(home, ana);
        world.settle().unwrap();
        let old = world.txs[index(ana)].clone();
        world.local(ana, vec![insert(2, "b")]);
        world.settle().unwrap();

        world.txs[index(ana)] = old;
        world.sessions[index(ana)] = session(&schema, ana);
        for id in 0..new {
            world.local(ana, vec![insert(3 + id, &format!("{id}"))]);
        }
        world.connect(home, ana);
        settle_with_stops(&mut world);
        let device = ana;
        assert_stopped(&mut world, ana, Stop::NumberUsedTwice { device, number: 2 });
        assert_eq!(world.meta(home).stopped, None);
    }
}

/// If the home has a gap in the changes of a device, waiting would not help.
#[test]
fn a_change_that_the_home_has_never_seen_stops() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    for waiting in [false, true] {
        let mut world = in_memory(&schema);
        world.local(ana, vec![insert(1, "a")]);
        world.connect(home, ana);
        world.settle().unwrap();
        if waiting {
            world.local(ana, vec![insert(2, "b")]);
            world.letters.clear();
        }
        world.connect(home, ana);
        let letter = world.letters.pop_front().unwrap();
        let Message::Have(mut have) = Message::decode(&schema, &letter.bytes).unwrap() else {
            unreachable!()
        };
        have.seen.clear();
        let bytes = Message::Have(have).encode();
        let (device, number) = (ana, 1);
        let stop = Stop::NumberMissing { device, number };
        let result = world.deliver(&Letter { bytes, ..letter });
        assert_eq!(result, Err(Error::Stop(stop)));
        assert_stopped(&mut world, ana, stop);
    }
}

/// The answers to a message that was not sent by a session.
fn answers<T: Tx>(
    world: &mut World<T>,
    from: DeviceKey,
    to: DeviceKey,
    message: &Message,
) -> usize {
    assert_eq!(world.letters.len(), 0);
    let bytes = message.encode();
    world.deliver(&Letter { from, to, bytes }).unwrap();
    let count = world.letters.len();
    for letter in std::mem::take(&mut world.letters) {
        let answer = Message::decode(world.schema, &letter.bytes).unwrap();
        assert!(matches!(answer, Message::Have(_)), "{answer:?}");
    }
    count
}

/// One message is taken as a whole, in several transactions. The partners hear of it once.
#[test]
fn many_entries_are_taken_at_once_and_known_ones_are_not_answered() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    let count = 2 * MIN_PORTION as u64 + 50;
    let entries = (1..=count).map(|number| {
        Entry::data(
            home,
            number,
            change(vec![insert(number, &format!("{number}"))]),
        )
    });
    let message = Message::Entries(Entries {
        space: 7,
        first: 1,
        before: Hash::default(),
        entries: entries.collect(),
    });
    connect_all(&mut world);
    world.settle().unwrap();
    assert_eq!(answers(&mut world, home, ana, &message), 2);
    assert_eq!(world.meta(ana).log_number, count);
    assert_eq!(answers(&mut world, home, ana, &message), 0);
}

/// The home needs several transactions for one message, because the rows are long.
#[test]
fn changes_to_long_rows_are_all_ordered_at_once() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    let long = "x".repeat(3_900_000);
    connect_all(&mut world);
    for id in 1..=6 {
        world.local(home, vec![insert(id, &id.to_string())]);
        world.local(home, vec![update(id, &[(NOTE, text(&long))])]);
    }
    world.settle().unwrap();
    let changes = (1..=6).map(|id| {
        LogPayload::Data(change(vec![update(
            id,
            &[(TITLE, text(&format!("x{id}")))],
        )]))
    });
    let message = Message::Changes(Changes {
        space: 7,
        device: ana,
        first: 1,
        changes: changes.collect(),
    });
    assert_eq!(answers(&mut world, ana, home, &message), 2);
    assert_eq!(world.meta(home).log_number, 18);
}

/// Whoever gets something with a gap says at once what it has, so that nothing waits for the next
/// contact.
#[test]
fn a_gap_is_answered_and_nothing_is_taken() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    let changes = Message::Changes(Changes {
        space: 7,
        device: ana,
        first: 2,
        changes: vec![LogPayload::Data(change(vec![insert(1, "a")]))],
    });
    let entries = Message::Entries(Entries {
        space: 7,
        first: 2,
        before: Hash([1; 32]),
        entries: vec![Entry::data(home, 2, change(vec![insert(1, "a")]))],
    });
    assert_eq!(answers(&mut world, ana, home, &changes), 1);
    assert_eq!(answers(&mut world, home, ana, &entries), 1);
    world.assert_equal(0);
}

/// The home returns to an old copy, but others still have what it has lost.
#[test]
fn the_home_fetches_the_entries_that_it_has_lost() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    world.local(home, vec![insert(1, "a")]);
    let old = world.txs[0].clone();
    connect_all(&mut world);
    world.local(home, vec![insert(2, "b")]);
    world.local(ana, vec![insert(3, "c")]);
    world.settle().unwrap();
    world.assert_equal(3);
    // The home has not seen this one.
    world.local(ana, vec![insert(4, "d")]);
    world.letters.clear();

    world.txs[0] = old;
    world.sessions[0] = session(&schema, home);
    connect_all(&mut world);
    // The home knows from the first message on that it lacks something, and gives out no numbers.
    let from_ana = |letter: &Letter| letter.from == ana && letter.to == home;
    let at = world.letters.iter().position(from_ana).unwrap();
    let letter = world.letters.remove(at).unwrap();
    world.deliver(&letter).unwrap();
    let refused = world.try_local(home, vec![insert(5, "e")]);
    assert!(matches!(refused, Err(Error::Device(_))), "{refused:?}");
    let early = Message::Changes(Changes {
        space: 7,
        device: ana,
        first: 1,
        changes: vec![LogPayload::Data(change(vec![insert(6, "f")]))],
    });
    let bytes = early.encode();
    let (from, to) = (ana, home);
    world.deliver(&Letter { from, to, bytes }).unwrap();
    assert_eq!(world.meta(home).log_number, 1);

    world.settle().unwrap();
    world.assert_equal(4);
    assert_eq!(world.meta(home).next_number, 3);
    world.local(home, vec![insert(5, "e")]);
    world.settle().unwrap();
    world.assert_equal(5);
}

/// A database of which one call fails.
struct Failing<'a> {
    inner: MemTx<'a>,
    /// How many calls succeed before.
    left: Cell<Option<u32>>,
}

impl Failing<'_> {
    fn call(&self) -> Result<()> {
        match self.left.get() {
            Some(0) => {
                self.left.set(None);
                Err(Error::Device("no more space".into()))
            }
            left => {
                self.left.set(left.map(|left| left - 1));
                Ok(())
            }
        }
    }
}

impl Tx for Failing<'_> {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
        self.call()?;
        self.inner.get(table, key)
    }

    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>> {
        self.call()?;
        self.inner.unique_owner(index, values)
    }

    fn meta(&self) -> Result<Option<Meta>> {
        self.call()?;
        self.inner.meta()
    }

    fn outbox(&self) -> Result<Vec<OutboxEntry>> {
        self.call()?;
        self.inner.outbox()
    }

    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>> {
        self.call()?;
        self.inner.log(from, limit)
    }

    fn seen(&self) -> Result<BTreeMap<DeviceKey, u64>> {
        self.call()?;
        self.inner.seen()
    }

    fn members(&self) -> Result<BTreeMap<crate::crypto::PersonKey, Role>> {
        self.call()?;
        self.inner.members()
    }

    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
        self.call()?;
        self.inner.devices()
    }

    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
        self.call()?;
        self.inner.epochs()
    }

    fn invites(&self) -> Result<BTreeMap<Hash, InviteRecord>> {
        self.call()?;
        self.inner.invites()
    }

    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()> {
        self.call()?;
        self.inner.write(difference, records)
    }
}

/// The user makes a change again after an error, so it must not be saved then. Whatever fails, it is
/// there at most once.
#[test]
fn a_change_with_an_error_is_not_saved() {
    let schema = schema();
    for device in all_devs() {
        for calls in 0.. {
            let failing = |_| Failing {
                inner: MemTx::new(&schema),
                left: Cell::new(None),
            };
            let mut world = World::new(&schema, all_devs().map(failing).into());
            connect_all(&mut world);
            world.settle().unwrap();
            world.txs[index(device)].left.set(Some(calls));
            let result = world.try_local(device, vec![insert(1, "a")]);
            world.txs[index(device)].left.set(None);
            let saved = world.row(device, 1).is_some();
            assert_eq!(saved, result == Ok(true), "{device:?}, call {calls}");
            if saved {
                assert!(calls > 3);
                world.settle().unwrap();
                world.assert_equal(1);
                break;
            }
        }
    }
}

/// Ana has reported entries that the home has lost. Then she returns to older files too, so nobody
/// can send them any more.
#[test]
fn the_home_does_not_wait_for_entries_that_nobody_has() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let mut world = in_memory(&schema);
    let old = world.txs.clone();
    world.local(home, vec![insert(1, "a")]);
    world.connect(home, ana);
    world.settle().unwrap();

    world.txs[index(home)] = old[index(home)].clone();
    world.sessions[index(home)] = session(&schema, home);
    world.connect(home, ana);
    // Only what Ana has arrives, but not the entries.
    let letters = std::mem::take(&mut world.letters);
    world.deliver(&letters[1]).unwrap();
    world.letters.clear();
    let refused = world.try_local(home, vec![insert(2, "b")]);
    assert!(matches!(refused, Err(Error::Device(_))), "{refused:?}");

    world.txs[index(ana)] = old[index(ana)].clone();
    world.sessions[index(ana)] = session(&schema, ana);
    connect_all(&mut world);
    world.settle().unwrap();
    world.local(home, vec![insert(2, "b")]);
    world.settle().unwrap();
    world.assert_equal(1);
}

/// Nothing is lost and nothing is sent that was not saved, whichever call of a device fails.
#[test]
fn after_a_problem_of_a_device_a_new_contact_is_enough() {
    let schema = schema();
    for device in all_devs() {
        for calls in 0.. {
            let failing = |_| Failing {
                inner: MemTx::new(&schema),
                left: Cell::new(None),
            };
            let mut world = World::new(&schema, all_devs().map(failing).into());
            world.change_apart();
            connect_all(&mut world);
            world.txs[index(device)].left.set(Some(calls));
            let mut failures = 0;
            while let Some(letter) = world.letters.pop_front() {
                match world.deliver(&letter) {
                    Ok(()) => {}
                    Err(Error::Device(_)) => failures += 1,
                    Err(err) => panic!("{err}"),
                }
            }
            world.txs[index(device)].left.set(None);
            if failures == 0 {
                assert!(calls > 20);
                break;
            }
            assert_eq!(failures, 1);
            connect_all(&mut world);
            world.settle().unwrap();
            world.assert_equal(APART);
        }
    }
}
