//! How long synchronization takes, with real databases and commits that are safely on disk.
//!
//! ```text
//! cargo run --release -p frt-sim --example times -- crypto|receive|absent|absent-single|offline|five-rows|bytes|large|long-rows|join [ROWS] [CACHE_MIB,...]
//! ```
//!
//! Only `receive` uses more than one size of the cache.
//!
//! The numbers say something only on an idle computer. The databases are in `TMPDIR`, so that must
//! not be in memory.

use std::collections::{BTreeMap, VecDeque};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use frt_sync::apply::Outcome;
use frt_sync::change::{Change, Op, Step};
use frt_sync::crypto::{
    ConnectionSecret, DOMAIN_ENVELOPE, DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret,
    aead_open, aead_seal, hpke_seal, space_tag,
};
use frt_sync::envelope::{Envelope, EpochKeyPackage, OrderBatch, OrderedItem, WrappedKey};
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::governance::{DeviceRecord, LogPayload, Role};
use frt_sync::hash::{LtHash16, after_entry};
use frt_sync::identity::{DeviceCert, JoinRequest, SpaceDatabase};
use frt_sync::join::{
    JoinHooks, NewInvitation, create_invitation, join_from_donor, redeem_invitation,
};
use frt_sync::limits::FloodConfig;
use frt_sync::message::{Changes, Entries, Have, KeyWrap, Message, WireMessage};
use frt_sync::ordered::Member;
use frt_sync::schema::{ColumnNo, ColumnType, MAX_CHANGE_ROW_BYTES, Schema};
use frt_sync::tx::{Limit, Records, Tx};
use frt_sync::tx_fdb::{FdbStore, row_from_fdb};
use frt_sync::value::{Key, Value};

use fdb::exec::batch::rows_to_record_batch;
use fdb::{ExecBatch, IngestDelta, SqlSession};

#[path = "../src/crash_copy.rs"]
mod crash_copy;
mod measure;
#[path = "../src/tables.rs"]
#[allow(dead_code)]
mod tables;

use measure::{Result, TempDir, open, part, size, sync_disk};
use tables::{TASK_TITLE, TASKS};

const SPACE: u64 = 1;
const VOTES: ColumnNo = ColumnNo(5);
const NOTE: ColumnNo = ColumnNo(6);
/// So many rows are in the live view, spread evenly over the table. Only these are changed.
const LIVE: u64 = 100_000;

struct Keys {
    home: DeviceKey,
    home_secret: DeviceSecret,
    device: DeviceKey,
    device_secret: DeviceSecret,
    other: DeviceKey,
    other_secret: DeviceSecret,
    members: BTreeMap<PersonKey, Role>,
    devices: Vec<DeviceRecord>,
    epoch_key: EpochKey,
}

fn keys() -> &'static Keys {
    static KEYS: OnceLock<Keys> = OnceLock::new();
    KEYS.get_or_init(|| {
        let people = [
            PersonSecret::from_seed([1; 32]),
            PersonSecret::from_seed([2; 32]),
            PersonSecret::from_seed([3; 32]),
        ];
        let devs = [
            DeviceSecret::from_seed([11; 32]),
            DeviceSecret::from_seed([12; 32]),
            DeviceSecret::from_seed([13; 32]),
        ];
        let members = BTreeMap::from([
            (people[0].public(), Role::Owner),
            (people[1].public(), Role::Writer),
            (people[2].public(), Role::Writer),
        ]);
        let devices = people
            .iter()
            .zip(&devs)
            .map(|(p, d)| DeviceRecord::from_cert(DeviceCert::for_device(p, d)))
            .collect();
        let [home_secret, device_secret, other_secret] = devs;
        Keys {
            home: home_secret.public(),
            home_secret,
            device: device_secret.public(),
            device_secret,
            other: other_secret.public(),
            other_secret,
            members,
            devices,
            epoch_key: EpochKey::from_bytes([0x55; 32]),
        }
    })
}

fn secret_for(id: DeviceKey) -> DeviceSecret {
    let k = keys();
    if id == k.home {
        k.home_secret.clone()
    } else if id == k.device {
        k.device_secret.clone()
    } else {
        k.other_secret.clone()
    }
}

fn bench_flood_config() -> FloodConfig {
    FloodConfig {
        messages_per_sec: u32::MAX / 2,
        message_burst: u32::MAX / 2,
        envelopes_per_sec: u32::MAX / 2,
        envelope_burst: u32::MAX / 2,
        bytes_per_sec: u64::MAX / 2,
        byte_burst: u64::MAX / 2,
        answer_bytes_per_sec: u64::MAX / 2,
        answer_burst: u64::MAX / 2,
        max_changes_per_round: 500,
    }
}

/// Messages as bytes, with the device that each is for.
type Encoded = Vec<(DeviceKey, Vec<u8>)>;

struct Setup {
    schema: Schema,
    rows: u64,
    /// The first one, except in [`receive`].
    caches_mib: Vec<usize>,
}

struct Device<'a> {
    store: FdbStore,
    setup: &'a Setup,
    id: DeviceKey,
    dir: TempDir,
}

impl<'a> Device<'a> {
    /// A device whose rows exist already, with one live view.
    fn new(setup: &'a Setup, id: DeviceKey, sync: bool) -> Result<Self> {
        let name = format!("dev_{:02x}{:02x}", id.0[0], id.0[1]);
        let dir = setup.load(&name)?;
        Self::open(setup, id, dir, setup.caches_mib[0], sync)
    }

    fn open(
        setup: &'a Setup,
        id: DeviceKey,
        dir: TempDir,
        cache_mib: usize,
        sync: bool,
    ) -> Result<Self> {
        let db = open(&dir.0, cache_mib, sync)?;
        let store = FdbStore::open_unsynced(Arc::clone(&db), setup.schema.clone())?;
        SqlSession::new(Arc::clone(&db)).execute(
            "CREATE MATERIALIZED VIEW live REFRESH SYNC IN MEMORY AS \
             SELECT space, id, title, votes FROM tasks WHERE done = false",
        )?;
        if sync {
            sync_disk()?;
        }
        let device = Self {
            store,
            setup,
            id,
            dir,
        };
        let k = keys();
        device.member().create_with_roster(
            &mut device.store.space(SPACE),
            k.home,
            k.members.clone(),
            k.devices.clone(),
            k.epoch_key.clone(),
        )?;
        Ok(device)
    }

    fn member(&self) -> Member<'a> {
        Member {
            schema: &self.setup.schema,
            space: SPACE,
            device: self.id,
        }
    }

    fn local(&self, change: &Change) -> Result<Duration> {
        let begin = Instant::now();
        let outcome = (self.member()).local(&mut self.store.space(SPACE), change)?;
        let time = begin.elapsed();
        match outcome {
            Outcome::Applied(_) => Ok(time),
            Outcome::DoesNotApply(reason) => Err(format!("refused: {reason:?}").into()),
        }
    }

    /// From the bytes of a signed wire message to those of the answers.
    fn handle(&self, session: &mut Session, message: &[u8]) -> Result<(Duration, Encoded)> {
        let begin = Instant::now();
        let wire = WireMessage::decode(message)?;
        let answers = session.handle(&mut self.store.space(SPACE), &wire)?;
        let answers = encoded(answers);
        Ok((begin.elapsed(), answers))
    }

    /// A home-signed `Entries` wire message carrying `changes` authored by `keys().other`.
    fn entries(&self, changes: Vec<Change>) -> Result<Vec<u8>> {
        let k = keys();
        let tx = self.store.space(SPACE);
        let meta = tx.meta()?.ok_or("no space")?;
        let seen = tx.seen()?.get(&k.other).copied().unwrap_or(0);
        let first_dev = seen + 1;
        let items: Vec<Vec<u8>> = changes
            .iter()
            .map(|c| LogPayload::Data(c.clone()).encode())
            .collect();
        let env = Envelope::seal(SPACE, 1, &k.epoch_key, &k.other_secret, first_dev, &items)?;
        let after_hash = items
            .iter()
            .enumerate()
            .fold(meta.log_hash, |h, (idx, bytes)| {
                after_entry(h, 1, 1, k.other, first_dev + idx as u64, bytes)
            });
        let tag = space_tag(&k.epoch_key, SPACE);
        let batch = OrderBatch::sign(
            &k.home_secret,
            SPACE,
            tag,
            1,
            meta.log_number + 1,
            meta.log_hash,
            after_hash,
            frt_sync::tx::Hash::default(),
            vec![OrderedItem::full(env)],
        )?;
        Ok(WireMessage::sign(
            &k.home_secret,
            Message::Entries(Entries {
                space_tag: tag,
                batches: vec![batch],
            }),
        )
        .encode())
    }

    /// The times are too good if fdb has given up the view.
    fn check_view(&self) -> Result<()> {
        match self.store.db().view_memory_stats("live")?.evicted_at {
            None => Ok(()),
            Some(at) => Err(format!("the view was given up: {at:?}").into()),
        }
    }

    fn files(&self) -> Result<u64> {
        self.store.db().checkpoint()?;
        size(&self.dir.0)
    }
}

fn encoded(messages: Vec<Outgoing>) -> Encoded {
    (messages.into_iter())
        .map(|outgoing| (outgoing.to, outgoing.message.encode()))
        .collect()
}

impl Setup {
    /// Files with all rows and without a space.
    fn load(&self, name: &str) -> Result<TempDir> {
        let dir = TempDir::new(name)?;
        let row = |id| task(id, self.stride());
        measure::load(&dir.0, &self.schema, self.rows, row)?;
        Ok(dir)
    }

    /// One of so many rows is in the live view.
    fn stride(&self) -> u64 {
        (self.rows / LIVE).max(1)
    }

    /// The ID of a row in the live view. Neighbours are far apart, so that each is on another page.
    fn id(&self, row: u64) -> u64 {
        row * 7_919 % LIVE * self.stride()
    }

    fn change(&self, steps: Vec<Step>) -> Result<Change> {
        Ok(Change::new(&self.schema, steps)?)
    }

    fn step(&self, row: u64) -> Step {
        Step {
            table: TASKS,
            key: Key(vec![Value::UInt64(SPACE), Value::UInt64(self.id(row))]),
            op: Op::Update,
            set: vec![],
            add: vec![],
            expect: vec![],
        }
    }

    /// Add 1 to a counter.
    fn vote(&self, row: u64) -> Result<Change> {
        let add = vec![(VOTES, 1)];
        self.change(vec![Step {
            add,
            ..self.step(row)
        }])
    }

    /// Give a row another title. Works once for each row.
    fn rename(&self, row: u64) -> Result<Change> {
        self.change(vec![Step {
            set: vec![(TASK_TITLE, title(self.id(row), 1))],
            expect: vec![(TASK_TITLE, title(self.id(row), 0))],
            ..self.step(row)
        }])
    }

    fn insert(&self, id: u64) -> Result<Change> {
        let columns = (2..).map(ColumnNo);
        let set = columns.zip([
            Value::UInt64(id % 100),
            title(id, 0),
            Value::Bool(false),
            Value::Int64(0),
        ]);
        self.change(vec![Step {
            table: TASKS,
            key: Key(vec![Value::UInt64(SPACE), Value::UInt64(id)]),
            op: Op::Insert,
            set: set.collect(),
            add: vec![],
            expect: vec![],
        }])
    }

    fn note(&self, row: u64, text: &str) -> Step {
        Step {
            set: vec![(NOTE, Value::Text(text.into()))],
            ..self.step(row)
        }
    }
}

fn title(id: u64, round: u64) -> Value {
    Value::Text(format!("Buy something for the garden {id}, {round}"))
}

fn task(id: u64, stride: u64) -> Vec<fdb::Value> {
    use fdb::Value::{Bool, Int64, Null, UInt64, VarChar};

    let Value::Text(title) = title(id, 0) else {
        unreachable!("a title is a text")
    };
    vec![
        UInt64(SPACE),
        UInt64(id),
        UInt64(id % 100),
        VarChar(title),
        Bool(!id.is_multiple_of(stride)),
        Int64(0),
        Null,
    ]
}

/// The median, the time that 5 % exceed, and the longest.
fn middle(mut times: Vec<Duration>) -> String {
    times.sort();
    let at = |percent| part(&times, percent);
    format!(
        "{:.2?} (95 %: {:.2?}, longest: {:.2?})",
        at(50),
        at(95),
        at(100)
    )
}

/// Own changes that are undone and repeated around the entries of others.
fn receive(setup: &Setup) -> Result<()> {
    let loaded = setup.load("loaded")?;
    // The large table shows what the cache does. Its rows are not needed twice for that.
    let same_row = if setup.rows > LIVE {
        &[false][..]
    } else {
        &[false, true]
    };
    let cases =
        (setup.caches_mib.iter()).flat_map(|&cache| same_row.iter().map(move |&s| (cache, s)));
    for (cache_mib, same_row) in cases {
        let dir = TempDir::new("receive")?;
        crash_copy::crash_copy(&loaded.0, &dir.0);
        let k = keys();
        let device = Device::open(setup, k.device, dir, cache_mib, true)?;
        println!("cache of {cache_mib} MiB");
        let mut session = session_for(&device);
        session.connect(&device.store.space(SPACE), k.home)?;
        let mut own = 0;
        // The entries rename each row only once.
        let mut first = 0;
        for (wanted, new, rounds) in [
            (0, 1, 50),
            (0, 1_000, 5),
            (10, 1, 50),
            (100, 1, 50),
            (100, 1_000, 5),
            (1_000, 1, 25),
            (1_000, 1_000, 5),
        ] {
            let mut local = Vec::new();
            while own < wanted {
                let row = if same_row { 0 } else { own };
                local.push(device.local(&setup.vote(row)?)?);
                own += 1;
            }
            if local.len() >= 90 {
                println!("one own change behind up to {own}: {}", middle(local));
            }
            let mut times = Vec::new();
            for _ in 0..rounds {
                let mut time = Duration::ZERO;
                for part in 0..u64::div_ceil(new, 500) {
                    let rows = part * 500..new.min((part + 1) * 500);
                    let changes = rows
                        .map(|n| setup.rename(2_000 + first + n))
                        .collect::<Result<Vec<_>>>()?;
                    let message = device.entries(changes)?;
                    time += device.handle(&mut session, &message)?.0;
                }
                first += new;
                times.push(time);
            }
            let rows = if same_row {
                "one row"
            } else {
                "different rows"
            };
            println!("receive: {own} own, {rows}, {new} new: {}", middle(times));
        }
        device.check_view()?;
    }
    Ok(())
}

fn session_for(device: &Device) -> Session {
    let schema = Arc::new(device.member().schema.clone());
    Session::with_flood_config(schema, SPACE, secret_for(device.id), bench_flood_config())
}

/// Two devices talk until nobody has anything more to say.
fn exchange(home: &Device, device: &Device) -> Result<(Duration, Duration, Duration)> {
    let k = keys();
    let mut sessions = [home, device].map(|side| session_for(side));
    let mut messages = VecDeque::new();
    let mut times = [Duration::ZERO; 2];
    let mut longest = Duration::ZERO;
    let (mut count, mut bytes) = (0, 0);
    let begin = Instant::now();
    for (side, partner, session) in [(home, k.device, 0), (device, k.home, 1)] {
        let sent = sessions[session].connect(&side.store.space(SPACE), partner)?;
        messages.extend(encoded(sent));
    }
    while let Some((to, message)) = messages.pop_front() {
        count += 1;
        bytes += message.len();
        let (no, side) = if to == k.home { (0, home) } else { (1, device) };
        let (time, answers) = side.handle(&mut sessions[no], &message)?;
        times[no] += time;
        if to == k.device {
            longest = longest.max(time);
        }
        messages.extend(answers);
    }
    let wall = begin.elapsed();
    println!(
        "  {wall:.1?}: home {:.1?}, device {:.1?} (longest message {longest:.1?}); {count} messages, {bytes} bytes",
        times[0], times[1],
    );
    let metas = [home, device].map(|side| side.store.space(SPACE).meta());
    let [Ok(Some(home)), Ok(Some(device))] = metas else {
        return Err("no space".into());
    };
    if (home.log_number, home.log_hash, home.row_lthash)
        != (device.log_number, device.log_hash, device.row_lthash)
    {
        return Err("the devices are not equal".into());
    }
    Ok((wall, times[1], longest))
}

/// A device returns after 10,000 entries (batched 500 per envelope).
fn absent(setup: &Setup) -> Result<()> {
    absent_with_batch_size(setup, 500, &[0, 100, 1_000])
}

/// A device returns after 10,000 entries sent 1 per envelope (to compare against 500/envelope).
fn absent_single(setup: &Setup) -> Result<()> {
    absent_with_batch_size(setup, 1, &[0])
}

fn absent_with_batch_size(setup: &Setup, batch_size: u64, own_counts: &[u64]) -> Result<()> {
    let k = keys();
    let tag = space_tag(&k.epoch_key, SPACE);
    let batches = 10_000 / batch_size;
    for &own in own_counts {
        let home = Device::new(setup, k.home, true)?;
        let mut home_session = session_for(&home);
        // Load home's log (unsynced during fixture build would distort nothing, but we keep
        // sync=true to match Y1; for batch_size=1 pack 500 single-item envelopes per Changes
        // message so home creates 10,000 separate envelopes and 10,000 OrderBatches cleanly).
        if batch_size == 1 {
            let mut n = 0u64;
            while n < 10_000 {
                let mut envs = Vec::with_capacity(500);
                for _ in 0..500 {
                    let item = LogPayload::Data(setup.rename(2_000 + n)?).encode();
                    let env =
                        Envelope::seal(SPACE, 1, &k.epoch_key, &k.other_secret, n + 1, &[item])?;
                    envs.push(env);
                    n += 1;
                }
                let wire = WireMessage::sign(
                    &k.other_secret,
                    Message::Changes(Changes {
                        space_tag: tag,
                        envelopes: envs,
                    }),
                );
                home_session.handle(&mut home.store.space(SPACE), &wire)?;
            }
        } else {
            for part in 0..batches {
                let items: Vec<Vec<u8>> = (part * batch_size..(part + 1) * batch_size)
                    .map(|n| Ok(LogPayload::Data(setup.rename(2_000 + n)?).encode()))
                    .collect::<Result<Vec<_>>>()?;
                let env = Envelope::seal(
                    SPACE,
                    1,
                    &k.epoch_key,
                    &k.other_secret,
                    part * batch_size + 1,
                    &items,
                )?;
                let wire = WireMessage::sign(
                    &k.other_secret,
                    Message::Changes(Changes {
                        space_tag: tag,
                        envelopes: vec![env],
                    }),
                );
                home_session.handle(&mut home.store.space(SPACE), &wire)?;
            }
        }
        let device = Device::new(setup, k.device, true)?;
        for n in 0..own {
            device.local(&setup.vote(n)?)?;
        }
        println!("absent ({batch_size}/envelope): 10,000 entries, {own} own changes");
        let (wall, dev_time, _) = exchange(&home, &device)?;
        println!(
            "  throughput: {:.0} entries/s wall, {:.0} entries/s device",
            10_000.0 / wall.as_secs_f64(),
            10_000.0 / dev_time.as_secs_f64(),
        );
        device.check_view()?;
    }
    Ok(())
}

/// A device returns with many own changes.
fn offline(setup: &Setup) -> Result<()> {
    let k = keys();
    let tag = space_tag(&k.epoch_key, SPACE);
    for own in [1_000, 10_000] {
        let home = Device::new(setup, k.home, true)?;
        let device = Device::new(setup, k.device, true)?;
        for n in 0..own {
            device.local(&setup.vote(n)?)?;
        }
        println!("offline: {own} own changes");
        let have = WireMessage::sign(
            &k.home_secret,
            Message::Have(Have {
                space_tag: tag,
                term: 1,
                epoch: 1,
                said_ms: 0,
                log_number: 0,
                log_hash: Default::default(),
                row_hash: frt_sync::hash::LtHash16::new().digest(),
                checkpoint: None,
                seen: Default::default(),
                contacts: Default::default(),
                cards: BTreeMap::new(),
            }),
        )
        .encode();
        let mut session = session_for(&device);
        let mut times = Vec::new();
        for _ in 0..5 {
            times.push(device.handle(&mut session, &have)?.0);
        }
        println!("  first message with own changes: {}", middle(times));
        exchange(&home, &device)?;
        device.check_view()?;
    }
    Ok(())
}

/// 100,000 changes to the same five rows, and as many to different ones to compare. Without waiting
/// for the disk, which takes equally long for all of them.
fn five_rows(setup: &Setup) -> Result<()> {
    let k = keys();
    for rows in [5, LIVE] {
        let home = Device::new(setup, k.home, false)?;
        let before = home.files()?;
        for part in 1..=5 {
            let begin = Instant::now();
            for n in 0..20_000 {
                home.local(&setup.vote((part * 20_000 + n) % rows)?)?;
            }
            let each = begin.elapsed() / 20_000;
            let changes = part * 20_000;
            let files = (home.files()? - before) / 1_000_000;
            println!("{rows} rows: {changes} changes, {each:.1?} each, files grew by {files} MB");
        }
        home.check_view()?;
    }
    Ok(())
}

/// Bytes per change in the messages, the outbox, the log and the files.
fn bytes(setup: &Setup) -> Result<()> {
    let k = keys();
    type Make = fn(&Setup, u64) -> Result<Change>;
    let kinds: [(&str, Make); 3] = [
        ("add to a counter", |setup, n| setup.vote(n)),
        ("new title", |setup, n| setup.rename(n)),
        ("new task", |setup, n| setup.insert(setup.rows + n)),
    ];
    const COUNT: u64 = 10_000;
    for (name, make) in kinds {
        for id in [k.home, k.device] {
            let device = Device::new(setup, id, false)?;
            let before = device.files()?;
            for n in 0..COUNT {
                device.local(&make(setup, n)?)?;
            }
            let files = (device.files()? - before) / COUNT;
            if id == k.home {
                let entries = device.store.space(SPACE).log(1, Limit::NONE)?;
                let sum: usize = entries
                    .iter()
                    .map(|entry| entry.payload.encoded_len())
                    .sum();
                let change = sum as u64 / COUNT;
                println!("bytes: {name}: change {change}, files with the log {files}");
            } else {
                let db = device.store.db();
                let mut rows = Vec::new();
                let txn = db.begin_owned_txn();
                for batch in txn.scan_all_arrow(db.table_id("frt_outbox")?, None)? {
                    ExecBatch::new(batch.into_record_batch()).append_rows(&mut rows)?;
                }
                txn.finish_readonly()?;
                let effects = rows.iter().map(|row| match &row[3] {
                    fdb::Value::VarBytes(effect) => effect.len() as u64,
                    _ => 0,
                });
                let effect = effects.sum::<u64>() / COUNT;
                println!("  effect {effect}, files with the outbox {files}");
            }
        }
    }
    Ok(())
}

/// The largest changes that are allowed.
fn large(setup: &Setup) -> Result<()> {
    let k = keys();
    let text = "x".repeat(2_000);
    let steps = (0..10_000).map(|n| Step {
        add: vec![(VOTES, 1)],
        ..setup.step(n)
    });
    let notes = (0..1_900).map(|n| setup.note(n, &text));
    for (name, change) in [
        ("10,000 steps", setup.change(steps.collect())?),
        ("1,900 long texts", setup.change(notes.collect())?),
    ] {
        let device = Device::new(setup, k.device, true)?;
        let mut session = session_for(&device);
        let message = device.entries(vec![change.clone()])?;
        let bytes = message.len();
        let (time, _) = device.handle(&mut session, &message)?;
        println!("large: {name}, {bytes} bytes: receive {time:.1?}");
        let time = device.local(&change)?;
        let message = device.entries(vec![setup.rename(50_000)?])?;
        let (again, _) = device.handle(&mut session, &message)?;
        println!("  own change {time:.1?}, an entry around it {again:.1?}");
        device.check_view()?;
    }
    Ok(())
}

/// One short change to rows with long texts. Its own size says nothing about the memory it takes.
fn long_rows(setup: &Setup) -> Result<()> {
    let k = keys();
    const TEXT: usize = 500_000;
    let mut tables: Vec<_> = setup
        .schema
        .tables()
        .map(|(_, table)| table.clone())
        .collect();
    let note = &mut tables[usize::from(TASKS.0)].columns[usize::from(NOTE.0)];
    note.ty = ColumnType::Text {
        max_bytes: TEXT as u32,
    };
    let unique = setup.schema.unique().map(|(_, index)| index.clone());
    let setup = &Setup {
        schema: Schema::new(tables, unique.collect())?,
        rows: setup.rows,
        caches_mib: setup.caches_mib.clone(),
    };
    let text = "x".repeat(TEXT);
    for count in [30, 400] {
        let device = Device::new(setup, k.device, false)?;
        let mut session = session_for(&device);
        for from in (0..count).step_by(5) {
            let notes = (from..from + 5).map(|row| setup.note(row, &text)).collect();
            let message = device.entries(vec![setup.change(notes)?])?;
            device.handle(&mut session, &message)?;
        }
        let votes = (0..count).map(|row| Step {
            add: vec![(VOTES, 1)],
            ..setup.step(row)
        });
        let message = device.entries(vec![setup.change(votes.collect())?])?;
        let bytes = message.len();
        let before = peak_memory_mb()?;
        let (time, _) = device.handle(&mut session, &message)?;
        let applied = device
            .store
            .space(SPACE)
            .log(count / 5 + 1, Limit::count(1))?[0]
            .applied;
        let rows = count as usize * TEXT / 1_000_000;
        println!(
            "long rows: {bytes} bytes change {rows} MB of rows in {time:.1?}, applied: {applied}, \
             memory up to {} MB, {before} MB before",
            peak_memory_mb()?
        );
    }
    Ok(())
}

/// Y2 cryptographic primitive costs, 1,000-device epoch rotation, and LtHash16.
fn crypto() -> Result<()> {
    let owner = PersonSecret::from_seed([1; 32]);
    let dev = DeviceSecret::from_seed([11; 32]);
    let dev_pub = dev.public();
    let msg = vec![0x42u8; 256];

    // 1. Ed25519 sign and verify_strict (with "frt v1 " domain separation).
    let sig = dev.sign(DOMAIN_ENVELOPE, &msg);
    let n_sig = 10_000usize;
    let t0 = Instant::now();
    for _ in 0..n_sig {
        black_box(dev.sign(DOMAIN_ENVELOPE, black_box(&msg)));
    }
    let sign_each = t0.elapsed() / n_sig as u32;
    let t0 = Instant::now();
    for _ in 0..n_sig {
        dev_pub
            .verify(DOMAIN_ENVELOPE, black_box(&msg), black_box(&sig))
            .unwrap();
    }
    let verify_each = t0.elapsed() / n_sig as u32;
    println!(
        "ed25519 (frt v1 domain): sign {sign_each:.2?} ({:.0}/s), verify_strict {verify_each:.2?} ({:.0}/s)",
        1.0 / sign_each.as_secs_f64(),
        1.0 / verify_each.as_secs_f64(),
    );

    // 2. XChaCha20-Poly1305 encrypt & decrypt at 1 KiB, 64 KiB, 4 MB.
    let epoch_key = EpochKey::from_bytes([0x55; 32]);
    let aad = [0x11u8; 108];
    for &(label, size_bytes, iters) in &[
        ("1 KiB", 1024usize, 20_000usize),
        ("64 KiB", 64 * 1024, 2_000),
        ("4 MB", 4_000_000, 50),
    ] {
        let pt = vec![0xab_u8; size_bytes];
        let (sample_nonce, sample_ct) = aead_seal(&epoch_key, &aad, &pt)?;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = black_box(aead_seal(&epoch_key, &aad, black_box(&pt))?);
        }
        let enc_total = t0.elapsed();
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = black_box(aead_open(
                &epoch_key,
                sample_nonce,
                &aad,
                black_box(&sample_ct),
            )?);
        }
        let dec_total = t0.elapsed();
        let enc_each = enc_total / iters as u32;
        let dec_each = dec_total / iters as u32;
        let total_mb = (size_bytes as f64 * iters as f64) / 1_000_000.0;
        println!(
            "xchacha20-poly1305 {label}: encrypt {enc_each:.2?} ({:.0} MB/s), decrypt {dec_each:.2?} ({:.0} MB/s)",
            total_mb / enc_total.as_secs_f64(),
            total_mb / dec_total.as_secs_f64(),
        );
    }

    // 3. HPKE single-shot wrap & unwrap (raw HPKE and full owner-signed EpochKeyPackage).
    let n_hpke = 1_000usize;
    let x_pub = dev.x25519_public();
    let (sample_enc, sample_ct) = hpke_seal(x_pub, SPACE, 2, dev_pub, &aad, epoch_key.as_bytes())?;
    let t0 = Instant::now();
    for _ in 0..n_hpke {
        let _ = black_box(hpke_seal(
            x_pub,
            SPACE,
            2,
            dev_pub,
            &aad,
            epoch_key.as_bytes(),
        )?);
    }
    let hpke_seal_each = t0.elapsed() / n_hpke as u32;
    let t0 = Instant::now();
    for _ in 0..n_hpke {
        let _ = black_box(dev.hpke_open(SPACE, 2, &sample_enc, &aad, &sample_ct)?);
    }
    let hpke_open_each = t0.elapsed() / n_hpke as u32;
    println!("hpke raw: seal {hpke_seal_each:.2?}, open {hpke_open_each:.2?}");

    let sample_pkg = EpochKeyPackage::seal(SPACE, 2, &epoch_key, &owner, dev_pub, x_pub)?;
    let t0 = Instant::now();
    for _ in 0..n_hpke {
        let _ = black_box(EpochKeyPackage::seal(
            SPACE, 2, &epoch_key, &owner, dev_pub, x_pub,
        )?);
    }
    let pkg_seal_each = t0.elapsed() / n_hpke as u32;
    let t0 = Instant::now();
    for _ in 0..n_hpke {
        let _ = black_box(sample_pkg.open(&dev)?);
    }
    let pkg_open_each = t0.elapsed() / n_hpke as u32;
    println!(
        "epoch key package (hpke + owner ed25519): seal {pkg_seal_each:.2?}, open {pkg_open_each:.2?} ({} bytes/pkg)",
        EpochKeyPackage::ENCODED_LEN,
    );

    // 4. Epoch key rotation for 1,000 devices (spec target: <= 1 s).
    let mut recipients = Vec::with_capacity(1_000);
    let mut sample_recipient_secret = None;
    for i in 0..1_000u32 {
        let mut seed = [0u8; 32];
        seed[..4].copy_from_slice(&i.to_le_bytes());
        let d = DeviceSecret::from_seed(seed);
        if i == 0 {
            sample_recipient_secret = Some(d.clone());
        }
        recipients.push((d.public(), d.x25519_public()));
    }
    recipients.sort_by_key(|(dk, _)| *dk);
    let old_tag = space_tag(&epoch_key, SPACE);
    let mut rot_times = Vec::new();
    let mut total_wire_bytes = 0usize;
    let mut total_pkg_bytes = 0usize;
    for round in 0..5 {
        let t0 = Instant::now();
        let new_key = EpochKey::generate()?;
        // The home seals the key for each device that asks, in a message of its own.
        let mut messages = Vec::with_capacity(recipients.len());
        for &(device, x25519) in &recipients {
            let wrap = KeyWrap {
                space_tag: old_tag,
                key: WrappedKey::seal(SPACE, &new_key, device, x25519)?,
                notices: vec![],
            };
            messages.push(WireMessage::sign(&dev, Message::KeyWrap(wrap)).encode());
        }
        let dt = t0.elapsed();
        rot_times.push(dt);
        if round == 0 {
            total_wire_bytes = messages.iter().map(Vec::len).sum();
            total_pkg_bytes = recipients.len() * WrappedKey::ENCODED_LEN;
            let s = sample_recipient_secret.as_ref().unwrap();
            let sealed = WrappedKey::seal(SPACE, &new_key, s.public(), s.x25519_public())?;
            assert_eq!(sealed.open(SPACE, s)?, new_key);
        }
    }
    println!(
        "epoch rotation (1,000 devices): {}, total wire {total_wire_bytes} bytes ({:.1} KB; packages {total_pkg_bytes} bytes)",
        middle(rot_times),
        total_wire_bytes as f64 / 1000.0,
    );

    // 5. LtHash16 per row and for 10,000 rows (spec target: <= 50 ms).
    let rows: Vec<_> = (0..10_000u64)
        .map(|id| row_from_fdb(task(id, 1)))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let t0 = Instant::now();
    let mut single_h = LtHash16::new();
    for r in &rows {
        single_h.add_row(TASKS, r);
    }
    let per_row_add = t0.elapsed() / rows.len() as u32;
    black_box(single_h.digest());

    let mut add_10k_times = Vec::new();
    let mut upd_10k_times = Vec::new();
    for _ in 0..20 {
        let t0 = Instant::now();
        let mut h = LtHash16::new();
        for r in &rows {
            h.add_row(TASKS, r);
        }
        black_box(h.digest());
        add_10k_times.push(t0.elapsed());

        let t0 = Instant::now();
        let mut h2 = h;
        for r in &rows {
            h2.sub_row(TASKS, r);
            h2.add_row(TASKS, r);
        }
        black_box(h2.digest());
        upd_10k_times.push(t0.elapsed());
    }
    println!(
        "lthash16: per row add {per_row_add:.2?}; 10,000 inserts {}; 10,000 updates (sub+add) {}",
        middle(add_10k_times),
        middle(upd_10k_times),
    );
    Ok(())
}

/// Joining a space of 10,000, 100,000, and 1,000,000 rows in 5,000-row portions, measuring
/// snapshot transfer time, import time, concurrent-write longest pause on another space of the
/// joiner, and verifying zero leftover CDC slots.
fn join_bench(setup: &Setup) -> Result<()> {
    const OTHER_SPACE: u64 = 2;
    let owner_person = PersonSecret::from_seed([1; 32]);
    let donor_dev = DeviceSecret::from_seed([11; 32]);
    let joiner_person = PersonSecret::from_seed([2; 32]);
    let joiner_dev = DeviceSecret::from_seed([12; 32]);
    let epoch_key = EpochKey::from_bytes([0x55; 32]);

    let donor_cert = DeviceCert::for_device(&owner_person, &donor_dev);
    let joiner_cert = DeviceCert::for_device(&joiner_person, &joiner_dev);

    for &row_count in &[10_000u64, 100_000, 1_000_000] {
        let donor_dir = TempDir::new(&format!("join_donor_{row_count}"))?;
        let joiner_dir = TempDir::new(&format!("join_joiner_{row_count}"))?;

        // Build donor database with `row_count` tasks in space 1 + exact LtHash16.
        let mut expected_lthash = LtHash16::new();
        {
            let db = open(&donor_dir.0, 256, false)?;
            FdbStore::open_unsynced(Arc::clone(&db), setup.schema.clone())?;
            let target = db.ingest_target("tasks")?;
            let mut from = 0u64;
            while from < row_count {
                let to = (from + 50_000).min(row_count);
                let mut fdb_rows = Vec::with_capacity((to - from) as usize);
                for id in from..to {
                    let fdb_row = task(id, 10);
                    let row = row_from_fdb(fdb_row.clone())?;
                    expected_lthash.add_row(TASKS, &row);
                    fdb_rows.push(fdb_row);
                }
                let weights = vec![1; fdb_rows.len()];
                let batch = rows_to_record_batch(target.schema(), &fdb_rows)?;
                let rows = ExecBatch::with_weights(batch, weights.into())?;
                let mut txn = db.begin_owned_txn();
                txn.apply_zset(&[IngestDelta {
                    target: target.clone(),
                    rows,
                }])?;
                txn.commit()?;
                from = to;
            }
            // Also seed 20 small rows in `lists` (table 0) so smallest-table-first runs.
            let list_target = db.ingest_target("lists")?;
            let mut list_rows = Vec::with_capacity(20);
            for lid in 0..20u64 {
                let fdb_row = vec![
                    fdb::Value::UInt64(SPACE),
                    fdb::Value::UInt64(lid),
                    fdb::Value::VarChar(format!("List {lid}")),
                ];
                let row = row_from_fdb(fdb_row.clone())?;
                expected_lthash.add_row(tables::LISTS, &row);
                list_rows.push(fdb_row);
            }
            let batch = rows_to_record_batch(list_target.schema(), &list_rows)?;
            let rows = ExecBatch::with_weights(batch, vec![1; list_rows.len()].into())?;
            let mut txn = db.begin_owned_txn();
            txn.apply_zset(&[IngestDelta {
                target: list_target,
                rows,
            }])?;
            txn.commit()?;
            db.checkpoint()?;
        }

        // Reopen donor & joiner with `sync_on_commit = true` and default 16 MiB cache!
        sync_disk()?;
        let donor_db = open(&donor_dir.0, 16, true)?;
        let donor_store = FdbStore::open(Arc::clone(&donor_db), setup.schema.clone())?;
        let donor_member = Member {
            schema: &setup.schema,
            space: SPACE,
            device: donor_dev.public(),
        };
        donor_member.create_with_roster(
            &mut donor_store.space(SPACE),
            donor_dev.public(),
            BTreeMap::from([(owner_person.public(), Role::Owner)]),
            vec![DeviceRecord::from_cert(donor_cert.clone())],
            epoch_key.clone(),
        )?;
        // Install exact LtHash16 for the preloaded rows on donor.
        {
            let mut tx = donor_store.space(SPACE);
            let mut meta = tx.meta()?.ok_or("missing donor meta")?;
            meta.row_lthash = expected_lthash;
            tx.write(
                &[],
                &Records {
                    meta: Some(meta),
                    ..Records::default()
                },
            )?;
        }

        // Create and redeem invitation so donor has a signed HomeCheckpoint + active joiner.
        let mut donor_session = Session::with_flood_config(
            Arc::new(setup.schema.clone()),
            SPACE,
            donor_dev.clone(),
            bench_flood_config(),
        );
        let invite = create_invitation(
            &mut donor_store.space(SPACE),
            SPACE,
            owner_person.public(),
            donor_dev.public(),
            NewInvitation {
                space_name: "Bench Space".into(),
                role: Some(Role::Writer),
                expires: u64::MAX,
                database: SpaceDatabase {
                    publisher: [1; 32],
                    app: "Bench".into(),
                    database: "bench".into(),
                    schema_hash: [2; 32],
                    version: 1,
                },
                connection: ConnectionSecret::from_seed([3; 32]).public(),
                addresses: vec![],
            },
        )?;
        let req = JoinRequest::create(&invite, &joiner_dev, joiner_cert.clone())?;
        let admission = redeem_invitation(
            &mut donor_session,
            &mut donor_store.space(SPACE),
            &owner_person,
            &req,
            0,
        )?;
        assert!(admission.response.accepted());

        // Open joiner with another active space (`OTHER_SPACE = 2`) that receives concurrent writes!
        let joiner_db = open(&joiner_dir.0, 16, true)?;
        let joiner_store = FdbStore::open(Arc::clone(&joiner_db), setup.schema.clone())?;
        let other_member = Member {
            schema: &setup.schema,
            space: OTHER_SPACE,
            device: joiner_dev.public(),
        };
        other_member.create_with_roster(
            &mut joiner_store.space(OTHER_SPACE),
            joiner_dev.public(),
            BTreeMap::from([(joiner_person.public(), Role::Owner)]),
            vec![DeviceRecord::from_cert(joiner_cert.clone())],
            EpochKey::from_bytes([0x77; 32]),
        )?;
        // Seed one row in OTHER_SPACE that our concurrent writer updates repeatedly.
        let seed_other = Change::new(
            &setup.schema,
            vec![Step {
                table: TASKS,
                key: Key(vec![Value::UInt64(OTHER_SPACE), Value::UInt64(1)]),
                op: Op::Insert,
                set: vec![
                    (ColumnNo(2), Value::UInt64(0)),
                    (ColumnNo(3), Value::Text("other space task".into())),
                    (ColumnNo(4), Value::Bool(false)),
                    (ColumnNo(5), Value::Int64(0)),
                ],
                add: vec![],
                expect: vec![],
            }],
        )?;
        other_member.local(&mut joiner_store.space(OTHER_SPACE), &seed_other)?;
        sync_disk()?;

        let stop_writer = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_writer);
        let writer_db = Arc::clone(&joiner_db);
        let writer_schema = setup.schema.clone();
        let writer_dev = joiner_dev.public();
        let writer_handle = std::thread::spawn(move || -> Vec<Duration> {
            let store =
                FdbStore::open(writer_db, writer_schema.clone()).expect("open writer store");
            let member = Member {
                schema: &writer_schema,
                space: OTHER_SPACE,
                device: writer_dev,
            };
            let vote = Change::new(
                &writer_schema,
                vec![Step {
                    table: TASKS,
                    key: Key(vec![Value::UInt64(OTHER_SPACE), Value::UInt64(1)]),
                    op: Op::Update,
                    set: vec![],
                    add: vec![(VOTES, 1)],
                    expect: vec![],
                }],
            )
            .expect("valid vote");
            let mut latencies = Vec::new();
            while !stop_flag.load(Ordering::Relaxed) {
                let t0 = Instant::now();
                let res = member.local(&mut store.space(OTHER_SPACE), &vote);
                if matches!(res, Ok(Outcome::Applied(_))) {
                    latencies.push(t0.elapsed());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            latencies
        });

        let total_begin = Instant::now();
        let stats = join_from_donor(
            (&donor_store, &donor_dir.0),
            (&joiner_store, &joiner_dir.0),
            &joiner_dev,
            &admission.response,
            JoinHooks::default(),
        )?;
        let total_time = total_begin.elapsed();
        stop_writer.store(true, Ordering::Relaxed);
        let write_latencies = writer_handle.join().expect("writer thread");

        let leftover_slots = donor_store.db().list_cdc_slots().len();
        assert_eq!(leftover_slots, 0, "donor CDC slots leaked!");
        assert!(
            joiner_store.db().subscription("frt_join_1").is_none(),
            "joiner temporary subscription leaked!"
        );
        let joiner_meta = joiner_store
            .space(SPACE)
            .meta()?
            .ok_or("missing joiner meta")?;
        let donor_meta = donor_store
            .space(SPACE)
            .meta()?
            .ok_or("missing donor meta")?;
        assert_eq!(joiner_meta.row_lthash, donor_meta.row_lthash);

        let concurrent_str = if write_latencies.is_empty() {
            "0 writes".to_string()
        } else {
            format!(
                "{} writes, {}",
                write_latencies.len(),
                middle(write_latencies)
            )
        };
        println!(
            "join ({row_count} tasks + 20 lists, {} portions): total {total_time:.2?} | snapshot {:.2?} ({} frames, {:.2} MB enc) | import {:.2?} | concurrent space-2 writes: {concurrent_str} | leftover CDC slots: {leftover_slots}",
            stats.portions_committed,
            stats.snapshot_time,
            stats.frames_sent,
            stats.encrypted_bytes as f64 / 1_000_000.0,
            stats.import_time,
        );
    }
    Ok(())
}

/// The most memory that this process has had so far.
fn peak_memory_mb() -> Result<u64> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let line = (status.lines())
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .ok_or("no memory in /proc/self/status")?;
    Ok(line.trim().trim_end_matches(" kB").parse::<u64>()? / 1_000)
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let number = |no: usize, default: u64| match arguments.get(no) {
        Some(text) => text.parse(),
        None => Ok(default),
    };
    let setup = Setup {
        schema: tables::schema().with_row_limit(MAX_CHANGE_ROW_BYTES),
        rows: number(1, LIVE)?.max(LIVE),
        caches_mib: (arguments.get(2).map_or("16", String::as_str))
            .split(',')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()?,
    };
    match arguments.first().map(String::as_str) {
        Some("crypto") => crypto(),
        Some("receive") => receive(&setup),
        Some("absent") => absent(&setup),
        Some("absent-single") => absent_single(&setup),
        Some("offline") => offline(&setup),
        Some("five-rows") => five_rows(&setup),
        Some("bytes") => bytes(&setup),
        Some("large") => large(&setup),
        Some("long-rows") => long_rows(&setup),
        Some("join") => join_bench(&setup),
        _ => Err(
            "which one? crypto, receive, absent, absent-single, offline, five-rows, bytes, large, long-rows or join"
                .into(),
        ),
    }
}
