//! Tests for signed, encrypted exchange, Byzantine-safe `Stop`, relaying, and flood protection.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::apply::Outcome;
use crate::change::{Change, Step};
use crate::contact::Contact;
use crate::crypto::{
    ConnectionKey, DeviceKey, DeviceSecret, EpochKey, PersonSecret, SpaceTag, space_tag,
};
use crate::envelope::{
    Envelope, HomeCheckpoint, MAX_ORDER_BATCH_BYTES, OrderBatch, OrderedItem, WrappedKey,
};
use crate::errors::{Error, Result, Stop};
use crate::exchange::{Handled, MAX_WAIT_FOR_LOST_MS, Outgoing, Session};
use crate::governance::{DeviceRecord, GovOp, LogPayload, Role, SignedGovOp};
use crate::hash::{LtHash16, after_entry};
use crate::identity::DeviceCert;
use crate::limits::FloodConfig;
use crate::message::{
    Changes, Entries, Have, KeyWrap, MESSAGE_LIMIT, Message, RemovedNotice, WireMessage,
};
use crate::ordered::{Entry, MIN_PORTION, Member, Rotation};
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

fn secret_of(device: DeviceKey) -> DeviceSecret {
    let (_, devices) = test_keys();
    devices
        .into_iter()
        .find(|d| d.public() == device)
        .expect("known test device")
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
fn epoch1_key() -> EpochKey {
    EpochKey::from_bytes([0x55; 32])
}

struct Letter {
    from: DeviceKey,
    to: DeviceKey,
    bytes: Vec<u8>,
}

/// Three devices and the signed encrypted messages on their way. `HOME` is the home.
struct World<'a, T> {
    schema: &'a Schema,
    txs: Vec<T>,
    sessions: Vec<Session>,
    letters: VecDeque<Letter>,
}

fn index(device: DeviceKey) -> usize {
    all_devs().iter().position(|one| *one == device).unwrap()
}

fn change(steps: Vec<Step>) -> Change {
    Change::new(&schema(), steps).unwrap()
}

fn session(schema: &Schema, device: DeviceKey) -> Session {
    Session::new(Arc::new(schema.clone()), 7, secret_of(device))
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
        let epoch_key = epoch1_key();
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
        let wire = WireMessage::decode(&letter.bytes).unwrap();
        let at = index(letter.to);
        let answers = self.sessions[at].handle(&mut self.txs[at], &wire)?;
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

    /// All logs have `entries` entries and are the same (ignoring batch packaging layout), and
    /// nothing waits in an outbox.
    fn assert_equal(&self, entries: u64) {
        let log = self.txs[0].log(1, Limit::NONE).unwrap();
        assert_eq!(log.len() as u64, entries);
        let strip = |l: Vec<LogEntry>| -> Vec<LogEntry> {
            l.into_iter()
                .map(|mut e| {
                    assert!(
                        e.order_sig.is_some(),
                        "missing order_sig on log {}",
                        e.number
                    );
                    e.order_sig = None;
                    e
                })
                .collect()
        };
        let expected_log = strip(log.clone());
        for (device, tx) in all_devs().into_iter().zip(&self.txs) {
            assert_eq!(
                strip(tx.log(1, Limit::NONE).unwrap()),
                expected_log,
                "{device:?}"
            );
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

/// Build a properly signed home `OrderBatch` from a list of entries authored by one device.
fn make_home_batch(
    author: &DeviceSecret,
    home: &DeviceSecret,
    epoch: u64,
    key: &EpochKey,
    first_log: u64,
    before_hash: Hash,
    entries: &[Entry],
) -> OrderBatch {
    let tag = space_tag(key, 7);
    let items: Vec<Vec<u8>> = entries.iter().map(|e| e.payload.encode()).collect();
    let env = Envelope::seal(7, epoch, key, author, entries[0].device_number, &items).unwrap();
    let after_hash = entries.iter().fold(before_hash, |h, e| {
        after_entry(h, 1, epoch, e.device, e.device_number, &e.payload.encode())
    });
    OrderBatch::sign(
        home,
        7,
        tag,
        1,
        first_log,
        before_hash,
        after_hash,
        Hash::default(),
        vec![OrderedItem::full(env)],
    )
    .unwrap()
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

/// Cut multi-batch `Entries` into overlapping sub-slices, re-signing as the sender.
fn cut(wire: WireMessage, size: usize) -> Vec<WireMessage> {
    let sender = secret_of(wire.from);
    match wire.message {
        Message::Entries(all) if all.batches.len() > size => (0..all.batches.len())
            .step_by(size - 1)
            .map(|from| {
                let to = all.batches.len().min(from + size);
                WireMessage::sign(
                    &sender,
                    Message::Entries(Entries {
                        space_tag: all.space_tag,
                        batches: all.batches[from..to].to_vec(),
                    }),
                )
            })
            .collect(),
        _ => vec![wire],
    }
}

fn next_random(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    usize::try_from(*state >> 33).unwrap()
}

/// Any order, some messages twice, lost, or cut into overlapping batch slices.
#[test]
fn messages_in_any_order_lost_repeated_and_cut() {
    let schema = schema();
    for seed in 1..=200 {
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
                    let wire = WireMessage::decode(&letter.bytes).unwrap();
                    for part in cut(wire, 2).into_iter().rev() {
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

    // Bob is not the home, so Ana's change gets no place in the log until one of them meets it.
    world.local(ana, vec![insert(3, "c")]);
    world.settle().unwrap();
    assert_eq!(world.meta(bob).log_number, 2);
    assert_eq!(world.txs[index(bob)].carried().unwrap().len(), 1);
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
        let count = match WireMessage::decode(&letter.bytes).unwrap().message {
            Message::Changes(changes) => changes.total_items(),
            Message::Entries(entries) => entries.total_entries(),
            _ => 0,
        };
        most = most.max(count);
        portions += usize::from(count > 0);
        world.deliver(&letter).unwrap();
    }
    assert_eq!(most, MESSAGE_LIMIT.count);
    assert!(portions > 6);
    world.assert_equal(2 * (count + 4));
}

/// Two envelopes fit into one message, but not into one batch of the home. What it orders must be
/// readable for everybody who comes later.
#[test]
fn envelopes_that_do_not_fit_into_one_batch_are_ordered_in_two() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let schema = schema();
    for lengths in [[400_000, 3_999_000], [3_999_000, 400_000]] {
        let mut world = in_memory(&schema);
        let key = epoch1_key();
        let mut envelopes = Vec::new();
        for (number, length) in (1..).zip(lengths) {
            let note = [(NOTE, text(&"x".repeat(length)))];
            let steps = vec![insert(number, &format!("n{number}")), update(number, &note)];
            let item = LogPayload::Data(change(steps)).encode();
            envelopes.push(Envelope::seal(7, 1, &key, &secret_of(ana), number, &[item]).unwrap());
        }
        let bytes: usize = envelopes.iter().map(OrderedItem::len_with).sum();
        assert!(bytes > MAX_ORDER_BATCH_BYTES);
        let changes = Message::Changes(Changes {
            space_tag: space_tag(&key, 7),
            envelopes,
        });
        let bytes = WireMessage::sign(&secret_of(ana), changes).encode();
        let letter = Letter {
            from: ana,
            to: home,
            bytes,
        };
        world.deliver(&letter).unwrap();
        assert_eq!(world.meta(home).log_number, 2);

        world.letters.clear();
        world.connect(home, bob);
        world.settle().unwrap();
        assert_eq!(world.meta(bob).log_hash, world.meta(home).log_hash);
        for id in [1, 2] {
            assert!(world.row(bob, id).is_some());
            assert_eq!(world.row(bob, id), world.row(home, id));
        }
    }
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
        let wire = WireMessage::decode(&letter.bytes).unwrap();
        let Message::Have(mut have) = wire.message else {
            unreachable!()
        };
        have.space_tag = space_tag(&epoch1_key(), 8);
        have.log_hash = Hash([1; 32]);
        let signed = WireMessage::sign(&secret_of(letter.from), Message::Have(have));
        let bytes = signed.encode();
        world.deliver(&Letter { bytes, ..letter }).unwrap();
    }
    assert_eq!(world.letters.len(), 0);
    assert_eq!(world.meta(home).stopped, None);
    assert_eq!(world.meta(ana).stopped, None);
}

/// Whether the device has stopped for good, although it can still be read.
fn assert_stopped(world: &mut World<MemTx>, device: DeviceKey, stop: Stop) {
    let at = index(device);
    assert_eq!(world.meta(device).stopped, Some(stop));
    let before = world.txs[at].rows().clone();
    // Also after a restart.
    let mut again = session(world.schema, device);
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

/// The home continued with an old copy and signed two different histories for the same `(term, number)`.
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

/// Home-signed entries that continue another history are refused, even without a `Have` before.
#[test]
fn entries_of_another_history_are_not_taken() {
    let (home, ana) = (dev_home(), dev_ana());
    let home_secret = secret_of(home);
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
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
        let batch = make_home_batch(&home_secret, &home_secret, 1, &key, first, before, &entries);
        let wire = WireMessage::sign(
            &home_secret,
            Message::Entries(Entries {
                space_tag: tag,
                batches: vec![batch],
            }),
        );
        let bytes = wire.encode();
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
    // Ana stops when receiving Home's authenticated Have; honest Home is NOT DoS-stopped by Ana.
    assert_stopped(&mut world, ana, stop);
    assert_eq!(world.meta(home).stopped, None);
}

/// Ana's device continues with an old copy of its files and catches `NumberUsedTwice` via the
/// home-signed `OrderBatch` (never from an unverified `Have.seen`).
#[test]
fn a_device_notices_that_it_is_an_old_copy() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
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

/// If the real home has a gap in the changes of a device, waiting would not help.
#[test]
fn a_change_that_the_home_has_never_seen_stops() {
    let (home, ana) = (dev_home(), dev_ana());
    let home_secret = secret_of(home);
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
        let wire = WireMessage::decode(&letter.bytes).unwrap();
        let Message::Have(mut have) = wire.message else {
            unreachable!()
        };
        have.seen.clear();
        let signed = WireMessage::sign(&home_secret, Message::Have(have));
        let bytes = signed.encode();
        let (device, number) = (ana, 1);
        let stop = Stop::NumberMissing { device, number };
        let result = world.deliver(&Letter { bytes, ..letter });
        assert_eq!(result, Err(Error::Stop(stop)));
        assert_stopped(&mut world, ana, stop);
    }
}

/// The answers to a signed wire message that was not sent by a session.
fn answers<T: Tx>(world: &mut World<T>, from: DeviceKey, to: DeviceKey, message: Message) -> usize {
    assert_eq!(world.letters.len(), 0);
    let wire = WireMessage::sign(&secret_of(from), message);
    let bytes = wire.encode();
    world.deliver(&Letter { from, to, bytes }).unwrap();
    let count = world.letters.len();
    for letter in std::mem::take(&mut world.letters) {
        let answer = WireMessage::decode(&letter.bytes).unwrap();
        assert!(matches!(answer.message, Message::Have(_)), "{answer:?}");
    }
    count
}

/// One message is taken as a whole, in several transactions. The partners hear of it once.
#[test]
fn many_entries_are_taken_at_once_and_known_ones_are_not_answered() {
    let (home, ana) = (dev_home(), dev_ana());
    let home_secret = secret_of(home);
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
    let schema = schema();
    let mut world = in_memory(&schema);
    let count = 2 * MIN_PORTION as u64 + 50;
    let entries: Vec<Entry> = (1..=count)
        .map(|number| {
            Entry::data(
                home,
                number,
                change(vec![insert(number, &format!("{number}"))]),
            )
        })
        .collect();
    let batch = make_home_batch(
        &home_secret,
        &home_secret,
        1,
        &key,
        1,
        Hash::default(),
        &entries,
    );
    let message = Message::Entries(Entries {
        space_tag: tag,
        batches: vec![batch],
    });
    connect_all(&mut world);
    world.settle().unwrap();
    assert_eq!(answers(&mut world, home, ana, message.clone()), 2);
    assert_eq!(world.meta(ana).log_number, count);
    assert_eq!(answers(&mut world, home, ana, message), 0);
}

/// Each change of the home as a batch of its own.
fn single_batches(count: u64) -> Vec<OrderBatch> {
    let (home, key) = (secret_of(dev_home()), epoch1_key());
    let mut hash = Hash::default();
    (1..=count)
        .map(|number| {
            let new = change(vec![insert(number, &format!("{number}"))]);
            let entry = [Entry::data(dev_home(), number, new)];
            let batch = make_home_batch(&home, &home, 1, &key, number, hash, &entry);
            hash = batch.after_hash;
            batch
        })
        .collect()
}

/// Whoever shares the thread with the exchange never waits for all signatures of a message.
#[test]
fn a_step_checks_or_saves_at_most_a_portion() {
    let ana = dev_ana();
    let schema = schema();
    let mut world = in_memory(&schema);
    let portion = MIN_PORTION as u64;
    let count = 2 * portion + 50;
    let batches = single_batches(count);
    let message = |batches: &[OrderBatch]| {
        let batches = batches.to_vec();
        let space_tag = space_tag(&epoch1_key(), 7);
        let entries = Message::Entries(Entries { space_tag, batches });
        WireMessage::sign(&secret_of(dev_bob()), entries)
    };
    let mut steps = |batches: &[OrderBatch]| {
        let (session, tx) = (&mut world.sessions[index(ana)], &mut world.txs[index(ana)]);
        let mut ends = Vec::new();
        let Handled::More(mut work) = session.begin(tx, &message(batches)).unwrap() else {
            panic!("nothing to do");
        };
        while session.go_on(tx, &mut work).unwrap().is_none() {
            ends.push(tx.meta().unwrap().unwrap().log_number);
        }
        ends.push(tx.meta().unwrap().unwrap().log_number);
        ends
    };
    let first = steps(&batches[..count as usize - 1]);
    let two = 2 * portion;
    assert_eq!(first, [0, portion, portion, two, count - 1]);
    // Those that are here already are recognized without their signatures.
    let mut unsigned = batches.clone();
    for batch in &mut unsigned[..count as usize - 1] {
        batch.home_sig.0[0] ^= 1;
    }
    let again = steps(&unsigned);
    assert_eq!(again.last(), Some(&count));
    assert!(again[..again.len() - 1].iter().all(|&end| end == count - 1));
}

/// Entries cost nothing if they bring the log further. Nobody gets this for anything else.
#[test]
fn only_new_entries_of_the_home_are_free() {
    let (ana, bob) = (dev_ana(), dev_bob());
    let schema = schema();
    let batches = single_batches(3);
    let mut forged = batches[0].clone();
    forged.home_sig.0[0] ^= 1;
    // How many of 40 messages are dropped.
    let dropped = |known: usize, batches: &[OrderBatch]| {
        let mut world = in_memory(&schema);
        let space_tag = space_tag(&epoch1_key(), 7);
        let mut send = |batches: &[OrderBatch]| {
            let batches = batches.to_vec();
            let message = Message::Entries(Entries { space_tag, batches });
            let bytes = WireMessage::sign(&secret_of(bob), message).encode();
            let (from, to) = (bob, ana);
            world.deliver(&Letter { from, to, bytes }).unwrap();
            world.meta(ana).log_number
        };
        if known > 0 {
            assert_eq!(send(&single_batches(3)[..known]), known as u64);
        }
        let cfg = FloodConfig {
            bytes_per_sec: 1,
            byte_burst: 3_000,
            ..FloodConfig::default()
        };
        let quick = Session::with_flood_config(Arc::new(schema.clone()), 7, secret_of(ana), cfg);
        world.sessions[index(ana)] = quick;
        for _ in 0..40 {
            let message = Message::Entries(Entries {
                space_tag,
                batches: batches.to_vec(),
            });
            let bytes = WireMessage::sign(&secret_of(bob), message).encode();
            let (from, to) = (bob, ana);
            world.deliver(&Letter { from, to, bytes }).unwrap();
        }
        let guard = world.sessions[index(ana)].flood_guard();
        (
            guard.stats(bob).dropped_messages,
            world.meta(ana).log_number,
        )
    };
    let all = |(dropped, end), expected| {
        assert!(dropped > 30, "{dropped}");
        assert_eq!(end, expected);
    };
    // The same ones again, one that the home has not signed, also before a real one, and a gap.
    all(dropped(2, &batches[..2]), 2);
    all(dropped(0, &[forged.clone()]), 0);
    all(dropped(0, &[forged, batches[1].clone()]), 0);
    all(dropped(0, &batches[1..]), 0);
    // The first message brings something, and the others nothing.
    all(dropped(1, &batches), 3);
}

/// The home needs several transactions for one message, because the rows are long.
#[test]
fn changes_to_long_rows_are_all_ordered_at_once() {
    let (home, ana) = (dev_home(), dev_ana());
    let ana_secret = secret_of(ana);
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
    let schema = schema();
    let mut world = in_memory(&schema);
    let long = "x".repeat(3_900_000);
    connect_all(&mut world);
    for id in 1..=6 {
        world.local(home, vec![insert(id, &id.to_string())]);
        world.local(home, vec![update(id, &[(NOTE, text(&long))])]);
    }
    world.settle().unwrap();
    let items: Vec<Vec<u8>> = (1..=6)
        .map(|id| {
            LogPayload::Data(change(vec![update(
                id,
                &[(TITLE, text(&format!("x{id}")))],
            )]))
            .encode()
        })
        .collect();
    let env = Envelope::seal(7, 1, &key, &ana_secret, 1, &items).unwrap();
    let message = Message::Changes(Changes {
        space_tag: tag,
        envelopes: vec![env],
    });
    assert_eq!(answers(&mut world, ana, home, message), 2);
    assert_eq!(world.meta(home).log_number, 18);
    // Disconnect Ana (whose outbox did not create those synthetic changes) and verify Bob
    // receives both split OrderBatches from Home cleanly.
    let bob = dev_bob();
    world.sessions[index(home)].disconnect(ana);
    world.sessions[index(bob)].disconnect(ana);
    world.connect(home, bob);
    world.settle().unwrap();
    assert_eq!(world.meta(bob).log_number, 18);
    assert_eq!(world.meta(bob).log_hash, world.meta(home).log_hash);
    assert_eq!(world.meta(bob).row_lthash, world.meta(home).row_lthash);
    assert_eq!(world.meta(bob).stopped, None);
}

/// Each envelope of Ana repeats a long change, and brings a tiny one that is new. So each log entry
/// has a proof of 2 MB.
#[test]
fn large_proofs_of_small_changes_are_read_in_parts() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let ana_secret = secret_of(ana);
    let (key, schema) = (epoch1_key(), schema());
    let mut world = in_memory(&schema);
    world.connect(home, ana);
    world.settle().unwrap();
    let long = LogPayload::Data(change(vec![insert(1, &"x".repeat(2_000_000))])).encode();
    for id in 1..=6 {
        // The home has the first one already, and does not look at it again.
        let tiny = LogPayload::Data(change(vec![insert(id + 1, "y")])).encode();
        let items = [long.clone(), tiny];
        let env = Envelope::seal(7, 1, &key, &ana_secret, id, &items).unwrap();
        let message = Message::Changes(Changes {
            space_tag: space_tag(&key, 7),
            envelopes: vec![env],
        });
        answers(&mut world, ana, home, message);
    }
    assert_eq!(world.meta(home).log_number, 7);

    let limit = Limit {
        bytes: 2 * MESSAGE_LIMIT.bytes,
        ..MESSAGE_LIMIT
    };
    let read = world.txs[index(home)].log(1, limit).unwrap();
    let bytes = |entry: &LogEntry| {
        let proof = entry.order_sig.as_ref().map_or(0, Vec::len);
        entry.payload.encoded_len() + proof
    };
    let all: usize = read.iter().map(bytes).sum();
    assert!(all <= limit.bytes, "{all}");
    // Bob gets them all nevertheless.
    world.connect(home, bob);
    world.settle().unwrap();
    assert_eq!(world.meta(bob).log_hash, world.meta(home).log_hash);
}

/// Whoever gets something with a gap says at once what it has, so that nothing waits for the next
/// contact.
#[test]
fn a_gap_is_answered_and_nothing_is_taken() {
    let (home, ana) = (dev_home(), dev_ana());
    let home_secret = secret_of(home);
    let ana_secret = secret_of(ana);
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
    let schema = schema();
    let mut world = in_memory(&schema);
    let item = LogPayload::Data(change(vec![insert(1, "a")])).encode();
    let env = Envelope::seal(7, 1, &key, &ana_secret, 2, &[item]).unwrap();
    let changes = Message::Changes(Changes {
        space_tag: tag,
        envelopes: vec![env],
    });
    let batch = make_home_batch(
        &home_secret,
        &home_secret,
        1,
        &key,
        2,
        Hash([1; 32]),
        &[Entry::data(home, 2, change(vec![insert(1, "a")]))],
    );
    let entries = Message::Entries(Entries {
        space_tag: tag,
        batches: vec![batch],
    });
    assert_eq!(answers(&mut world, ana, home, changes), 1);
    assert_eq!(answers(&mut world, home, ana, entries), 1);
    world.assert_equal(0);
}

/// The home returns to an old copy, but others still have what it has lost.
#[test]
fn the_home_fetches_the_entries_that_it_has_lost() {
    let (home, ana) = (dev_home(), dev_ana());
    let ana_secret = secret_of(ana);
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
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
    // The home knows from Ana's HomeCheckpoint-verified Have that it lacks entries.
    let from_ana = |letter: &Letter| letter.from == ana && letter.to == home;
    let at = world.letters.iter().position(from_ana).unwrap();
    let letter = world.letters.remove(at).unwrap();
    world.deliver(&letter).unwrap();
    let refused = world.try_local(home, vec![insert(5, "e")]);
    assert!(matches!(refused, Err(Error::Device(_))), "{refused:?}");
    let item = LogPayload::Data(change(vec![insert(6, "f")])).encode();
    let env = Envelope::seal(7, 1, &key, &ana_secret, 1, &[item]).unwrap();
    let early = WireMessage::sign(
        &ana_secret,
        Message::Changes(Changes {
            space_tag: tag,
            envelopes: vec![env],
        }),
    );
    world
        .deliver(&Letter {
            from: ana,
            to: home,
            bytes: early.encode(),
        })
        .unwrap();
    assert_eq!(world.meta(home).log_number, 1);

    world.settle().unwrap();
    world.assert_equal(4);
    assert_eq!(world.meta(home).next_number, 3);
    world.local(home, vec![insert(5, "e")]);
    world.settle().unwrap();
    world.assert_equal(5);
}

/// The home has returned to a copy with one entry, and Ana has three. Returns what she said when she
/// had one, and what she says now.
fn home_with_an_old_copy(schema: &Schema) -> (World<'_, MemTx<'_>>, Letter, Letter) {
    let (home, ana) = (dev_home(), dev_ana());
    let mut world = in_memory(schema);
    world.local(home, vec![insert(1, "a")]);
    let old = world.txs[0].clone();
    world.connect(home, ana);
    world.settle().unwrap();
    let say = |world: &mut World<MemTx>, now_ms| {
        world.sessions[1].set_now_ms(now_ms);
        let message = world.sessions[1].last_have(&world.txs[1]).unwrap();
        let bytes = message.encode();
        Letter {
            from: ana,
            to: home,
            bytes,
        }
    };
    let early = say(&mut world, 1_000);
    world.local(home, vec![insert(2, "b")]);
    world.local(home, vec![insert(3, "c")]);
    world.settle().unwrap();
    let late = say(&mut world, 2_000);
    world.letters.clear();
    world.txs[0] = old;
    world.sessions[0] = session(schema, home);
    (world, early, late)
}

#[track_caller]
fn assert_waits(world: &mut World<MemTx>) {
    let refused = world.try_local(dev_home(), vec![insert(5, "e")]);
    assert!(matches!(refused, Err(Error::Device(_))), "{refused:?}");
    assert_eq!(world.meta(dev_home()).log_number, 1);
}

#[test]
fn an_older_message_does_not_hide_lost_entries() {
    let schema = schema();
    let (mut world, early, late) = home_with_an_old_copy(&schema);
    world.deliver(&late).unwrap();
    world.deliver(&early).unwrap();
    assert_waits(&mut world);
}

#[test]
fn the_home_still_waits_for_lost_entries_after_a_restart() {
    let schema = schema();
    let (mut world, early, late) = home_with_an_old_copy(&schema);
    world.deliver(&late).unwrap();
    world.sessions[0] = session(&schema, dev_home());
    assert_waits(&mut world);
    world.deliver(&early).unwrap();
    assert_waits(&mut world);

    world.connect(dev_home(), dev_ana());
    world.settle().unwrap();
    world.local(dev_home(), vec![insert(5, "e")]);
    world.settle().unwrap();
    assert_eq!(world.meta(dev_home()).log_number, 4);
    assert_eq!(world.meta(dev_ana()).log_number, 4);
    assert_eq!(world.meta(dev_home()).lost, None);
}

/// Ana has returned to an older copy too, so nobody has the entries anymore.
#[test]
fn a_newer_message_takes_back_a_claim() {
    let schema = schema();
    let (mut world, _, late) = home_with_an_old_copy(&schema);
    world.deliver(&late).unwrap();
    assert_waits(&mut world);
    world.txs[1] = MemTx::new(&schema);
    let fresh = in_memory(&schema);
    world.txs[1] = fresh.txs[1].clone();
    world.sessions[1] = session(&schema, dev_ana());
    world.sessions[1].set_now_ms(3_000);
    world.connect(dev_home(), dev_ana());
    world.settle().unwrap();
    world.local(dev_home(), vec![insert(5, "e")]);
}

#[test]
fn the_home_does_not_wait_forever_for_lost_entries() {
    let schema = schema();
    let (mut world, _, late) = home_with_an_old_copy(&schema);
    world.sessions[0].set_now_ms(5_000);
    world.deliver(&late).unwrap();
    world.sessions[0] = session(&schema, dev_home());
    world.sessions[0].set_now_ms(5_000 + MAX_WAIT_FOR_LOST_MS - 1);
    assert_waits(&mut world);
    world.sessions[0].set_now_ms(5_000 + MAX_WAIT_FOR_LOST_MS);
    world.local(dev_home(), vec![insert(5, "e")]);
}

/// Only Ana, who has more entries, can see that the histories differ. She tells the home.
#[test]
fn a_home_with_the_shorter_log_stops_too() {
    let (home, ana) = (dev_home(), dev_ana());
    let schema = schema();
    let (mut world, _, _) = home_with_an_old_copy(&schema);
    world.local(home, vec![insert(4, "d")]);
    world.connect(home, ana);
    let differ = Stop::HistoriesDiffer { number: 2 };
    while let Some(letter) = world.letters.pop_front() {
        if let Err(err) = world.deliver(&letter) {
            assert_eq!(err, Error::Stop(differ));
            let at = index(letter.to);
            let proof = world.sessions[at].proof(&world.txs[at]).unwrap();
            world.post(letter.to, proof);
            // Only once for each connection.
            assert_eq!(world.sessions[at].proof(&world.txs[at]).unwrap(), vec![]);
        }
    }
    for device in [ana, home] {
        assert_eq!(world.meta(device).stopped, Some(differ), "{device:?}");
    }
}

/// A database of which one call fails.
struct Failing<'a> {
    inner: MemTx<'a>,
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

    fn new_keys(&self) -> Result<BTreeMap<SpaceTag, EpochKey>> {
        self.call()?;
        self.inner.new_keys()
    }

    fn removals(&self) -> Result<BTreeMap<DeviceKey, RemovedNotice>> {
        self.call()?;
        self.inner.removals()
    }

    fn removed_keys(&self) -> Result<BTreeMap<DeviceKey, ConnectionKey>> {
        self.call()?;
        self.inner.removed_keys()
    }

    fn contacts(&self) -> Result<BTreeMap<DeviceKey, Contact>> {
        self.call()?;
        self.inner.contacts()
    }

    fn cards(&self) -> Result<BTreeMap<crate::crypto::PersonKey, crate::names::PersonCard>> {
        self.call()?;
        self.inner.cards()
    }

    fn carried(&self) -> Result<BTreeMap<(DeviceKey, u64), crate::tx::Carried>> {
        self.call()?;
        self.inner.carried()
    }

    fn carried_envelope(&self, author: DeviceKey, number: u64) -> Result<Option<Envelope>> {
        self.call()?;
        self.inner.carried_envelope(author, number)
    }

    fn mail(&self) -> Result<Option<crate::tx::MailRecord>> {
        self.call()?;
        self.inner.mail()
    }

    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()> {
        self.call()?;
        self.inner.write(difference, records)
    }
}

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
    let letters = std::mem::take(&mut world.letters);
    world.deliver(&letters[1]).unwrap();
    world.letters.clear();
    let refused = world.try_local(home, vec![insert(2, "b")]);
    assert!(matches!(refused, Err(Error::Device(_))), "{refused:?}");

    world.txs[index(ana)] = old[index(ana)].clone();
    world.sessions[index(ana)] = session(&schema, ana);
    // Only what she says later counts.
    world.sessions[index(ana)].set_now_ms(1);
    connect_all(&mut world);
    world.settle().unwrap();
    world.local(home, vec![insert(2, "b")]);
    world.settle().unwrap();
    world.assert_equal(1);
}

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

// ---------- Phase D exit-check tests ----------

/// A hostile non-home device (Bob) sending spoofed `Have` hashes, fake `HomeCheckpoint`, forged
/// `seen` maps, fake `Entries`, forged `OrderBatch`es, bit-flipped envelopes, or fake high log
/// heights can NEVER stop or freeze honest devices (Home and Ana).
#[test]
fn hostile_non_home_cannot_stop_or_freeze_honest_devices() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let bob_secret = secret_of(bob);
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
    let schema = schema();
    let mut world = in_memory(&schema);

    world.local(home, vec![insert(1, "a")]);
    world.local(ana, vec![insert(2, "b")]);
    connect_all(&mut world);
    world.settle().unwrap();
    world.assert_equal(2);
    let real_cp = world.meta(bob).checkpoint.unwrap();

    // 1. Spoofed Have with fake log_hash and forged HomeCheckpoint signed by Bob instead of Home.
    let fake_cp =
        HomeCheckpoint::sign(&bob_secret, 7, tag, 1, 2, Hash([0x99; 32]), Hash::default());
    let bad_have_1 = WireMessage::sign(
        &bob_secret,
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 2,
            log_hash: Hash([0x99; 32]),
            row_hash: Hash([0x88; 32]),
            checkpoint: Some(fake_cp),
            seen: BTreeMap::from([(ana, 999), (home, 999)]),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: false,
        }),
    );

    // 2. Spoofed Have with REAL copied HomeCheckpoint, fake row_hash, and forged seen[ana] = 999.
    let bad_have_2 = WireMessage::sign(
        &bob_secret,
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 2,
            log_hash: real_cp.log_hash,
            row_hash: Hash([0x77; 32]),
            checkpoint: Some(real_cp),
            seen: BTreeMap::from([(ana, 999), (home, 999)]),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: false,
        }),
    );

    // 3. Spoofed Have with fake high log_number = 999_999 (attempting to freeze Home!).
    let bad_have_3 = WireMessage::sign(
        &bob_secret,
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 999_999,
            log_hash: Hash([0x55; 32]),
            row_hash: Hash([0x55; 32]),
            checkpoint: None,
            seen: BTreeMap::new(),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: false,
        }),
    );

    // 4. Fake Entries carrying an OrderBatch signed by Bob (not Home) with conflicting history.
    let fake_batch = make_home_batch(
        &bob_secret,
        &bob_secret,
        1,
        &key,
        1,
        Hash::default(),
        &[Entry::data(bob, 1, change(vec![insert(99, "evil")]))],
    );
    let bad_entries = WireMessage::sign(
        &bob_secret,
        Message::Entries(Entries {
            space_tag: tag,
            batches: vec![fake_batch],
        }),
    );

    // 5. Bit-flipped Envelope inside Changes, and envelope forged in Ana's name.
    let mut flipped_env = Envelope::seal(
        7,
        1,
        &key,
        &bob_secret,
        1,
        &[LogPayload::Data(change(vec![insert(77, "bad")])).encode()],
    )
    .unwrap();
    flipped_env.body[0] ^= 0xff;
    let bad_changes = WireMessage::sign(
        &bob_secret,
        Message::Changes(Changes {
            space_tag: tag,
            envelopes: vec![flipped_env],
        }),
    );

    // 6. WireMessage with invalid signature claiming to be from Home.
    let mut forged_wire = WireMessage::sign(
        &bob_secret,
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 2,
            log_hash: real_cp.log_hash,
            row_hash: Hash([0x11; 32]),
            checkpoint: Some(real_cp),
            seen: BTreeMap::new(),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: false,
        }),
    );
    forged_wire.from = home;

    for target in [home, ana] {
        for msg in [
            &bad_have_1,
            &bad_have_2,
            &bad_have_3,
            &bad_entries,
            &bad_changes,
            &forged_wire,
        ] {
            world
                .deliver(&Letter {
                    from: bob,
                    to: target,
                    bytes: msg.encode(),
                })
                .unwrap();
        }
    }

    // Neither Home nor Ana stopped, AND Home is NOT frozen and still accepts local & Ana changes!
    assert_eq!(world.meta(home).stopped, None);
    assert_eq!(world.meta(ana).stopped, None);
    world.letters.clear();
    world.local(home, vec![insert(3, "ok3")]);
    world.local(ana, vec![insert(4, "ok4")]);
    world.settle().unwrap();
    assert_eq!(world.meta(home).log_number, 4);
    assert_eq!(world.meta(ana).log_number, 4);
    assert_eq!(world.row(ana, 3), Some(task(3, "ok3", 0)));
    assert_eq!(world.row(home, 4), Some(task(4, "ok4", 0)));
}

/// A home that orders two spaces signs both with the same key. Bob is in both of them, and shows in
/// one what it has signed for the other. Nobody stops, and the home does not wait for entries that
/// do not exist.
#[test]
fn what_the_home_signed_for_another_space_counts_for_nothing() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let (home_secret, bob_secret) = (secret_of(home), secret_of(bob));
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
    let other_key = EpochKey::from_bytes([0x66; 32]);
    let other_tag = space_tag(&other_key, 8);
    let schema = schema();
    let mut world = in_memory(&schema);
    world.local(home, vec![insert(1, "a")]);
    world.local(ana, vec![insert(2, "b")]);
    connect_all(&mut world);
    world.settle().unwrap();
    world.assert_equal(2);
    let real = world.meta(home);

    let have = |log_number, log_hash, checkpoint| {
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number,
            log_hash,
            row_hash: Hash([0x88; 32]),
            checkpoint: Some(checkpoint),
            seen: BTreeMap::new(),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: false,
        })
    };
    let mut messages = Vec::new();
    for space_tag in [tag, other_tag] {
        // At the same number, with another history, and far ahead.
        for (number, hash) in [(1, Hash([0x99; 32])), (500, Hash([0x77; 32]))] {
            let proof =
                HomeCheckpoint::sign(&home_secret, 8, space_tag, 1, number, hash, Hash::default());
            proof.verify(home, 8).unwrap();
            messages.push(have(2, real.log_hash, proof));
            messages.push(have(number, hash, proof));
        }
        let item = LogPayload::Data(change(vec![insert(50, "other")])).encode();
        for first in [1, 2, 3] {
            let envelope = Envelope::seal(
                8,
                1,
                &other_key,
                &bob_secret,
                1,
                std::slice::from_ref(&item),
            );
            let batch = OrderBatch::sign(
                &home_secret,
                8,
                space_tag,
                1,
                first,
                Hash([0x44; 32]),
                Hash([0x45; 32]),
                Hash::default(),
                vec![OrderedItem::full(envelope.unwrap())],
            )
            .unwrap();
            batch.verify_all(home, 8).unwrap();
            messages.push(Message::Entries(Entries {
                space_tag: tag,
                batches: vec![batch],
            }));
        }
    }
    for to in [home, ana] {
        for message in &messages {
            let bytes = WireMessage::sign(&bob_secret, message.clone()).encode();
            let letter = Letter {
                from: bob,
                to,
                bytes,
            };
            world.deliver(&letter).unwrap();
            assert_eq!(world.meta(to).stopped, None);
        }
    }

    world.letters.clear();
    world.local(home, vec![insert(3, "c")]);
    world.local(ana, vec![insert(4, "d")]);
    world.settle().unwrap();
    world.assert_equal(4);
}

/// Under a flooding device, the home drops excess flood traffic while honest devices keep
/// exchanging smoothly until the owner revokes the flooder.
#[test]
fn flooding_device_is_rate_limited_while_honest_devices_proceed() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let bob_secret = secret_of(bob);
    let key = epoch1_key();
    let tag = space_tag(&key, 7);
    let schema = schema();
    let mut world = in_memory(&schema);

    // Install tight flood config on Home so test stays fast.
    let cfg = FloodConfig {
        messages_per_sec: 10,
        message_burst: 12,
        envelopes_per_sec: 5,
        envelope_burst: 3,
        bytes_per_sec: 100_000,
        byte_burst: 100_000,
        max_changes_per_round: 50,
        ..FloodConfig::default()
    };
    world.sessions[index(home)] =
        Session::with_flood_config(Arc::new(schema.clone()), 7, secret_of(home), cfg);
    world.connect(home, ana);
    world.settle().unwrap();

    // Bob floods Home with 50 signed Changes envelopes in 0ms.
    for n in 1..=50u64 {
        let item = LogPayload::Data(change(vec![insert(100 + n, &format!("s{n}"))])).encode();
        let env = Envelope::seal(7, 1, &key, &bob_secret, n, &[item]).unwrap();
        let wire = WireMessage::sign(
            &bob_secret,
            Message::Changes(Changes {
                space_tag: tag,
                envelopes: vec![env],
            }),
        );
        world
            .deliver(&Letter {
                from: bob,
                to: home,
                bytes: wire.encode(),
            })
            .unwrap();
    }
    let bob_stats = world.sessions[index(home)].flood_guard().stats(bob);
    assert!(
        bob_stats.dropped_messages >= 45,
        "expected flooder drops, got {bob_stats:?}"
    );
    assert!(world.meta(home).log_number <= 3);

    // Meanwhile Ana (honest) submits changes and syncs cleanly with Home with zero drops!
    world.letters.clear();
    world.local(ana, vec![insert(1, "ana1")]);
    world.settle().unwrap();
    assert_eq!(world.row(home, 1), Some(task(1, "ana1", 0)));
    assert_eq!(world.row(ana, 1), Some(task(1, "ana1", 0)));
    assert_eq!(
        world.sessions[index(home)]
            .flood_guard()
            .stats(ana)
            .dropped_messages,
        0
    );
}

/// Each question is short, and its answer has the whole log.
#[test]
fn whoever_asks_again_and_again_gets_no_more_than_its_share() {
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let schema = schema();
    let mut world = in_memory(&schema);
    let cfg = FloodConfig {
        answer_bytes_per_sec: 100_000,
        answer_burst: 250_000,
        ..FloodConfig::default()
    };
    world.sessions[index(home)] =
        Session::with_flood_config(Arc::new(schema.clone()), 7, secret_of(home), cfg);
    world.local(home, vec![insert(1, "a")]);
    world.local(home, vec![update(1, &[(NOTE, text(&"x".repeat(50_000)))])]);
    world.connect(home, bob);
    // Bob never takes the answer, so that he always asks for the same.
    let question = world.sessions[index(bob)]
        .last_have(&world.txs[index(bob)])
        .unwrap();
    world.letters.clear();
    let ask = |world: &mut World<MemTx>| {
        world
            .deliver(&Letter {
                from: bob,
                to: home,
                bytes: question.encode(),
            })
            .unwrap();
        let is_answer = |letter: &Letter| {
            let wire = WireMessage::decode(&letter.bytes).unwrap();
            matches!(wire.message, Message::Entries(_))
        };
        std::mem::take(&mut world.letters).iter().any(is_answer)
    };
    let answers = (0..50).filter(|_| ask(&mut world)).count();
    assert!((2..=5).contains(&answers), "{answers}");
    assert!(world.sessions[index(home)].take_ignored().contains(&bob));
    // Later there is something again, and the others have lost nothing.
    world.sessions[index(home)].set_now_ms(3_000);
    assert!(ask(&mut world));
    world.connect(home, ana);
    world.settle().unwrap();
    assert_eq!(world.meta(ana).log_number, 2);
}

/// Epoch rotation via `RemoveMember` + HPKE `KeyWrap` delivers epoch 2 key to Ana, rejects
/// other keys and non-owner `RemovedNotice`s, and excludes Bob from epoch 2.
#[test]
fn only_the_removal_in_the_log_decides_about_the_key_and_the_notice() {
    let (people, devices) = test_keys();
    let owner_person = &people[0];
    let ana_person = &people[1];
    let bob_person = &people[2];
    let (home, ana, bob) = (dev_home(), dev_ana(), dev_bob());
    let key1 = epoch1_key();
    let tag1 = space_tag(&key1, 7);
    let schema = schema();
    let mut world = in_memory(&schema);
    connect_all(&mut world);
    world.settle().unwrap();

    // Non-owner (Ana) cannot inject a fake KeyWrap or fake RemovedNotice.
    let fake_key = EpochKey::from_bytes([0xee; 32]);
    let fake = |to: usize| {
        let device = &devices[to];
        WrappedKey::seal(7, &fake_key, device.public(), device.x25519_public()).unwrap()
    };
    let fake_kw = WireMessage::sign(
        &devices[1],
        Message::KeyWrap(KeyWrap {
            space_tag: tag1,
            key: fake(2),
            notices: vec![],
        }),
    );
    world
        .deliver(&Letter {
            from: ana,
            to: bob,
            bytes: fake_kw.encode(),
        })
        .unwrap();
    assert!(!world.txs[index(bob)].epochs().unwrap().contains_key(&2));

    let fake_notice = RemovedNotice::sign(ana_person, 7, bob);
    let fake_rn = WireMessage::sign(&devices[1], Message::RemovedNotice(fake_notice));
    world
        .deliver(&Letter {
            from: ana,
            to: bob,
            bytes: fake_rn.encode(),
        })
        .unwrap();
    assert!(world.sessions[index(bob)].received_removal().is_none());

    // Owner removes Bob and rotates to epoch 2 with fresh key2.
    let key2 = EpochKey::from_bytes([0x22; 32]);
    let notice_bob = RemovedNotice::sign(owner_person, 7, bob);
    let rotation = Rotation {
        key: key2.clone(),
        notices: BTreeMap::from([(bob, notice_bob.clone())]),
    };

    let remove_op = SignedGovOp::sign(
        7,
        owner_person,
        home,
        1,
        GovOp::RemoveMember {
            person: bob_person.public(),
            new_tag: space_tag(&key2, 7),
        },
    );
    let (applied, msgs) = world.sessions[index(home)]
        .local_gov_with_rotation(&mut world.txs[index(home)], &remove_op, Some(rotation))
        .unwrap();
    assert!(applied);
    world.post(home, msgs);
    world.settle().unwrap();

    // Ana received epoch 2 key and converged; Bob received the owner's RemovedNotice and got no key2.
    assert_eq!(world.meta(home).epoch, 2);
    assert_eq!(world.meta(ana).epoch, 2);
    assert_eq!(world.txs[index(ana)].epochs().unwrap()[&2].key, key2);
    assert!(!world.txs[index(bob)].epochs().unwrap().contains_key(&2));
    assert_eq!(
        world.sessions[index(bob)].received_removal(),
        Some(&notice_bob)
    );

    // New epoch 2 change syncs between Home and Ana; Bob cannot decrypt or submit changes.
    world.local(home, vec![insert(10, "e2h")]);
    world.local(ana, vec![insert(11, "e2a")]);
    world.settle().unwrap();
    assert_eq!(world.row(ana, 10), Some(task(10, "e2h", 0)));
    assert_eq!(world.row(home, 11), Some(task(11, "e2a", 0)));
    assert_eq!(world.row(bob, 10), None);
}
