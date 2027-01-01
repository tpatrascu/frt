//! Tests for copies that are interrupted, damaged, or not wanted anymore.

use std::path::Path;
use std::sync::Arc;

use crate::apply::Outcome;
use crate::change::Change;
use crate::crypto::{DeviceSecret, EpochKey, PersonSecret};
use crate::errors::Result;
use crate::exchange::Session;
use crate::governance::{DeviceRecord, LogPayload, Role};
use crate::identity::{DeviceCert, INVITATION_SECS, JoinRequest, invitation};
use crate::join::{NewInvitation, create_invitation, redeem_invitation, remove_device};
use crate::message::{JoinResponse, Message, RemovedNotice, SnapshotPart, SnapshotRequest};
use crate::ordered::Member;
use crate::snapshot::{
    Answer, COPY_IDLE_MS, COPY_LEFT_MS, MAX_COPIES_PER_HOUR, SnapshotDonor, SnapshotReceiver,
    unfinished_joins,
};
use crate::test_tables::{TASKS, insert, schema, task, task_key};
use crate::tx::{Meta, OutboxState, OutboxWrite, Records, RowChange, Tx as _};
use crate::tx_fdb::FdbStore;
use crate::tx_tests::{TempDir, crash_copy::crash_copy, open};
use crate::value::{Key, Value};

const SPACE: u64 = 7;
const NOW: u64 = 1_700_000_000;
const ROWS: u64 = 60;
/// Small enough for many parts.
const PART: usize = 700;

fn secret(number: u8) -> DeviceSecret {
    DeviceSecret::from_seed([number; 32])
}

fn person(number: u8) -> PersonSecret {
    PersonSecret::from_seed([100 + number; 32])
}

/// The home with [`ROWS`] rows, which has invited devices 1 and 2.
struct Home {
    dir: TempDir,
    store: FdbStore,
    session: Session,
    responses: [JoinResponse; 2],
}

impl Home {
    fn new() -> Self {
        let dir = TempDir::new();
        let store = open(&dir);
        let schema = Arc::new(schema());
        let member = Member {
            schema: &schema,
            space: SPACE,
            device: secret(0).public(),
        };
        let cert = DeviceCert::for_device(&person(0), &secret(0));
        let key = EpochKey::from_bytes([0x52; 32]);
        (member.create(&mut store.space(SPACE), member.device, cert, key)).unwrap();
        let mut session = Session::new(Arc::clone(&schema), SPACE, secret(0));
        let steps = (1..=ROWS).map(|id| insert(id, &format!("t{id}")));
        let change = Change::new(&schema, steps.collect()).unwrap();
        let (outcome, _) = session.local(&mut store.space(SPACE), &change).unwrap();
        assert!(matches!(outcome, Outcome::Applied(_)), "{outcome:?}");
        let responses = [1, 2].map(|number| {
            let sample = invitation();
            let new = NewInvitation {
                space_name: "S".into(),
                role: Some(Role::Writer),
                expires: NOW + INVITATION_SECS,
                database: sample.database,
                connection: sample.connection,
                addresses: sample.addresses,
            };
            let tx = &mut store.space(SPACE);
            let owner = person(0);
            let invitation =
                create_invitation(tx, SPACE, owner.public(), secret(0).public(), new).unwrap();
            let cert = DeviceCert::for_device(&person(number), &secret(number));
            let request = JoinRequest::create(&invitation, &secret(number), cert).unwrap();
            let outcome = redeem_invitation(&mut session, tx, &owner, &request, NOW).unwrap();
            assert!(outcome.response.accepted());
            outcome.response
        });
        Self {
            dir,
            store,
            session,
            responses,
        }
    }

    fn donor(&self) -> SnapshotDonor {
        let donor = SnapshotDonor::open(&self.store, self.dir.path()).unwrap();
        donor.with_part_bytes(PART)
    }

    fn remove(&mut self, number: u8) -> RemovedNotice {
        let tx = &mut self.store.space(SPACE);
        let (session, person_key) = (&mut self.session, person(number).public());
        let outcome = remove_device(session, tx, &person(0), person_key, secret(number).public());
        outcome.unwrap().notices.into_values().next().unwrap()
    }

    /// Nothing holds back the log, and nothing takes space on the disk.
    fn assert_clean(&self) {
        assert!(self.store.db().list_cdc_slots().is_empty());
        assert!(!self.dir.path().join("frt_copy").exists());
    }
}

struct Joiner {
    dir: TempDir,
    store: FdbStore,
}

impl Joiner {
    fn new() -> Self {
        Self::with(TempDir::new())
    }

    fn with(dir: TempDir) -> Self {
        let store = open(&dir);
        Self { dir, store }
    }

    fn receiver(&self, number: u8, response: &JoinResponse) -> SnapshotReceiver {
        let folder = self.dir.path();
        SnapshotReceiver::open(&self.store, folder, &secret(number), response.clone()).unwrap()
    }

    fn assert_clean(&self) {
        assert!(self.store.db().list_subscriptions().unwrap().is_empty());
        let tables = self.store.db().list_tables();
        assert!(
            !tables.iter().any(|name| name.starts_with("join_")),
            "{tables:?}"
        );
        assert!(!self.dir.path().join("frt_join_7").exists());
        assert!(unfinished(&self.store, self.dir.path()).is_empty());
    }

    fn assert_nothing_arrived(&self) {
        self.assert_clean();
        let tx = self.store.space(SPACE);
        assert!(tx.meta().unwrap().is_none());
        for id in 1..=ROWS {
            assert!(tx.get(TASKS, &task_key(id)).unwrap().is_none());
        }
    }

    fn assert_joined(&self, home: &Home) {
        self.assert_clean();
        let (tx, theirs) = (self.store.space(SPACE), home.store.space(SPACE));
        for id in 1..=ROWS {
            let row = tx.get(TASKS, &task_key(id)).unwrap();
            assert!(row.is_some());
            assert_eq!(row, theirs.get(TASKS, &task_key(id)).unwrap());
        }
        let (meta, home) = (tx.meta().unwrap().unwrap(), theirs.meta().unwrap().unwrap());
        assert_eq!(meta.row_lthash, home.row_lthash);
        assert_eq!(meta.log_hash, home.log_hash);
    }
}

fn unfinished(store: &FdbStore, folder: &Path) -> Vec<JoinResponse> {
    unfinished_joins(store, folder).unwrap()
}

fn ask(home: &Home, donor: &mut SnapshotDonor, to: &SnapshotReceiver, number: u8) -> Answer {
    let device = secret(number).public();
    (donor.answer(&home.store, SPACE, device, &to.request(), 0)).unwrap()
}

/// Returns whether a part has arrived.
fn next(home: &Home, donor: &mut SnapshotDonor, to: &mut SnapshotReceiver) -> bool {
    match ask(home, donor, to, 1) {
        Answer::Part(part) => {
            to.take(&part).unwrap();
            true
        }
        Answer::Done => false,
        answer => panic!("{answer:?}"),
    }
}

fn finish(home: &Home, donor: &mut SnapshotDonor, mut to: SnapshotReceiver, joiner: &Joiner) {
    while next(home, donor, &mut to) {}
    assert_eq!(to.finish(&joiner.store, None).unwrap().0, ROWS);
    joiner.assert_joined(home);
    home.assert_clean();
}

/// The number of parts of a whole copy.
fn count_parts(home: &Home) -> usize {
    let (joiner, mut donor) = (Joiner::new(), home.donor());
    let mut to = joiner.receiver(1, &home.responses[0]);
    let mut parts = 0;
    while next(home, &mut donor, &mut to) {
        parts += 1;
        // The slot is gone before the first part is sent.
        assert!(home.store.db().list_cdc_slots().is_empty());
    }
    assert!(parts > 8, "{parts}");
    parts
}

#[test]
fn a_copy_continues_after_each_part() {
    let home = Home::new();
    for at in 0..=count_parts(&home) {
        let (joiner, mut donor) = (Joiner::new(), home.donor());
        let mut to = joiner.receiver(1, &home.responses[0]);
        for _ in 0..at {
            assert!(next(&home, &mut donor, &mut to));
        }
        let before = to.progress();

        // An answer that is lost, and one that comes twice.
        let _ = ask(&home, &mut donor, &to, 1);
        if let Answer::Part(part) = ask(&home, &mut donor, &to, 1) {
            let after = to.take(&part).unwrap();
            assert!(after.done > before.done);
            assert_eq!(to.take(&part).unwrap(), after);
        }
        let before = to.progress();

        // The joiner crashes, and continues with the copy of its files.
        let copy = TempDir::new();
        crash_copy(joiner.dir.path(), copy.path());
        let joiner = Joiner::with(copy);
        let answers = unfinished(&joiner.store, joiner.dir.path());
        assert_eq!(answers, home.responses[..1]);
        let to = joiner.receiver(1, &answers[0]);
        assert_eq!(to.progress(), before);
        finish(&home, &mut donor, to, &joiner);
    }
}

#[test]
fn a_joiner_that_is_closed_continues() {
    let home = Home::new();
    let (joiner, mut donor) = (Joiner::new(), home.donor());
    let mut progress = 0;
    loop {
        let mut to = joiner.receiver(1, &home.responses[0]);
        assert_eq!(to.progress().done, progress);
        if !next(&home, &mut donor, &mut to) {
            finish(&home, &mut donor, to, &joiner);
            return;
        }
        progress = to.progress().done;
    }
}

/// The computer goes off after the space is here, or the disk has damaged the file.
#[test]
fn a_file_that_nobody_needs_is_deleted_when_the_database_is_opened() {
    let home = Home::new();
    let (joiner, mut donor) = (Joiner::new(), home.donor());
    let file = joiner.dir.path().join("frt_join_7");
    let mut to = joiner.receiver(1, &home.responses[0]);
    while next(&home, &mut donor, &mut to) {}
    let content = std::fs::read(&file).unwrap();
    to.finish(&joiner.store, None).unwrap();
    std::fs::write(&file, content).unwrap();
    assert_eq!(unfinished(&joiner.store, joiner.dir.path()), []);
    joiner.assert_joined(&home);

    let joiner = Joiner::new();
    std::fs::write(joiner.dir.path().join("frt_join_7"), b"nothing").unwrap();
    assert_eq!(unfinished(&joiner.store, joiner.dir.path()), []);
    joiner.assert_nothing_arrived();
}

#[test]
fn a_donor_that_is_opened_again_begins_a_new_copy() {
    let home = Home::new();
    for at in 1..=count_parts(&home) {
        let (joiner, mut donor) = (Joiner::new(), home.donor());
        let mut to = joiner.receiver(1, &home.responses[0]);
        for _ in 0..at {
            assert!(next(&home, &mut donor, &mut to));
        }
        let first = to.request().copy;
        // As after a crash, the file is still there.
        std::mem::forget(donor);
        assert!(home.dir.path().join("frt_copy").exists());
        let mut donor = home.donor();
        home.assert_clean();
        if to.is_complete() {
            // It has everything. The donor makes a copy for nothing, and deletes it later.
            to.finish(&joiner.store, None).unwrap();
            joiner.assert_joined(&home);
            continue;
        }
        assert!(next(&home, &mut donor, &mut to));
        assert_ne!(to.request().copy, first);
        finish(&home, &mut donor, to, &joiner);
    }
}

#[test]
fn a_removal_ends_the_copy_before_each_part() {
    let parts = count_parts(&Home::new());
    for at in 0..=parts {
        let mut home = Home::new();
        let (joiner, mut donor) = (Joiner::new(), home.donor());
        let mut to = joiner.receiver(1, &home.responses[0]);
        for _ in 0..at {
            assert!(next(&home, &mut donor, &mut to));
        }
        let notice = home.remove(1);
        assert_eq!(ask(&home, &mut donor, &to, 1), Answer::NotAMember);
        home.assert_clean();

        // The session tells it why.
        let person = person(1).public();
        assert!(to.is_removed_by(&notice, person));
        let request = Message::SnapshotRequest(to.request());
        let request = crate::message::WireMessage::sign(&secret(1), request);
        let answers = (home.session)
            .handle(&mut home.store.space(SPACE), &request)
            .unwrap();
        assert_eq!(answers.len(), 1);
        let Message::RemovedNotice(answer) = &answers[0].message.message else {
            panic!("{answers:?}");
        };
        assert_eq!(*answer, notice);

        // A notice for somebody else, or from somebody else, changes nothing.
        let other = home.remove(2);
        assert!(!to.is_removed_by(&other, person));
        let device = secret(1).public();
        let forged = RemovedNotice::sign(&self::person(2), SPACE, device);
        assert!(!to.is_removed_by(&forged, person));
        // The person may have done it from another device.
        let own = RemovedNotice::sign(&self::person(1), SPACE, device);
        assert!(to.is_removed_by(&own, person));

        to.give_up(&joiner.store).unwrap();
        joiner.assert_nothing_arrived();
    }
}

#[test]
fn only_one_device_at_a_time_gets_a_copy() {
    let home = Home::new();
    let (first, second, mut donor) = (Joiner::new(), Joiner::new(), home.donor());
    let mut to = first.receiver(1, &home.responses[0]);
    assert!(next(&home, &mut donor, &mut to));
    let other = second.receiver(2, &home.responses[1]);
    assert_eq!(ask(&home, &mut donor, &other, 2), Answer::NotNow);
    // It does not disturb the first one.
    finish(&home, &mut donor, to, &first);
    assert!(matches!(ask(&home, &mut donor, &other, 2), Answer::Part(_)));
    other.give_up(&second.store).unwrap();
}

/// The first one is switched off in the middle.
#[test]
fn a_device_that_is_gone_holds_up_others_for_a_minute() {
    let home = Home::new();
    let (first, second, mut donor) = (Joiner::new(), Joiner::new(), home.donor());
    let mut to = first.receiver(1, &home.responses[0]);
    let mut other = second.receiver(2, &home.responses[1]);
    let mut answer = |device: u8, request: &SnapshotRequest, now| {
        let device = secret(device).public();
        (donor.answer(&home.store, SPACE, device, request, now)).unwrap()
    };
    let mut asked = 0;
    // It keeps its copy for as long as it asks for more, however slow it is.
    for _ in 0..3 {
        asked += COPY_LEFT_MS - 1;
        let Answer::Part(part) = answer(1, &to.request(), asked) else {
            panic!("no part");
        };
        to.take(&part).unwrap();
        let now = asked + COPY_LEFT_MS - 1;
        assert_eq!(answer(2, &other.request(), now), Answer::NotNow);
    }
    let id = to.request().copy;
    // Somebody who is not a member cannot take it away.
    let now = asked + COPY_LEFT_MS;
    assert_eq!(answer(9, &other.request(), now), Answer::NotAMember);
    let Answer::Part(part) = answer(2, &other.request(), now) else {
        panic!("still held up");
    };
    assert_ne!(Some(part.copy), id);
    other.take(&part).unwrap();
    // When the first one comes back, it has to wait, and then begins anew.
    assert_eq!(answer(1, &to.request(), now), Answer::NotNow);
    while let Answer::Part(part) = answer(2, &other.request(), now) {
        other.take(&part).unwrap();
    }
    assert_eq!(other.finish(&second.store, None).unwrap().0, ROWS);
    second.assert_joined(&home);
    assert!(next(&home, &mut donor, &mut to));
    assert_ne!(to.request().copy, id);
    finish(&home, &mut donor, to, &first);
}

#[test]
fn a_copy_is_deleted_an_hour_after_the_last_request() {
    let home = Home::new();
    let (joiner, mut donor) = (Joiner::new(), home.donor());
    let mut to = joiner.receiver(1, &home.responses[0]);
    let device = secret(1).public();
    let mut now = 5;
    for _ in 0..3 {
        now += COPY_IDLE_MS - 1;
        let answer = donor.answer(&home.store, SPACE, device, &to.request(), now);
        let Answer::Part(part) = answer.unwrap() else {
            panic!("no part");
        };
        to.take(&part).unwrap();
    }
    let id = to.request().copy;
    donor.expire(now + COPY_IDLE_MS - 1).unwrap();
    assert!(home.dir.path().join("frt_copy").exists());
    donor.expire(now + COPY_IDLE_MS).unwrap();
    home.assert_clean();
    // The joiner is not lost. It gets another one.
    assert!(next(&home, &mut donor, &mut to));
    assert_ne!(to.request().copy, id);
    finish(&home, &mut donor, to, &joiner);
}

#[test]
fn a_device_gets_only_some_copies_within_an_hour() {
    let home = Home::new();
    let (first, second, mut donor) = (Joiner::new(), Joiner::new(), home.donor());
    let to = first.receiver(1, &home.responses[0]);
    let mut answer = |device: u8, request: &SnapshotRequest, now| {
        let device = secret(device).public();
        (donor.answer(&home.store, SPACE, device, request, now)).unwrap()
    };
    // Each time, it says that it has everything, and begins anew.
    let mut get_all = |now| {
        let Answer::Part(part) = answer(1, &to.request(), now) else {
            return false;
        };
        let all = SnapshotRequest {
            copy: Some(part.copy),
            from: part.total,
            ..to.request()
        };
        assert_eq!(answer(1, &all, now), Answer::Done);
        true
    };
    for now in 0..MAX_COPIES_PER_HOUR as u64 {
        assert!(get_all(now));
    }
    assert!(!get_all(10));
    assert!(!get_all(60 * 60 * 1_000 - 1));
    // An hour after the first one, there is room for one more.
    assert!(get_all(60 * 60 * 1_000));
    assert!(!get_all(60 * 60 * 1_000));
    // Others are not affected.
    let other = second.receiver(2, &home.responses[1]);
    assert!(matches!(
        answer(2, &other.request(), 60 * 60 * 1_000),
        Answer::Part(_)
    ));
    to.give_up(&first.store).unwrap();
    other.give_up(&second.store).unwrap();
}

#[test]
fn a_repeated_last_request_begins_no_other_copy() {
    let home = Home::new();
    let (joiner, mut donor) = (Joiner::new(), home.donor());
    let mut to = joiner.receiver(1, &home.responses[0]);
    while next(&home, &mut donor, &mut to) {}
    for _ in 0..2 {
        assert_eq!(ask(&home, &mut donor, &to, 1), Answer::Done);
        home.assert_clean();
    }
}

#[test]
fn a_request_with_another_epoch_gets_nothing() {
    let mut home = Home::new();
    let (joiner, mut donor) = (Joiner::new(), home.donor());
    let mut to = joiner.receiver(1, &home.responses[0]);
    assert!(next(&home, &mut donor, &mut to));
    // The copy that exists is still good: the joiner gets the rest from the log. A new one with the
    // old key is not.
    home.remove(2);
    assert!(next(&home, &mut donor, &mut to));
    donor.close().unwrap();
    assert_eq!(ask(&home, &mut donor, &to, 1), Answer::NotNow);
    home.assert_clean();
    to.give_up(&joiner.store).unwrap();
}

/// Take a whole copy, with `change` in place of what the donor has sent.
fn take_changed(
    home: &Home,
    joiner: &Joiner,
    mut change: impl FnMut(&mut SnapshotPart),
) -> Result<(u64, usize)> {
    let mut donor = home.donor();
    let mut to = joiner.receiver(1, &home.responses[0]);
    while !to.is_complete() {
        let Answer::Part(mut part) = ask(home, &mut donor, &to, 1) else {
            panic!("no part");
        };
        change(&mut part);
        let before = to.progress();
        if to.take(&part)? == before {
            to.give_up(&joiner.store)?;
            return Ok((0, 0));
        }
    }
    to.finish(&joiner.store, None)
}

#[test]
fn a_damaged_copy_leaves_nothing() {
    let home = Home::new();
    let parts = count_parts(&home);
    for at in 0..parts {
        let joiner = Joiner::new();
        let mut number = 0;
        let result = take_changed(&home, &joiner, |part| {
            if number == at {
                let middle = part.bytes.len() / 2;
                part.bytes[middle] ^= 1;
            }
            number += 1;
        });
        assert!(result.is_err(), "part {at}");
        joiner.assert_nothing_arrived();
    }
    type Damage = fn(&mut SnapshotPart);
    let damages: [Damage; 4] = [
        // The first frame says that it is longer than allowed, or than the copy.
        |part| part.bytes[..4].copy_from_slice(&u32::MAX.to_le_bytes()),
        |part| part.bytes[..4].copy_from_slice(&1_000_000_u32.to_le_bytes()),
        |part| part.bytes[..4].copy_from_slice(&0_u32.to_le_bytes()),
        // The copy ends in the middle of a frame.
        |part| {
            part.total = 500;
            part.bytes.truncate(500);
        },
    ];
    for damage in damages {
        let joiner = Joiner::new();
        let result = take_changed(&home, &joiner, |part| {
            if part.from == 0 {
                damage(part);
            } else {
                // The joiner still believes the first one.
                part.from = part.from.min(part.total);
            }
        });
        assert!(result.is_err());
        joiner.assert_nothing_arrived();
    }
    // Afterwards, it can join as if nothing had happened.
    let joiner = Joiner::new();
    assert_eq!(take_changed(&home, &joiner, |_| {}).unwrap().0, ROWS);
    joiner.assert_joined(&home);
}

/// A donor can write what it wants into its copy. Its outbox says that a change of its own has
/// replaced a row of another space, which the joiner would then put back.
#[test]
fn a_copy_brings_no_rows_of_other_spaces() {
    const OTHER: u64 = 8;
    let home = Home::new();
    let mut foreign = task(500, "evil", 0);
    foreign[0] = Value::UInt64(OTHER);
    let tx = &mut home.store.space(SPACE);
    let mut meta = tx.meta().unwrap().unwrap();
    let number = meta.next_number;
    meta.next_number += 1;
    meta.row_lthash.add_row(TASKS, &foreign);
    let payload = LogPayload::Data(Change::new(&schema(), vec![insert(500, "mine")]).unwrap());
    let effect = vec![RowChange {
        table: TASKS,
        key: task_key(500),
        old: Some(foreign),
        new: None,
    }];
    let mut records = Records {
        meta: Some(meta),
        ..Records::default()
    };
    let write = OutboxWrite::Add(payload, OutboxState::Applied(effect));
    records.outbox.insert(number, write);
    tx.write(&[], &records).unwrap();

    let joiner = Joiner::new();
    let result = take_changed(&home, &joiner, |_| {});
    assert!(result.is_err(), "{result:?}");
    joiner.assert_nothing_arrived();
    let key = Key(vec![Value::UInt64(OTHER), Value::UInt64(500)]);
    assert_eq!(joiner.store.space(OTHER).get(TASKS, &key).unwrap(), None);
}

/// Any member can give a copy, and everything in it is only a claim. The home has signed what the
/// log leads to, so nobody can give themselves more rights, change a row, or say that changes have
/// arrived that they hold back.
#[test]
fn a_donor_cannot_change_what_the_home_has_signed() {
    type Lie = fn(&mut Meta, &mut Records, &mut Vec<RowChange>);
    let lies: [(&str, Lie); 5] = [
        ("a role", |_, records, _| {
            records
                .members
                .insert(person(1).public(), Some(Role::Owner));
        }),
        ("a new member", |_, records, _| {
            records
                .members
                .insert(person(9).public(), Some(Role::Owner));
        }),
        ("a device", |_, records, _| {
            let cert = DeviceCert::for_device(&person(1), &secret(9));
            let record = DeviceRecord::from_cert(cert);
            records.devices.insert(secret(9).public(), record);
        }),
        ("a number", |_, records, _| {
            records.seen.insert(secret(1).public(), 5);
        }),
        ("a row", |meta, _, rows| {
            let (old, new) = (task(1, "t1", 0), task(1, "lie", 0));
            meta.row_lthash.sub_row(TASKS, &old);
            meta.row_lthash.add_row(TASKS, &new);
            rows.push(RowChange {
                table: TASKS,
                key: task_key(1),
                old: Some(old),
                new: Some(new),
            });
        }),
    ];
    for (what, lie) in lies {
        let home = Home::new();
        let tx = &mut home.store.space(SPACE);
        let mut meta = tx.meta().unwrap().unwrap();
        let (mut records, mut rows) = (Records::default(), Vec::new());
        lie(&mut meta, &mut records, &mut rows);
        records.meta = Some(meta);
        tx.write(&rows, &records).unwrap();
        let joiner = Joiner::new();
        let result = take_changed(&home, &joiner, |_| {});
        assert!(result.is_err(), "{what}: {result:?}");
        joiner.assert_nothing_arrived();
    }
}
