//! What both databases must do, and what can go wrong only in fdb.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use fdb::{CancelToken, Database, DbConfig, SqlSession};

use crate::apply::{Outcome, apply_change};
use crate::change::Change;
use crate::contact::Contact;
use crate::crypto::{
    ConnectionKey, ConnectionSecret, DeviceKey, DeviceSecret, EpochKey, Nonce, PersonKey,
    PersonSecret, Signature, SpaceTag, space_tag,
};
use crate::envelope::{Envelope, HomeCheckpoint};
use crate::errors::{Error, Result};
use crate::governance::{DeviceRecord, LogPayload, Role};
use crate::hash::LtHash16;
use crate::identity::DeviceCert;
use crate::message::RemovedNotice;
use crate::names::{Name, PersonCard};
use crate::rows::Rows;
use crate::schema::{
    Column, ColumnNo, ColumnType, IndexNo, MAX_INDEX_ENTRY_BYTES, Schema, Table, TableNo,
    UniqueIndex,
};
use crate::server::{Purpose, SealedAccount, Server, ServerKey};
use crate::test_tables::{
    NOTE, TASKS, TITLE, VOTES, delete, insert, schema, task, task_key, text, update,
};
use crate::tx::{Claim, LostEntries};
use crate::tx::{
    EpochRecord, Hash, InviteRecord, Limit, LogEntry, MailRecord, Meta, Origin, OutboxEntry,
    OutboxState, OutboxWrite, Records, RowChange, Tx,
};
use crate::tx_fdb::{FdbStore, FdbTx, Point};
use crate::tx_mem::MemTx;
use crate::value::{Key, Row, Value};

#[path = "../../frt-sim/src/crash_copy.rs"]
pub(crate) mod crash_copy;

/// A new directory that is deleted in the end.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_sync_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config() -> DbConfig {
    DbConfig {
        sync_on_commit: false,
        ..DbConfig::default()
    }
}

pub(crate) fn database(path: &Path, config: DbConfig) -> Arc<Database> {
    Arc::new(Database::open(path, config).unwrap())
}

pub(crate) fn open(dir: &TempDir) -> FdbStore {
    FdbStore::open_unsynced(database(&dir.0, config()), schema()).unwrap()
}

/// The space of the rows in [`crate::test_tables`].
const SPACE: u64 = 7;

fn row(id: u64, old: Option<&str>, new: Option<&str>) -> RowChange {
    RowChange {
        table: TASKS,
        key: task_key(id),
        old: old.map(|title| task(id, title, 0)),
        new: new.map(|title| task(id, title, 0)),
    }
}

fn dev_key(id: u64) -> DeviceKey {
    DeviceKey::from_u64_id(id)
}

fn change(id: u64) -> Change {
    Change::new(&schema(), vec![insert(id, "a")]).unwrap()
}

fn payload(id: u64) -> LogPayload {
    LogPayload::Data(change(id))
}

fn meta(next_number: u64) -> Meta {
    Meta {
        home: DeviceKey([255; 32]),
        term: 1,
        name: (next_number > 3).then(|| Name::new("Kitchen").unwrap()),
        server: (next_number > 3).then(server),
        epoch: 1,
        epoch_tag: SpaceTag([6; 32]),
        next_number,
        log_number: 2,
        log_hash: Hash([1; 32]),
        checkpoint: Some(HomeCheckpoint {
            state: Hash([0x5a; 32]),
            space_tag: SpaceTag([5; 32]),
            term: 1,
            log_number: 2,
            log_hash: Hash([1; 32]),
            home_sig: Signature([7; 64]),
        }),
        row_lthash: LtHash16::of([(TASKS, &task(1, "a", 0))]),
        stopped: None,
        lost: (next_number > 3).then(|| LostEntries {
            since_ms: 8,
            claims: [1, 2]
                .map(|n| (DeviceKey([n; 32]), Claim { said_ms: 9, end: 3 }))
                .into(),
        }),
        arrived: next_number / 2,
    }
}

fn server() -> Server {
    let key = ServerKey(PersonSecret::from_seed([8; 32]).public().0);
    Server {
        key,
        addresses: vec!["192.0.2.1:7843".into()],
        purpose: Purpose::Mailbox,
        account: SealedAccount::from_bytes([4; 72]),
    }
}

fn left_mail() -> MailRecord {
    MailRecord {
        server: server(),
        left: Some((3, 1_700_000_000)),
        memory: vec![],
    }
}

fn entry(number: u64) -> LogEntry {
    LogEntry {
        number,
        term: 1,
        epoch: 1,
        device: dev_key(3),
        device_number: number + 10,
        payload: payload(number),
        applied: number.is_multiple_of(2),
        hash: Hash([number as u8; 32]),
        order_sig: Some(vec![number as u8; 64]),
    }
}

/// Everything that a transaction can write: rows, two changes in the outbox, two in the log,
/// plus members, devices, epochs and invites.
fn start() -> (Vec<RowChange>, Records) {
    let rows = vec![row(1, None, Some("a")), row(2, None, Some("b"))];
    let applied = OutboxState::Applied(rows.clone());
    let person = PersonSecret::from_seed([1; 32]);
    let dev = DeviceSecret::from_seed([2; 32]);
    let cert = DeviceCert::for_device(&person, &dev);
    let epoch_key = EpochKey::from_bytes([0x33; 32]);
    let records = Records {
        origin: Origin::Own,
        meta: Some(meta(3)),
        outbox: BTreeMap::from([
            (1, OutboxWrite::Add(payload(1), applied)),
            (2, OutboxWrite::Add(payload(2), OutboxState::Blocked)),
        ]),
        log: vec![entry(1), entry(2)],
        seen: BTreeMap::from([(dev_key(3), 12), (dev_key(4), 1)]),
        members: BTreeMap::from([(person.public(), Some(Role::Owner))]),
        devices: BTreeMap::from([(dev.public(), DeviceRecord::from_cert(cert))]),
        epochs: BTreeMap::from([(
            1,
            EpochRecord {
                epoch: 1,
                space_tag: space_tag(&epoch_key, SPACE),
                key: epoch_key,
            },
        )]),
        invites: BTreeMap::from([(
            Hash([9; 32]),
            InviteRecord {
                secret_hash: Hash([9; 32]),
                role: Some(Role::Writer),
                expires: u64::MAX - 1,
                used_by: Some(dev_key(6)),
            },
        )]),
        new_keys: [new_key(2), new_key(3)]
            .map(|(tag, key)| (tag, Some(key)))
            .into(),
        removals: BTreeMap::from([(dev.public(), notice(2))]),
        removed_keys: BTreeMap::from([(dev.public(), contact(2, 1).cert.connection)]),
        contacts: [2, 3]
            .map(|n| (contact(n, 1).device(), Some(contact(n, 1))))
            .into(),
        cards: [2, 3].map(|n| (card(n, 1).person, Some(card(n, 1)))).into(),
        carried: [(1, 2), (3, 1)]
            .map(|(number, count)| ((dev.public(), number), Some(envelope(number, count))))
            .into(),
        refused: BTreeMap::new(),
        mail: Some(Some(MailRecord {
            server: server(),
            left: None,
            memory: vec![1, 2, 3],
        })),
    };
    (rows, records)
}

fn new_key(fill: u8) -> (SpaceTag, EpochKey) {
    (SpaceTag([fill; 32]), EpochKey::from_bytes([fill; 32]))
}

fn envelope(number: u64, count: u64) -> Envelope {
    let items: Vec<_> = (0..count).map(|id| payload(id).encode()).collect();
    let mut envelope = Envelope::seal(
        SPACE,
        1,
        &EpochKey::from_bytes([0x33; 32]),
        &DeviceSecret::from_seed([2; 32]),
        number,
        &items,
    )
    .unwrap();
    // Otherwise it would be another one each time.
    envelope.nonce = Nonce([number as u8; 24]);
    envelope.sig = Signature([number as u8; 64]);
    envelope.body.fill(count as u8);
    envelope
}

fn notice(by: u8) -> RemovedNotice {
    let device = DeviceSecret::from_seed([2; 32]).public();
    RemovedNotice::sign(&PersonSecret::from_seed([by; 32]), SPACE, device)
}

fn contact(device: u8, number: u64) -> Contact {
    let connection = ConnectionSecret::from_seed([9; 32]).public();
    Contact::sign(
        &DeviceSecret::from_seed([device; 32]),
        connection,
        vec![],
        number,
    )
    .unwrap()
}

fn card(person: u8, number: u64) -> PersonCard {
    let person = PersonSecret::from_seed([person; 32]);
    PersonCard::sign(&person, Name::new("Ana").unwrap(), number)
}

/// Whatever [`Tx`] can tell about the tasks 1 to 4 and the records.
type Content = (
    Vec<Option<Row>>,
    Vec<Option<Key>>,
    Option<Meta>,
    Vec<OutboxEntry>,
    Vec<LogEntry>,
    BTreeMap<DeviceKey, u64>,
    BTreeMap<PersonKey, Role>,
    BTreeMap<DeviceKey, DeviceRecord>,
    BTreeMap<u64, EpochRecord>,
    BTreeMap<Hash, InviteRecord>,
    ForOthers,
);

/// What waits for other devices, and where they are.
type ForOthers = (
    BTreeMap<SpaceTag, EpochKey>,
    BTreeMap<DeviceKey, RemovedNotice>,
    BTreeMap<DeviceKey, ConnectionKey>,
    BTreeMap<DeviceKey, Contact>,
    BTreeMap<PersonKey, PersonCard>,
    BTreeMap<(DeviceKey, u64), Option<Envelope>>,
    Option<MailRecord>,
);

fn content(tx: &dyn Tx) -> Result<Content> {
    let owner = |title| tx.unique_owner(IndexNo(0), &[Value::UInt64(SPACE), text(title)]);
    Ok((
        (1..=4)
            .map(|id| tx.get(TASKS, &task_key(id)))
            .collect::<Result<_>>()?,
        ["a", "b", "c"]
            .into_iter()
            .map(owner)
            .collect::<Result<_>>()?,
        tx.meta()?,
        tx.outbox()?,
        tx.log(0, Limit::NONE)?,
        tx.seen()?,
        tx.members()?,
        tx.devices()?,
        tx.epochs()?,
        tx.invites()?,
        (
            tx.new_keys()?,
            tx.removals()?,
            tx.removed_keys()?,
            tx.contacts()?,
            tx.cards()?,
            (tx.carried()?.into_iter())
                .map(|((author, number), about)| {
                    let envelope = tx.carried_envelope(author, number)?;
                    let kept = envelope.as_ref().unwrap();
                    assert_eq!(about.last, kept.last_number());
                    assert_eq!(about.bytes, kept.encoded_len() as u64);
                    Ok(((author, number), envelope))
                })
                .collect::<Result<_>>()?,
            tx.mail()?,
        ),
    ))
}

/// Run a test with both databases.
fn both(test: impl Fn(&mut dyn Tx)) {
    let schema = schema();
    test(&mut MemTx::new(&schema));
    let dir = TempDir::new();
    test(&mut open(&dir).space(SPACE));
}

#[test]
fn rows_and_records_are_written_together() {
    both(|tx| {
        let (rows, records) = start();
        tx.write(&rows, &records).unwrap();
        // Two rows exchange their unique value, and everything else changes as well.
        let swap = [row(1, Some("a"), Some("b")), row(2, Some("b"), Some("a"))];
        let applied = OutboxState::Applied(swap.to_vec());
        let person = PersonSecret::from_seed([1; 32]);
        let dev = DeviceSecret::from_seed([2; 32]);
        let cert = DeviceCert::for_device(&person, &dev);
        let epoch_key = EpochKey::from_bytes([0x33; 32]);
        let next = Records {
            meta: Some(meta(4)),
            outbox: BTreeMap::from([
                (1, OutboxWrite::Remove),
                (2, OutboxWrite::SetState(applied.clone())),
                (3, OutboxWrite::Add(payload(3), OutboxState::Blocked)),
            ]),
            log: vec![entry(3)],
            seen: BTreeMap::from([(dev_key(3), 13), (dev_key(5), 0)]),
            new_keys: BTreeMap::from([(new_key(2).0, None)]),
            removals: BTreeMap::from([(dev.public(), notice(4))]),
            contacts: BTreeMap::from([
                (contact(2, 1).device(), None),
                (contact(3, 2).device(), Some(contact(3, 2))),
            ]),
            cards: BTreeMap::from([
                (card(2, 1).person, None),
                (card(3, 2).person, Some(card(3, 2))),
            ]),
            carried: BTreeMap::from([
                ((dev.public(), 1), None),
                ((dev.public(), 3), Some(envelope(3, 4))),
                ((dev_key(9), 7), Some(envelope(7, 1))),
            ]),
            mail: Some(Some(left_mail())),
            ..Records::default()
        };
        tx.write(&swap, &next).unwrap();
        let outbox = |number, state| OutboxEntry {
            number,
            payload: payload(number),
            state,
        };
        let expected = (
            vec![Some(task(1, "b", 0)), Some(task(2, "a", 0)), None, None],
            vec![Some(task_key(2)), Some(task_key(1)), None],
            Some(meta(4)),
            vec![outbox(2, applied), outbox(3, OutboxState::Blocked)],
            vec![entry(1), entry(2), entry(3)],
            BTreeMap::from([(dev_key(3), 13), (dev_key(4), 1), (dev_key(5), 0)]),
            BTreeMap::from([(person.public(), Role::Owner)]),
            BTreeMap::from([(dev.public(), DeviceRecord::from_cert(cert))]),
            BTreeMap::from([(
                1,
                EpochRecord {
                    epoch: 1,
                    space_tag: space_tag(&epoch_key, SPACE),
                    key: epoch_key,
                },
            )]),
            BTreeMap::from([(
                Hash([9; 32]),
                InviteRecord {
                    secret_hash: Hash([9; 32]),
                    role: Some(Role::Writer),
                    expires: u64::MAX - 1,
                    used_by: Some(dev_key(6)),
                },
            )]),
            (
                BTreeMap::from([new_key(3)]),
                BTreeMap::from([(dev.public(), notice(4))]),
                BTreeMap::from([(dev.public(), contact(2, 1).cert.connection)]),
                BTreeMap::from([(contact(3, 2).device(), contact(3, 2))]),
                BTreeMap::from([(card(3, 2).person, card(3, 2))]),
                BTreeMap::from([
                    ((dev.public(), 3), Some(envelope(3, 4))),
                    ((dev_key(9), 7), Some(envelope(7, 1))),
                ]),
                Some(left_mail()),
            ),
        );
        assert_eq!(content(tx).unwrap(), expected);
        assert_eq!(tx.log(2, Limit::count(1)).unwrap(), [entry(2)]);
        assert_eq!(tx.log(4, Limit::count(9)).unwrap(), []);
        assert_eq!(tx.log(1, Limit::count(0)).unwrap(), []);
        // The first one always comes. The proofs count as well.
        let one = entry(1).payload.encoded_len() + 64;
        for (bytes, count) in [(0, 1), (2 * one - 1, 1), (2 * one, 2)] {
            let limit = Limit { count: 9, bytes };
            assert_eq!(tx.log(1, limit).unwrap().len(), count, "{bytes}");
        }

        // Whatever is not mentioned stays.
        tx.write(&[], &Records::default()).unwrap();
        assert_eq!(content(tx).unwrap(), expected);
    });
}

#[test]
fn a_write_that_does_not_fit_is_a_mistake_and_changes_nothing() {
    both(|tx| {
        let (rows, records) = start();
        tx.write(&rows, &records).unwrap();
        let before = content(tx).unwrap();
        let good = [row(3, None, Some("c"))];
        for rows in [
            vec![row(1, Some("x"), Some("c"))],
            vec![row(1, None, Some("c"))],
            vec![row(3, Some("c"), None)],
            vec![row(3, None, Some("a"))],
            vec![row(1, Some("a"), Some("b"))],
            vec![row(3, None, Some("c")), row(4, None, Some("c"))],
        ] {
            let result = tx.write(&rows, &records_for_next());
            assert!(matches!(result, Err(Error::Bug(_))), "{rows:?}: {result:?}");
            assert_eq!(content(tx).unwrap(), before);
        }
        let outbox = |number, write| Records {
            outbox: BTreeMap::from([(number, write)]),
            ..records_for_next()
        };
        let log = |entries: &[u64]| Records {
            log: entries.iter().copied().map(entry).collect(),
            ..records_for_next()
        };
        for records in [
            outbox(1, OutboxWrite::Add(payload(1), OutboxState::Blocked)),
            outbox(3, OutboxWrite::Remove),
            outbox(3, OutboxWrite::SetState(OutboxState::Blocked)),
            log(&[2]),
            log(&[3, 3]),
        ] {
            let result = tx.write(&good, &records);
            assert!(matches!(result, Err(Error::Bug(_))), "{records:?}");
            assert_eq!(content(tx).unwrap(), before);
        }
        tx.write(&good, &records_for_next()).unwrap();
    });
}

fn records_for_next() -> Records {
    Records {
        meta: Some(meta(9)),
        ..Records::default()
    }
}

#[test]
fn spaces_have_records_of_their_own_and_everything_survives_closing() {
    let dir = TempDir::new();
    let (rows, records) = start();
    let before = {
        let store = open(&dir);
        store.space(SPACE).write(&rows, &records).unwrap();
        // The neighbours on both sides would show a wrong end when reading by space.
        for space in [SPACE - 1, SPACE + 1] {
            let other = store.space(space);
            assert_eq!(other.meta().unwrap(), None);
            assert_eq!(other.outbox().unwrap(), []);
            assert_eq!(other.log(0, Limit::count(9)).unwrap(), []);
            assert_eq!(other.seen().unwrap(), BTreeMap::new());
            drop(other);
            let empty = Records {
                meta: Some(meta(space)),
                log: vec![entry(1)],
                ..Records::default()
            };
            store.space(space).write(&[], &empty).unwrap();
        }
        content(&store.space(SPACE)).unwrap()
    };
    let store = open(&dir);
    assert_eq!(content(&store.space(SPACE)).unwrap(), before);
    assert_eq!(
        store.space(SPACE + 1).log(0, Limit::count(9)).unwrap(),
        [entry(1)]
    );
}

/// Reads, applies a change and writes, as the store will.
fn cycle(tx: &mut FdbTx<'_>, schema: &Schema) -> Result<()> {
    let steps = vec![delete(1), insert(3, "a"), update(2, &[(TITLE, text("c"))])];
    let next_number = tx.meta()?.expect("the space exists").next_number;
    let last = tx.outbox()?.pop().expect("a change in the outbox").number;
    let mut rows = Rows::new(schema, &*tx);
    let change = Change::new(schema, steps).unwrap();
    let Outcome::Applied(effect) = apply_change(&mut rows, &change)? else {
        panic!("the change applies");
    };
    let difference = rows.difference();
    let records = Records {
        meta: Some(meta(next_number + 1)),
        outbox: BTreeMap::from([
            (last, OutboxWrite::Remove),
            (1, OutboxWrite::SetState(OutboxState::Blocked)),
            (
                next_number,
                OutboxWrite::Add(LogPayload::Data(change), OutboxState::Applied(effect)),
            ),
        ]),
        log: vec![entry(3)],
        seen: BTreeMap::from([(dev_key(3), 13), (dev_key(9), 1)]),
        ..Records::default()
    };
    tx.write(&difference, &records)
}

#[test]
fn a_problem_at_any_call_leaves_nothing_behind() {
    let dir = TempDir::new();
    let store = open(&dir);
    let (rows, records) = start();
    store.space(SPACE).write(&rows, &records).unwrap();
    let before = content(&store.space(SPACE)).unwrap();
    let mut failures = 0;
    let mut tx = store.space(SPACE);
    loop {
        let calls = Cell::new(0);
        tx.set_hook(Some(Box::new(move |point| {
            calls.set(calls.get() + 1);
            if calls.get() > failures && point != Point::Committed {
                return Err(Error::Device("simulated".into()));
            }
            Ok(())
        })));
        let result = cycle(&mut tx, store.schema());
        tx.set_hook(None);
        if result.is_ok() {
            break;
        }
        assert_eq!(result, Err(Error::Device("simulated".into())));
        // For the same object and for others.
        assert_eq!(content(&store.space(SPACE)).unwrap(), before);
        failures += 1;
    }
    // Reading, one call per table, four kinds of records, and committing.
    assert!(failures > 20, "only {failures} calls");
    assert_ne!(content(&store.space(SPACE)).unwrap(), before);
}

/// Many rows, some of which pass their unique titles around: 1 to 2, 2 to a new row, that of a deleted
/// row to 1, and that of a row that has none afterwards to 5.
fn large_change() -> (Vec<RowChange>, Vec<RowChange>) {
    let before = [(1, "a"), (2, "b"), (3, "c"), (5, "e"), (6, "f")];
    let after = [(1, "c"), (2, "a"), (4, "b"), (5, "f"), (6, "")];
    let title = |id: u64| format!("{id}");
    let many = 10..40;
    let start = (before.iter().map(|&(id, title)| row(id, None, Some(title))))
        .chain(many.clone().map(|id| row(id, None, Some(&title(id)))));
    let title_of = |rows: &[(u64, &'static str)], id| {
        (rows.iter().find(|row| row.0 == id)).map(|&(_, title)| title)
    };
    let passed = (1..=6).map(|id| {
        let mut passed = row(id, title_of(&before, id), title_of(&after, id));
        if let Some(new) = passed.new.as_mut().filter(|new| new[2] == text("")) {
            new[2] = Value::Null;
        }
        passed
    });
    let voted = many.map(|id| RowChange {
        new: Some(task(id, &title(id), 1)),
        ..row(id, Some(&title(id)), None)
    });
    (start.collect(), passed.chain(voted).collect())
}

/// In every size of the portions, the result is the same. fdb would refuse a title that another row
/// still has.
#[test]
fn a_change_can_be_written_in_portions() {
    let (start, change) = large_change();
    for bytes in [1, 200, 1_000, 1 << 20] {
        let dir = TempDir::new();
        let store = open(&dir).with_portions(bytes);
        let mut tx = store.space(SPACE);
        tx.write(&start, &Records::default()).unwrap();
        let writes = Cell::new(0);
        tx.set_hook(Some(Box::new(|point| {
            writes.set(writes.get() + u64::from(point == Point::Write));
            Ok(())
        })));
        tx.write(&change, &Records::default()).unwrap();
        drop(tx);
        match bytes {
            // The deleted row, the five with other titles, and each of the others.
            1 => assert_eq!(writes.get(), 32),
            200 | 1_000 => assert!((3..32).contains(&writes.get()), "{writes:?}"),
            _ => assert_eq!(writes.get(), 1),
        }
        let rows = store.space(SPACE).all_rows().unwrap();
        let expected = change.iter().filter_map(|change| {
            let new = change.new.clone()?;
            Some((change.key.clone(), new))
        });
        assert_eq!(rows[&TASKS], expected.collect(), "{bytes}");
    }
}

#[test]
fn a_transaction_can_be_stopped_until_its_commit() {
    let (start, change) = large_change();
    let dir = TempDir::new();
    let store = open(&dir).with_portions(1);
    let records = Records::default();
    store.space(SPACE).write(&start, &records).unwrap();
    let before = store.space(SPACE).all_rows().unwrap();
    for (point, last) in [(Point::Write, 1), (Point::Write, 20), (Point::Commit, 1)] {
        let mut tx = store.space(SPACE);
        let (token, reached) = (CancelToken::new(), Cell::new(0));
        tx.set_stop(Some(token.clone()));
        let hook_token = token.clone();
        tx.set_hook(Some(Box::new(move |at| {
            reached.set(reached.get() + u64::from(at == point));
            if reached.get() == last {
                hook_token.cancel();
            }
            Ok(())
        })));
        let written = tx.write(&change, &records);
        if point == Point::Commit {
            // Too late to look at it again.
            assert_eq!(written, Ok(()));
            assert_ne!(store.space(SPACE).all_rows().unwrap(), before);
            continue;
        }
        assert_eq!(written, Err(Error::Stopped));
        assert_eq!(tx.write(&change, &records), Err(Error::Stopped));
        assert_eq!(store.space(SPACE).all_rows().unwrap(), before);
    }
}

fn sql(store: &FdbStore, sql: &str) -> fdb::Result<()> {
    SqlSession::new(Arc::clone(store.db()))
        .execute(sql)
        .map(|_| ())
}

fn votes(votes: i64) -> RowChange {
    RowChange {
        new: Some(task(3, "c", votes)),
        ..row(3, None, None)
    }
}

#[test]
fn a_failing_view_on_disk_is_a_problem_of_this_device() {
    let dir = TempDir::new();
    let store = open(&dir);
    let (rows, records) = start();
    store.space(SPACE).write(&rows, &records).unwrap();
    let before = content(&store.space(SPACE)).unwrap();
    sql(
        &store,
        "CREATE MATERIALIZED VIEW ratio REFRESH SYNC AS SELECT id, 10 / (votes - 5) AS r FROM tasks",
    )
    .unwrap();
    let mut tx = store.space(SPACE);
    for _ in 0..2 {
        let result = tx.write(&[votes(5)], &records_for_next());
        assert!(matches!(result, Err(Error::Device(_))), "{result:?}");
        assert_eq!(content(&store.space(SPACE)).unwrap(), before);
    }
    sql(&store, "DROP MATERIALIZED VIEW ratio").unwrap();
    tx.write(&[votes(5)], &records_for_next()).unwrap();
    assert_eq!(tx.get(TASKS, &task_key(3)).unwrap(), Some(task(3, "c", 5)));
}

#[test]
fn a_failing_view_in_memory_is_given_up() {
    let dir = TempDir::new();
    let store = open(&dir);
    sql(
        &store,
        "CREATE MATERIALIZED VIEW ratio REFRESH SYNC IN MEMORY AS
         SELECT id, 10 / (votes - 5) AS r FROM tasks",
    )
    .unwrap();
    let evicted = || store.db().view_memory_stats("ratio").unwrap().evicted_at;
    let mut tx = store.space(SPACE);
    let (rows, records) = start();
    tx.write(&rows, &records).unwrap();
    assert_eq!(evicted(), None);
    tx.write(&[votes(5)], &records_for_next()).unwrap();
    assert!(evicted().is_some());
    assert_eq!(tx.get(TASKS, &task_key(3)).unwrap(), Some(task(3, "c", 5)));
}

#[test]
fn a_full_database_is_a_problem_of_this_device() {
    let dir = TempDir::new();
    let config = DbConfig {
        max_database_bytes: Some(512 * 32 * 1024),
        ..config()
    };
    let store = FdbStore::open_unsynced(database(&dir.0, config), schema()).unwrap();
    let mut tx = store.space(SPACE);
    let mut long = task(0, "", 0);
    long[usize::from(NOTE.0)] = text(&"x".repeat(1_000_000));
    let mut written: Vec<RowChange> = Vec::new();
    let error = loop {
        let id = written.len() as u64;
        long[1] = Value::UInt64(id);
        long[usize::from(TITLE.0)] = text(&id.to_string());
        let change = RowChange {
            new: Some(long.clone()),
            ..row(id, None, None)
        };
        match tx.write(std::slice::from_ref(&change), &records_for_next()) {
            Ok(()) => written.push(change),
            Err(error) => break error,
        }
        assert!(written.len() < 100, "the limit has no effect");
    };
    assert!(matches!(error, Error::Full(_)), "{error}");
    let rows = tx.all_rows().unwrap();
    assert_eq!(rows[&TASKS].len(), written.len());
    // Removing something is still possible.
    let last = written.pop().unwrap();
    let removed = RowChange {
        old: last.new,
        new: None,
        ..last
    };
    tx.write(&[removed], &Records::default()).unwrap();
}

#[test]
fn another_transaction_on_the_same_row_is_a_problem_of_this_device() {
    let dir = TempDir::new();
    let store = open(&dir);
    let (rows, records) = start();
    let mut tx = store.space(SPACE);
    tx.write(&rows, &records).unwrap();
    let swap = [row(1, Some("a"), Some("c"))];

    let mut other = store.db().begin_owned_txn();
    let table = store.db().table_id("tasks").unwrap();
    let index = store.db().index_by_name("tasks_key").unwrap().index_id;
    let key = [fdb::Value::UInt64(SPACE), fdb::Value::UInt64(1)];
    let id = other.index_get(index, &key).unwrap()[0];
    let three = (usize::from(VOTES.0), fdb::Value::Int64(3));
    other.update(table, id, &[three]).unwrap();
    let result = tx.write(&swap, &Records::default());
    assert!(matches!(result, Err(Error::Device(_))), "{result:?}");

    // Also if it commits after we have read.
    assert_eq!(tx.get(TASKS, &task_key(1)).unwrap(), Some(task(1, "a", 0)));
    other.commit().unwrap();
    let result = tx.write(&swap, &Records::default());
    assert!(matches!(result, Err(Error::Device(_))), "{result:?}");
    assert_eq!(tx.get(TASKS, &task_key(1)).unwrap(), Some(task(1, "a", 3)));
}

#[test]
fn old_versions_of_a_row_are_not_found() {
    let dir = TempDir::new();
    let store = open(&dir);
    let (rows, records) = start();
    let mut tx = store.space(SPACE);
    tx.write(&rows, &records).unwrap();
    // Somebody still reads the old versions, so fdb must keep them.
    let reader = store.space(SPACE);
    let before = content(&reader).unwrap();
    let next = [row(1, Some("a"), Some("c")), row(2, Some("b"), None)];
    tx.write(&next, &Records::default()).unwrap();
    let owner = |title| {
        tx.unique_owner(IndexNo(0), &[Value::UInt64(SPACE), text(title)])
            .unwrap()
    };
    assert_eq!(owner("a"), None);
    assert_eq!(owner("b"), None);
    assert_eq!(owner("c"), Some(task_key(1)));
    assert_eq!(tx.get(TASKS, &task_key(2)).unwrap(), None);
    assert_eq!(content(&reader).unwrap(), before);

    // Changed in place, unlike by `apply_zset`. The index still leads from "c" to the same row.
    let mut other = store.db().begin_owned_txn();
    let table = store.db().table_id("tasks").unwrap();
    let index = store.db().index_by_name("tasks_title").unwrap().index_id;
    let c = [fdb::Value::UInt64(SPACE), fdb::Value::VarChar("c".into())];
    let found = |txn: &fdb::OwnedTransaction| {
        let ids = txn.index_get(index, &c).unwrap();
        ids.into_iter()
            .find(|&id| txn.get(table, id).unwrap().is_some())
    };
    let id = found(&other).unwrap();
    let title = (usize::from(TITLE.0), fdb::Value::VarChar("d".into()));
    other.update(table, id, &[title]).unwrap();
    other.commit().unwrap();
    let after = store.space(SPACE);
    assert_eq!(found(&store.db().begin_owned_txn()), Some(id));
    let owner = |title| after.unique_owner(IndexNo(0), &[Value::UInt64(SPACE), text(title)]);
    assert_eq!(owner("c").unwrap(), None);
    assert_eq!(owner("d").unwrap(), Some(task_key(1)));
}

#[test]
fn tables_with_other_unique_indexes_are_refused() {
    let dir = TempDir::new();
    let store = open(&dir);
    // Apps add ordinary indexes, also while a space is in use.
    let mut tx = store.space(SPACE);
    tx.write(&[row(1, None, Some("a"))], &Records::default())
        .unwrap();
    sql(&store, "CREATE INDEX by_votes ON tasks (votes)").unwrap();
    tx.write(&[row(2, None, Some("b"))], &Records::default())
        .unwrap();
    drop(tx);
    let again =
        |store: &FdbStore| FdbStore::open_unsynced(Arc::clone(store.db()), schema()).map(|_| ());
    again(&store).unwrap();
    sql(&store, "CREATE UNIQUE INDEX only_once ON tasks (id)").unwrap();
    assert!(matches!(again(&store), Err(Error::Bug(_))));
    // Also if it is created while the store is open, and whatever the row contains.
    let third = [row(3, None, Some("c"))];
    let mut tx = store.space(SPACE);
    let result = tx.write(&third, &Records::default());
    assert!(matches!(result, Err(Error::Device(_))), "{result:?}");
    sql(&store, "DROP INDEX only_once").unwrap();
    tx.write(&third, &Records::default()).unwrap();
    drop(tx);
    again(&store).unwrap();
    sql(&store, "ALTER TABLE tasks ADD COLUMN more BIGINT").unwrap();
    assert!(matches!(again(&store), Err(Error::Bug(_))));
}

/// A table `(space, id, value)` with one unique column for each type.
fn one_table_per_type() -> Schema {
    use ColumnType::{Bool, Bytes, Float32, Float64, Int32, Int64, Text, Timestamp, UInt64};

    let types = [
        ("bool", Bool),
        ("int32", Int32),
        ("int64", Int64),
        ("uint64", UInt64),
        ("float32", Float32),
        ("float64", Float64),
        ("timestamp", Timestamp),
        ("text", Text { max_bytes: 8 }),
        ("bytes", Bytes { max_bytes: 8 }),
    ];
    let column = |name: &str, ty, nullable| Column {
        name: name.into(),
        ty,
        nullable,
        indexable: true,
    };
    let tables = types.map(|(name, ty)| Table {
        name: format!("t_{name}"),
        columns: vec![
            column("space", UInt64, false),
            column("id", UInt64, false),
            column("value", ty, true),
        ],
        key: vec![ColumnNo(0), ColumnNo(1)],
    });
    let unique = (0..).zip(&tables).map(|(no, table)| UniqueIndex {
        name: format!("{}_value", table.name),
        table: TableNo(no),
        columns: vec![ColumnNo(0), ColumnNo(2)],
    });
    let unique = unique.collect();
    Schema::new(tables.into(), unique).unwrap()
}

/// If fdb saw two values as equal that we see as different, it would refuse a change that applies
/// everywhere else.
#[test]
fn fdb_and_we_agree_which_values_are_equal() {
    let bytes = |bytes: &[u8]| Value::Bytes(bytes.into());
    let nan = |bits| Value::Float64(f64::from_bits(bits));
    let nan32 = |bits| Value::Float32(f32::from_bits(bits));
    let values: Vec<Vec<Value>> = vec![
        vec![Value::Bool(false), Value::Bool(true)],
        [i32::MIN, -1, 0, 1, i32::MAX].map(Value::Int32).into(),
        [i64::MIN, -1, 0, 1, i64::MAX].map(Value::Int64).into(),
        [0, 1, u64::MAX].map(Value::UInt64).into(),
        vec![
            Value::Float32(0.0),
            Value::Float32(-0.0),
            Value::Float32(f32::INFINITY),
            Value::Float32(f32::from_bits(1)),
            nan32(0x7fc0_0000),
            nan32(0x7fc0_0001),
            nan32(0xffc0_0000),
        ],
        vec![
            Value::Float64(0.0),
            Value::Float64(-0.0),
            Value::Float64(f64::NEG_INFINITY),
            Value::Float64(f64::from_bits(1)),
            nan(0x7ff8_0000_0000_0000),
            nan(0x7ff8_0000_0000_0001),
            nan(0xfff8_0000_0000_0000),
            nan(0x7ff0_0000_0000_0001),
        ],
        [i64::MIN, -1, 0, i64::MAX].map(Value::Timestamp).into(),
        // The last two look the same, but have different characters.
        [
            "", "\0", "a", "a\0", "a\0\0", "a\0b", "A", "a ", "é", "e\u{301}",
        ]
        .map(text)
        .into(),
        [
            &b""[..],
            b"\0",
            b"\0\0",
            b"\x01",
            b"\xff",
            b"\xff\0",
            b"\0\xff",
        ]
        .map(bytes)
        .into(),
    ];
    let schema = one_table_per_type();
    assert_eq!(schema.tables().count(), values.len());
    let dir = TempDir::new();
    let store = FdbStore::open_unsynced(database(&dir.0, config()), schema.clone()).unwrap();
    // Each pair gets a space, so that it has nothing to do with the others.
    let mut space = 0;
    for (no, mut values) in (0..).zip(values) {
        values.push(Value::Null);
        for a in &values {
            for b in &values {
                space += 1;
                let row = |id, value: &Value| {
                    let key = vec![Value::UInt64(space), Value::UInt64(id)];
                    RowChange {
                        table: TableNo(no),
                        key: Key(key.clone()),
                        old: None,
                        new: Some([key, vec![value.clone()]].concat()),
                    }
                };
                let check = |tx: &mut dyn Tx| {
                    tx.write(&[row(1, a)], &Records::default()).unwrap();
                    let stored = tx.get(TableNo(no), &row(1, a).key).unwrap();
                    assert_eq!(stored, row(1, a).new, "changed by storing it");
                    let owner = (*b != Value::Null).then(|| {
                        tx.unique_owner(IndexNo(no), &[Value::UInt64(space), b.clone()])
                            .unwrap()
                    });
                    let second = tx.write(&[row(2, b)], &Records::default());
                    if let Err(Error::Device(text) | Error::Unknown(text)) = &second {
                        panic!("{text}");
                    }
                    (owner, second.is_ok())
                };
                let ours = check(&mut MemTx::new(&schema));
                assert_eq!(check(&mut store.space(space)), ours, "{a:?} and {b:?}");
                assert_eq!(ours.1, a != b || *a == Value::Null);
            }
        }
    }
}

/// One table whose key and indexed text are as long as a schema allows, and all of it zero bytes,
/// which take the most room.
#[test]
fn the_longest_key_of_a_schema_fits() {
    let with_text = |max_bytes| {
        let column = |name: &str, ty| Column {
            name: name.into(),
            ty,
            nullable: false,
            indexable: true,
        };
        let table = Table {
            name: "long".into(),
            columns: vec![
                column("space", ColumnType::UInt64),
                column("value", ColumnType::Text { max_bytes }),
            ],
            key: vec![ColumnNo(0), ColumnNo(1)],
        };
        Schema::new(vec![table], vec![])
    };
    let longest = (1..MAX_INDEX_ENTRY_BYTES as u32)
        .take_while(|&len| with_text(len).is_ok())
        .last()
        .unwrap();
    let schema = with_text(longest).unwrap();
    for page_size in [8, 16, 32, 64].map(|kib| kib * 1024) {
        let dir = TempDir::new();
        let config = DbConfig {
            page_size,
            ..config()
        };
        let store = FdbStore::open_unsynced(database(&dir.0, config), schema.clone());
        let Ok(store) = store else {
            assert_eq!(page_size, 8 * 1024);
            continue;
        };
        assert_ne!(page_size, 8 * 1024, "it cannot keep the longest keys");
        let key = Key(vec![Value::UInt64(1), text(&"\0".repeat(longest as usize))]);
        let change = RowChange {
            table: TableNo(0),
            key: key.clone(),
            old: None,
            new: Some(key.0.clone()),
        };
        let mut tx = store.space(1);
        tx.write(&[change], &Records::default()).unwrap();
        assert_eq!(tx.get(TableNo(0), &key).unwrap(), Some(key.0));
    }
}

/// A power failure could take back what others already have.
#[test]
fn a_database_that_does_not_sync_its_commits_is_refused() {
    let dir = TempDir::new();
    let unsynced = FdbStore::open(database(&dir.0, config()), schema());
    assert!(matches!(unsynced.map(|_| ()), Err(Error::Bug(_))));
    let dir = TempDir::new();
    FdbStore::open(database(&dir.0, DbConfig::default()), schema()).unwrap();
}

/// Apps on this device can get an index at any time, also between looking up a table and writing.
#[test]
fn an_index_that_appears_while_writing_is_no_problem() {
    let dir = TempDir::new();
    let store = open(&dir);
    let left = std::cell::Cell::new(3);
    let mut tx = store.space(SPACE);
    tx.set_hook(Some(Box::new(|point| {
        if point == Point::Write && left.get() > 0 {
            left.set(left.get() - 1);
            let table = store.db().table_id("tasks")?;
            let name = format!("other_{}", left.get());
            store.db().create_index(name, table, vec![2], false)?;
        }
        Ok(())
    })));
    let (rows, records) = start();
    tx.write(&rows, &records).unwrap();
    drop(tx);
    assert_eq!(left.get(), 0);
    let tx = store.space(SPACE);
    assert_eq!(tx.get(TASKS, &task_key(1)).unwrap(), rows[0].new);
    assert_eq!(tx.get(TASKS, &task_key(2)).unwrap(), rows[1].new);
}
