//! A store behind channels: the same results as without them, also if it ends at any moment.
//! `FRT_STORE=process` runs these tests with a store in its sandbox.
#![cfg(feature = "in-process-store")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use fdb_query::types::Value;
use frt_app::store_backend::StorePackage;
use frt_app::{
    BUSY_PAUSES, Backend, BatchId, Change, ChangeBatch, Channels, Command, CommandError, Connector,
    DoneWhen, EndedQuery, LiveBundle, LiveKey, LiveQueries, LiveQuery, NoStore, Numbers, Previewed,
    Query, Reason, Remote, Stage, StoreError, Submitted, TableInfo, Taken, Version, command,
    ensure, execute, read,
};
use frt_ipc::{
    ChannelId, ChannelMode, ChannelPair, Error, HandleSet, IncomingCall, ServiceConfig,
    ServiceContext, ServiceHandle, ServiceHandler, ServiceLoop, Socket,
};
use frt_store::grant::{Grant, Limits, TableGrant};
use frt_store::proto::{self, PartKind, database, live_group};
use stores::{LONG, Place, SPACE, Shown, TestApp, TestStore, lock};

mod stores;

mod schema {
    frt_app::schema!("tests/commands.sql");
}

mod queries {
    frt_app::queries! {
        #![schema = "tests/commands.sql"]

        live_query! {
            Tasks(space: u64) -> TaskRow { key: id }
            = "SELECT id, title, done, owner, votes FROM tasks WHERE space = $space"
        }

        live_query! {
            Popular(space: u64, least: i64) -> PopularRow { key: id, order: votes }
            = "SELECT id, title, votes FROM tasks WHERE space = $space AND votes >= $least"
        }

        live_query! {
            Finished(space: u64) -> FinishedRow { key: () }
            = "SELECT count(*) AS tasks, count(owner) AS owned FROM tasks WHERE space = $space AND done"
        }

        query! {
            Search(space: u64, text: String) -> Found
            = "SELECT id, title, owner FROM tasks WHERE space = $space AND title LIKE $text ORDER BY id"
        }
    }
}

use queries::*;
use schema::*;

#[command]
fn create(tx: &mut Stage, id: TaskId, title: String, votes: i64) -> frt_app::Result {
    tx.tasks()
        .insert(NewTask::new(id.space, id.id, title).votes(votes))
}

#[command]
fn vote(tx: &mut Stage, id: TaskId, votes: i64) -> frt_app::Result {
    tx.tasks().add(id, |t| t.votes(), votes)
}

#[command(schema = "tests/commands.sql")]
fn finish_all(tx: &mut Stage, space: u64, least: i64) -> frt_app::Result {
    tx.sql("UPDATE tasks SET done = NOT done WHERE space = $space AND votes >= $least")
}

/// Exchange two titles, which must be unique, and claim one of the tasks.
#[command(retry)]
fn exchange(tx: &mut Stage, one: TaskId, other: TaskId, me: u64) -> frt_app::Result {
    ensure!(one != other, "the same task");
    let (a, b) = (tx.tasks().get(one)?, tx.tasks().get(other)?);
    ensure!(a.owner() != Some(me), "claimed already");
    let (a, b) = (a.title().to_owned(), b.title().to_owned());
    tx.tasks().update(one, |t| {
        t.title(b);
        t.owner(Some(me));
    })?;
    tx.tasks().update(other, |t| t.title(a))
}

#[command]
fn rename(tx: &mut Stage, id: TaskId, title: String) -> frt_app::Result {
    tx.tasks().update(id, |t| t.title(title))
}

#[command]
fn delete(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    tx.tasks().delete(id)
}

fn id(id: u64) -> TaskId {
    TaskId { space: SPACE, id }
}

fn grant() -> Grant {
    let tables = schema::TABLES.iter().map(|table| {
        let names = |with_key: bool| {
            let columns = table.columns.iter().enumerate();
            let columns = columns.filter(|(no, _)| with_key || !table.key.contains(no));
            columns.map(|(_, column)| column.name.to_owned()).collect()
        };
        TableGrant {
            table: table.name.into(),
            read: names(true),
            insert: names(true),
            update: names(false),
            delete: true,
            condition: None,
        }
    });
    Grant {
        spaces: None,
        tables: tables.collect(),
        limits: Limits::default(),
    }
}

fn package() -> StorePackage {
    StorePackage::of_program(SCHEMA.id)
}

fn store(place: Place) -> (TestStore, TestApp) {
    let store = TestStore::new(place, SCHEMA.text);
    let app = store.install(1, &grant(), package());
    (store, app)
}

/// A store in the sandbox gives each batch 500 ms. Without optimization, and next to other tests,
/// that can be too short. Nothing is saved then, so the command can run again.
fn patiently<T>(call: impl Fn() -> frt_app::Result<T>) -> frt_app::Result<T> {
    let end = Instant::now() + LONG;
    loop {
        match call() {
            Err(CommandError::Rejected(why))
                if why.reason == Reason::Timeout && Instant::now() < end => {}
            result => return result,
        }
    }
}

fn run<C: Command>(app: &TestApp, command: C) -> frt_app::Result<frt_app::Saved> {
    patiently(|| execute(&app.backend, &command))
}

fn rows<Q: LiveQuery>(table: &frt_app::LiveTable<Q>) -> Vec<Vec<Value>> {
    (0..table.len())
        .map(|at| table.values_at(at).unwrap())
        .collect()
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, end: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % end
    }
}

/// What a screen follows.
struct Screen {
    least: i64,
    tasks: Shown<Tasks>,
    popular: Shown<Popular>,
    finished: Shown<Finished>,
    bundles: usize,
}

impl Screen {
    fn new(live: &mut LiveQueries, least: i64) -> Self {
        let space = SPACE;
        Self {
            least,
            tasks: Shown::new(live, &Tasks { space }),
            popular: Shown::new(live, &Popular { space, least }),
            finished: Shown::new(live, &Finished { space }),
            bundles: 0,
        }
    }

    fn released(&mut self) -> Vec<BatchId> {
        let mut released = self.tasks.table.take_released();
        released.extend(self.popular.table.take_released());
        released.extend(self.finished.table.take_released());
        released
    }

    fn apply(&mut self, mut bundle: LiveBundle) {
        self.bundles += 1;
        let (version, parts) = (bundle.version, &mut bundle.parts);
        self.tasks.apply(version, parts);
        self.popular.apply(version, parts);
        self.finished.apply(version, parts);
        assert!(parts.is_empty(), "{parts:?}");
    }

    fn rows(&self) -> [Vec<Vec<Value>>; 3] {
        [
            rows(&self.tasks.table),
            rows(&self.popular.table),
            rows(&self.finished.table),
        ]
    }

    /// Take everything until the screen shows these rows.
    #[track_caller]
    fn follow(&mut self, live: &mut LiveQueries, expected: &[Vec<Vec<Value>>; 3]) {
        let end = Instant::now() + LONG;
        while self.rows() != *expected {
            assert!(Instant::now() < end, "{:?}\n{expected:?}", self.rows());
            let released = self.released();
            if let Taken::Bundle(bundle) = live.next(&released, Duration::from_secs(1)) {
                self.apply(bundle);
            }
            assert_eq!(live.take_ended(), []);
        }
    }
}

/// What the store itself says.
fn expected(app: &TestApp, least: i64) -> [Vec<Vec<Value>>; 3] {
    let space = SPACE;
    [
        rows(&app.table(Tasks { space })),
        rows(&app.table(Popular { space, least })),
        rows(&app.table(Finished { space })),
    ]
}

/// The version depends on when the store has saved something else.
fn result(result: frt_app::Result<frt_app::Saved>) -> Result<(DoneWhen, usize), CommandError> {
    result.map(|saved| (saved.done_when, saved.retries))
}

/// Run the same random command.
fn random(rng: &mut Rng, app: &TestApp) -> Result<(DoneWhen, usize), CommandError> {
    let task = |rng: &mut Rng| id(rng.below(25));
    let title = |rng: &mut Rng| match rng.below(20) {
        0 => "x".repeat(101),
        1 => String::new(),
        n => format!("Täsk {}", n + rng.below(40)),
    };
    let votes = |rng: &mut Rng| match rng.below(30) {
        0 => i64::MAX,
        n => n as i64 - 10,
    };
    result(match rng.below(12) {
        0..=3 => {
            let (id, title, votes) = (task(rng), title(rng), votes(rng));
            run(app, Create { id, title, votes })
        }
        4 | 5 => {
            let (id, votes) = (task(rng), votes(rng));
            run(app, Vote { id, votes })
        }
        6 => {
            let (space, least) = (SPACE, votes(rng));
            run(app, FinishAll { space, least })
        }
        7 | 8 => {
            let (one, other, me) = (task(rng), task(rng), rng.below(3));
            run(app, Exchange { one, other, me })
        }
        9 | 10 => {
            let (id, title) = (task(rng), title(rng));
            run(app, Rename { id, title })
        }
        _ => run(app, Delete { id: task(rng) }),
    })
}

/// A form that is previewed and then thrown away.
fn preview(rng: &mut Rng, app: &TestApp) -> frt_app::Result<Vec<frt_app::PreviewedRow>> {
    let mut stage = Stage::new(Arc::clone(&app.backend));
    let id = id(rng.below(25));
    stage.tasks().add(id, |t| t.votes(), 3)?;
    let title = format!("Täsk {}", rng.below(40));
    stage.tasks().update(id, |t| t.title(title))?;
    patiently(|| stage.preview())
}

#[test]
fn random_commands_and_queries_have_the_same_results_with_and_without_channels() {
    let runs = std::env::var("FRT_RUNS").map_or(6, |runs| runs.parse().unwrap());
    let first = std::env::var("FRT_SEED").map_or(1, |seed| seed.parse().unwrap());
    for seed in first..first + runs {
        println!("seed {seed}");
        let (_near_store, near) = store(Place::Direct);
        let (far_store, far) = store(Place::with_channels());
        // Both get the same numbers.
        let (mut rng, mut same) = (Rng(seed), Rng(seed));
        let mut dice = Rng(seed ^ 0xabcd);
        let mut screen = Screen::new(&mut far.live(), 0);
        let (mut saved, mut failed, mut kills) = (0, 0, 0);
        for step in 0..150 {
            let results = [random(&mut rng, &near), random(&mut same, &far)];
            assert_eq!(results[0], results[1], "seed {seed}, step {step}");
            match &results[0] {
                Ok(_) => saved += 1,
                Err(_) => failed += 1,
            }
            match dice.below(40) {
                0..=5 => {
                    let rows = [preview(&mut rng, &near), preview(&mut same, &far)];
                    assert_eq!(rows[0], rows[1], "seed {seed}, step {step}");
                }
                6..=9 => {
                    let least = dice.below(20) as i64 - 10;
                    screen.least = least;
                    let values = Popular {
                        space: SPACE,
                        least,
                    };
                    let mut live = far.live();
                    live.change(screen.popular.key, values.values()).unwrap();
                }
                10 | 11 => {
                    let mut live = far.live();
                    // Its batches come back to the store with those of the others.
                    let mut released = screen.released();
                    for key in [screen.tasks.key, screen.popular.key, screen.finished.key] {
                        live.remove(key);
                    }
                    let least = screen.least;
                    screen = Screen::new(&mut live, least);
                    if let Taken::Bundle(bundle) = live.take(&released, Duration::ZERO) {
                        screen.apply(bundle);
                    }
                    released.clear();
                }
                12 if step > 20 => {
                    kills += 1;
                    far_store.kill();
                }
                13..=25 => {
                    let expected = expected(&near, screen.least);
                    screen.follow(&mut far.live(), &expected);
                }
                26..=30 => {
                    let released = screen.released();
                    if let Taken::Bundle(bundle) = far.live().take(&released, Duration::ZERO) {
                        screen.apply(bundle);
                    }
                }
                _ => {}
            }
        }
        let expected = expected(&near, screen.least);
        screen.follow(&mut far.live(), &expected);
        let bundles = screen.bundles;
        println!("  {saved} saved, {failed} failed, {kills} stores ended, {bundles} bundles");
        assert!(saved > 20 && failed > 20);
    }
}

#[test]
fn every_command_is_saved_once_although_stores_end() {
    let (store, app) = store(Place::with_channels());
    run(
        &app,
        Create {
            id: id(1),
            title: "Count".into(),
            votes: 0,
        },
    )
    .unwrap();
    let is_done = AtomicBool::new(false);
    let count = AtomicUsize::new(0);
    let reaches = |least: usize| {
        let start = Instant::now();
        while count.load(Ordering::Relaxed) < least {
            assert!(start.elapsed() < LONG, "nothing is saved anymore");
            thread::sleep(Duration::from_millis(1));
        }
    };
    let kills = 15;
    thread::scope(|scope| {
        scope.spawn(|| {
            let command = Vote {
                id: id(1),
                votes: 1,
            };
            while !is_done.load(Ordering::Relaxed) {
                run(&app, command.clone()).unwrap();
                count.fetch_add(1, Ordering::Relaxed);
            }
        });
        // Also if this fails, so that the other thread ends.
        let kill = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            for no in 0..kills {
                // Every store saves something, and ends at another moment of its work.
                reaches(count.load(Ordering::Relaxed) + 2);
                thread::sleep(Duration::from_micros(no * 700));
                store.kill();
            }
            reaches(count.load(Ordering::Relaxed) + 2);
        }));
        is_done.store(true, Ordering::Relaxed);
        kill.unwrap();
    });
    assert_eq!(store.connections() as u64, kills + 1);
    let table = app.table(Tasks { space: SPACE });
    let saved = table.at(0).unwrap().votes();
    assert_eq!(saved, count.into_inner() as i64);
}

/// Batches of this size stay in the memory that both share.
fn fill(app: &TestApp, from: u64, to: u64) {
    for start in (from..to).step_by(200) {
        let mut stage = Stage::new(Arc::clone(&app.backend));
        for no in start..(start + 200).min(to) {
            let title = format!("A task with a long title, so that it needs memory: {no}");
            let new = NewTask::new(SPACE, no, title).votes(no as i64);
            stage.tasks().insert(new).unwrap();
        }
        stage.commit().unwrap();
    }
}

#[test]
fn tables_keep_their_rows_until_the_next_store_has_new_ones() {
    let (store, app) = store(Place::with_channels());
    fill(&app, 0, 3_000);
    let mut live = app.live();
    let mut shown = Shown::new(&mut live, &Tasks { space: SPACE });
    // The first look may come before the store has the query.
    while shown.table.is_empty() {
        if let Taken::Bundle(mut bundle) = live.next(&[], LONG) {
            shown.apply(bundle.version, &mut bundle.parts);
        }
    }
    let before = rows(&shown.table);
    assert_eq!(before.len(), 3_000);
    let held = shown.table.chunks().any(|chunk| chunk.batch.is_some());
    assert!(held, "the rows are copies");

    // Without a store, the app shows what it has.
    // One time after the other, so that all tries of the first attempt fail.
    store.refuse([NoStore::NotNow; 3]);
    store.kill();
    let start = Instant::now();
    while live.is_connected() {
        assert!(start.elapsed() < LONG);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(live.take(&[], Duration::ZERO), Taken::Nothing));
    assert_eq!(rows(&shown.table), before);
    assert_eq!(live.take_ended(), []);

    while store.refusals() > 0 {
        assert!(start.elapsed() < LONG);
        thread::sleep(Duration::from_millis(1));
    }

    // The library tries it again by itself, after a pause.
    let mut live = {
        drop(live);
        fill(&app, 3_000, 3_010);
        app.live()
    };
    while shown.table.len() < 3_010 {
        assert!(start.elapsed() < LONG);
        let released = shown.table.take_released();
        if let Taken::Bundle(mut bundle) = live.next(&released, Duration::from_secs(1)) {
            shown.apply(bundle.version, &mut bundle.parts);
        }
    }
    assert_eq!(rows(&shown.table)[..3_000], before[..]);

    // The first batches of both stores have the same numbers there. If the app released the old one
    // at the new store, that would write over rows that are still shown.
    let shown_rows = rows(&shown.table);
    let old = shown.table.take_released();
    assert!(!old.is_empty(), "nothing of the first store is released");
    let mut other = Shown::new(
        &mut live,
        &Popular {
            space: SPACE,
            least: 5,
        },
    );
    let mut released = old;
    for _ in 0..20 {
        if let Taken::Bundle(mut bundle) = live.next(&released, Duration::from_millis(200)) {
            shown.apply(bundle.version, &mut bundle.parts);
            other.apply(bundle.version, &mut bundle.parts);
        }
        released = other.table.take_released();
        let values = Popular {
            space: SPACE,
            least: 5,
        }
        .values();
        live.change(other.key, values).unwrap();
    }
    assert_eq!(rows(&shown.table), shown_rows);
}

#[test]
fn a_lost_right_empties_the_lists_and_says_why() {
    let (store, app) = store(Place::with_channels());
    fill(&app, 0, 10);
    let mut live = app.live();
    let mut screen = Screen::new(&mut live, 0);
    while screen.tasks.table.is_empty() {
        if let Taken::Bundle(bundle) = live.next(&screen.released(), LONG) {
            screen.apply(bundle);
        }
    }
    store.refuse([NoStore::Denied]);
    store.kill();
    while !screen.tasks.table.is_empty() {
        if let Taken::Bundle(bundle) = live.take(&[], LONG) {
            screen.apply(bundle);
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(screen.rows().iter().all(Vec::is_empty));
    let keys = [screen.tasks.key, screen.popular.key, screen.finished.key];
    let ended = keys.map(|key| EndedQuery {
        key,
        why: StoreError::Denied,
    });
    assert_eq!(live.take_ended(), ended);
    drop(live);

    // Nobody remembers that. The user may have given the right back.
    store.refuse([NoStore::Denied]);
    let denied = run(&app, Delete { id: id(1) });
    assert_eq!(denied, Err(CommandError::Store(StoreError::Denied)));
    run(&app, Delete { id: id(1) }).unwrap();
    assert_eq!(app.table(Tasks { space: SPACE }).len(), 9);
}

#[test]
fn a_query_runs_once() {
    let (_store, app) = store(Place::chosen());
    fill(&app, 0, 2_500);
    let search = |text: &str| {
        let (space, text) = (SPACE, text.to_owned());
        read(&*app.backend, &Search { space, text }).unwrap()
    };
    let all = search("%");
    let ids: Vec<_> = all.iter().map(|row| row.id()).collect();
    assert_eq!(ids, (0..2_500).collect::<Vec<_>>());
    assert_eq!((all.len(), all.is_empty()), (2_500, false));
    let some = search("%: 12_");
    let titles: Vec<_> = some.iter().map(|row| row.title().to_owned()).collect();
    assert_eq!(titles.len(), 10);
    assert!(titles[3].ends_with(": 123") && some.iter().all(|row| row.owner().is_none()));
    assert!(search("nothing").is_empty() && all.version() > Version(0));
    // They are copies, so many can be kept at once. All of these are more than the store shares.
    let many: Vec<_> = (0..150).map(|_| search("%")).collect();
    assert!(many.iter().all(|rows| rows.len() == 2_500));
}

#[test]
fn nothing_wakes_an_app_without_changes() {
    let (store, first) = store(Place::with_channels());
    fill(&first, 0, 10);
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes);
    let (app, _channels) = store.start(1, 2, move |count| counted.store(count, Ordering::Relaxed));
    let mut live = app.live();
    let mut screen = Screen::new(&mut live, 0);
    while screen.tasks.table.is_empty() {
        if let Taken::Bundle(bundle) = live.next(&[], LONG) {
            screen.apply(bundle);
        }
    }
    // The queries can arrive one after the other, and each one needs its first bundle.
    loop {
        match live.take(&[], LONG) {
            Taken::Bundle(bundle) => screen.apply(bundle),
            Taken::Later => {}
            Taken::Nothing => break,
        }
    }
    thread::sleep(Duration::from_millis(100));
    while let Taken::Bundle(bundle) = live.next(&[], Duration::from_millis(100)) {
        screen.apply(bundle);
    }
    let before = wakes.load(Ordering::Relaxed);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(wakes.load(Ordering::Relaxed), before);
    // A change of another app does.
    run(&first, Delete { id: id(1) }).unwrap();
    while screen.tasks.table.len() == 10 {
        if let Taken::Bundle(bundle) = live.next(&[], LONG) {
            screen.apply(bundle);
        }
    }
    assert!(wakes.load(Ordering::Relaxed) > before);
}

// ---------------------------------------------------------------------------------------------
// A store that answers however a test wants
// ---------------------------------------------------------------------------------------------

type Called = (ChannelId, u32, u16, Vec<u8>);

/// Passes on all calls, and answers none.
struct Calls(Sender<Called>);

impl ServiceHandler for Calls {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, _: &mut ServiceContext<'_>) {
        _ = (self.0).send((channel, call.call_id, call.method, call.payload.to_vec()));
    }
}

struct Script {
    service: ServiceLoop,
    calls: std::sync::mpsc::Receiver<Called>,
}

impl Script {
    /// `connect` runs before each connection.
    fn start(
        connect: impl Fn() -> Result<(), NoStore> + Send + Sync + 'static,
    ) -> (Self, Remote, LiveQueries) {
        let (sender, calls) = channel();
        let service = ServiceLoop::spawn(ServiceConfig::new(1), Calls(sender)).unwrap();
        struct Broker<F>(ServiceHandle, F);
        impl<F: Fn() -> Result<(), NoStore> + Send + Sync> Connector for Broker<F> {
            fn connect(&self) -> Result<[Socket; 2], NoStore> {
                (self.1)()?;
                Ok([(); 2].map(|()| {
                    let (store, app) = ChannelPair::service_to_app().unwrap();
                    self.0.add_channel(store, ChannelMode::ServiceToApp);
                    app
                }))
            }
        }
        let broker = Broker(service.handle(), connect);
        let channels = Arc::new(Channels::start(|| {}).unwrap());
        let numbers = Numbers::of_program(SCHEMA.id);
        let (remote, live) = Remote::new(channels, broker, numbers, 77);
        (Self { service, calls }, remote, live)
    }

    fn next(&self) -> Called {
        self.calls.recv_timeout(LONG).unwrap()
    }

    fn answer(&self, call: &Called, reply: &live_group::Reply) {
        let (_, payload, handles) = reply.encode(1).unwrap();
        (self.service.handle()).reply_final(call.0, call.1, payload, handles);
    }

    fn tell_changed(&self, channel: ChannelId) {
        let (event, payload, handles) = live_group::Event::Changed.encode(1).unwrap();
        (self.service.handle()).send_event(channel, event, payload, handles, false);
    }
}

fn part(live: u32, kind: PartKind) -> proto::Part {
    let batch = proto::BatchDesc {
        schema_id: 0,
        rows: 0,
        weights: None,
        columns: Vec::new(),
    };
    let id = 0;
    proto::Part {
        live,
        kind,
        id,
        batch,
    }
}

fn bundle(version: u64, more: bool, parts: Vec<proto::Part>) -> live_group::Reply {
    live_group::Reply::Take(proto::Bundle {
        version,
        parts,
        more,
    })
}

/// Take until there is something.
fn wait_for(live: &mut LiveQueries) -> LiveBundle {
    let end = Instant::now() + LONG;
    while Instant::now() < end {
        if let Taken::Bundle(bundle) = live.next(&[], LONG) {
            return bundle;
        }
    }
    panic!("nothing has come");
}

#[test]
fn the_user_interface_never_waits() {
    const FRAME: Duration = Duration::from_millis(2);
    // Much more than it needs, but much less than a call that waits.
    const SOON: Duration = Duration::from_millis(100);
    let (open, is_open) = channel::<()>();
    let is_open = Mutex::new(is_open);
    let (script, _remote, mut live) = Script::start(move || {
        lock(&is_open).recv().unwrap();
        Ok(())
    });
    let quick = |what: &str, run: &mut dyn FnMut()| {
        let start = Instant::now();
        run();
        assert!(start.elapsed() < SOON, "{what}: {:?}", start.elapsed());
    };
    let space = SPACE;
    let mut keys = Vec::new();
    // The broker still starts the store.
    quick("adding", &mut || {
        keys.push(live.add(&Tasks { space }).unwrap())
    });
    for _ in 0..5 {
        quick("taking without a store", &mut || {
            assert!(matches!(live.take(&[], FRAME), Taken::Nothing));
        });
    }
    open.send(()).unwrap();
    while !live.is_connected() {
        _ = live.next(&[], Duration::from_millis(1));
    }
    // The store is there, but answers nothing.
    let add = script.next();
    assert_eq!(add.2, live_group::METHOD_ADD);
    let least = 1;
    quick("adding more", &mut || {
        keys.push(live.add(&Popular { space, least }).unwrap());
    });
    let values = Popular { space, least: 2 }.values();
    quick("changing", &mut || {
        live.change(keys[1], values.clone()).unwrap();
    });
    quick("removing", &mut || live.remove(keys[0]));
    script.tell_changed(add.0);
    let end = Instant::now() + LONG;
    let mut later = 0;
    while later < 5 {
        assert!(Instant::now() < end);
        quick("taking", &mut || match live.take(&[], FRAME) {
            Taken::Later => later += 1,
            taken => assert!(matches!(taken, Taken::Nothing)),
        });
    }
    let other = script.next();
    assert_eq!(other.2, live_group::METHOD_ADD);

    // The bundle overtakes the numbers of its queries.
    let take = script.next();
    assert_eq!(take.2, live_group::METHOD_TAKE);
    let parts = vec![part(5, PartKind::Snapshot), part(6, PartKind::Snapshot)];
    script.answer(&take, &bundle(8, false, parts));
    thread::sleep(Duration::from_millis(20));
    assert!(matches!(live.take(&[], FRAME), Taken::Later));
    let added = |live| live_group::Reply::Add(proto::LiveGroupAddReply::Added { live });
    script.answer(&add, &added(5));
    script.answer(&other, &added(6));
    let found = wait_for(&mut live);
    // Nobody wants the first one anymore.
    let [frt_app::LivePart { key, change }] = &found.parts[..] else {
        panic!("{found:?}");
    };
    assert_eq!((found.version, *key), (Version(8), keys[1]));
    assert!(matches!(change, Change::Snapshot(batches) if batches.is_empty()));
    // Now the store hears of the removed query and of the new parameters.
    let mut methods = HashMap::new();
    live.take(&[], FRAME);
    for _ in 0..2 {
        let (_, _, method, payload) = script.next();
        let call = live_group::Call::decode(1, method, &payload, HandleSet::new()).unwrap();
        methods.insert(method, call);
    }
    assert_eq!(
        methods[&live_group::METHOD_REMOVE],
        live_group::Call::Remove { live: 5 }
    );
    let params = vec![proto::Value::UInt64(SPACE), proto::Value::Int64(2)];
    assert_eq!(
        methods[&live_group::METHOD_CHANGE],
        live_group::Call::Change { live: 6, params }
    );
}

#[test]
fn whoever_asks_early_asks_once_and_misses_nothing() {
    let (script, _remote, mut live) = Script::start(|| Ok(()));
    let key = live.add(&Tasks { space: SPACE }).unwrap();
    let end = Instant::now() + LONG;
    let add = loop {
        assert!(Instant::now() < end);
        assert!(!live.ask(&[]), "nothing has changed");
        if let Ok(call) = script.calls.try_recv() {
            break call;
        }
        thread::sleep(Duration::from_millis(1));
    };
    let added = proto::LiveGroupAddReply::Added { live: 1 };
    script.answer(&add, &live_group::Reply::Add(added));
    let ask = |live: &mut LiveQueries, released: &[BatchId]| {
        let end = Instant::now() + LONG;
        while !live.ask(released) {
            assert!(Instant::now() < end, "it does not ask");
            thread::sleep(Duration::from_millis(1));
        }
    };
    let released = |call: &Called| {
        assert_eq!(call.2, live_group::METHOD_TAKE);
        let call = live_group::Call::decode(1, call.2, &call.3, HandleSet::new()).unwrap();
        match call {
            live_group::Call::Take { released } => released,
            other => panic!("{other:?}"),
        }
    };
    script.tell_changed(add.0);
    ask(&mut live, &[]);
    let first = script.next();
    assert_eq!(released(&first), []);
    // More changes come before the frame. The question is still the same one.
    script.tell_changed(add.0);
    thread::sleep(Duration::from_millis(20));
    let batch = BatchId(1 << 48 | 7);
    for released in [&[batch][..], &[], &[]] {
        assert!(live.ask(released));
    }
    script.answer(&first, &bundle(3, false, vec![part(1, PartKind::Snapshot)]));
    thread::sleep(Duration::from_millis(20));
    assert!(live.ask(&[]), "the answer is still to be taken");
    assert!(script.calls.try_recv().is_err(), "it has asked twice");

    // It is there when the frame begins.
    let Taken::Bundle(found) = live.take(&[], Duration::ZERO) else {
        panic!("the frame has to wait");
    };
    assert_eq!((found.version, found.parts[0].key), (Version(3), key));
    // The store tells only once, and that was before. So asking has to find it.
    assert!(live.ask(&[]), "the later change is lost");
    let second = script.next();
    assert_eq!(released(&second), [7]);
    script.answer(
        &second,
        &bundle(4, false, vec![part(1, PartKind::Snapshot)]),
    );
    assert_eq!(wait_for(&mut live).version, Version(4));
    assert!(!live.ask(&[]));
}

#[test]
fn messages_of_one_bundle_are_applied_together() {
    let (script, _remote, mut live) = Script::start(|| Ok(()));
    let space = SPACE;
    let keys: [LiveKey; 2] = [
        live.add(&Tasks { space }).unwrap(),
        live.add(&Finished { space }).unwrap(),
    ];
    let mut adds = Vec::new();
    while adds.len() < 2 {
        _ = live.next(&[], Duration::from_millis(1));
        adds.extend(script.calls.try_recv());
    }
    for (no, call) in adds.iter().enumerate() {
        let live = no as u32 + 1;
        let reply = live_group::Reply::Add(proto::LiveGroupAddReply::Added { live });
        script.answer(call, &reply);
    }
    script.tell_changed(adds[0].0);
    let answers = thread::spawn(move || {
        let first = script.next();
        script.answer(&first, &bundle(3, true, vec![part(1, PartKind::Snapshot)]));
        thread::sleep(Duration::from_millis(20));
        let second = script.next();
        let parts = vec![
            part(2, PartKind::Snapshot),
            part(1, PartKind::Ended(proto::Answer::Revoked)),
        ];
        script.answer(&second, &bundle(3, false, parts));
        script
    });
    let found = wait_for(&mut live);
    let parts: Vec<_> = found.parts.iter().map(|part| part.key).collect();
    assert_eq!((found.version, parts), (Version(3), vec![keys[1], keys[0]]));
    assert!(matches!(found.parts[1].change, Change::Reset));
    let why = StoreError::Denied;
    assert_eq!(live.take_ended(), [EndedQuery { key: keys[0], why }]);
    let script = answers.join().unwrap();

    // The query that a store refuses does not hold up the others.
    let refused = live.add(&Popular { space, least: 1 }).unwrap();
    let add = loop {
        let call = script.next();
        if call.2 == live_group::METHOD_ADD {
            break call;
        }
    };
    let busy = proto::LiveGroupAddReply::Refused(proto::Answer::TooLarge);
    script.answer(&add, &live_group::Reply::Add(busy));
    let end = Instant::now() + LONG;
    let ended = loop {
        assert!(Instant::now() < end);
        _ = live.take(&[], Duration::from_millis(1));
        let ended = live.take_ended();
        if !ended.is_empty() {
            break ended;
        }
    };
    let why = StoreError::TooLarge;
    assert_eq!(ended, [EndedQuery { key: refused, why }]);
    script.tell_changed(add.0);
    let answers = thread::spawn(move || {
        let take = script.next();
        script.answer(&take, &bundle(4, false, vec![part(2, PartKind::Snapshot)]));
    });
    assert_eq!(wait_for(&mut live).parts[0].key, keys[1]);
    answers.join().unwrap();
}

/// Two stores give the same numbers to different batches.
#[test]
fn a_batch_is_only_released_to_its_own_store() {
    let (script, _remote, mut live) = Script::start(|| Ok(()));
    live.add(&Tasks { space: SPACE }).unwrap();
    let adding = |live: &mut LiveQueries| {
        let end = Instant::now() + LONG;
        loop {
            assert!(Instant::now() < end);
            _ = live.next(&[], Duration::from_millis(1));
            if let Ok(call) = script.calls.try_recv() {
                assert_eq!(call.2, live_group::METHOD_ADD);
                return call;
            }
        }
    };
    let first = adding(&mut live);
    script.service.handle().close_channel(first.0);
    let second = adding(&mut live);
    assert_ne!(first.0, second.0);

    // The number of the connection is in front. Only one of these is the second one.
    let batches: Vec<_> = (0..8)
        .map(|link| BatchId(link << 48 | (100 + link)))
        .collect();
    script.tell_changed(second.0);
    let mut released = &batches[..];
    let end = Instant::now() + LONG;
    let take = loop {
        assert!(Instant::now() < end);
        _ = live.next(std::mem::take(&mut released), Duration::from_millis(1));
        if let Ok(call) = script.calls.try_recv() {
            break call;
        }
    };
    let call = live_group::Call::decode(1, take.2, &take.3, HandleSet::new()).unwrap();
    let live_group::Call::Take { released } = call else {
        panic!("{call:?}");
    };
    assert_eq!(released.len(), 1, "{released:?}");
}

#[test]
fn a_batch_keeps_its_number_until_somebody_answers() {
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    let refuse = Arc::new(AtomicBool::new(false));
    let refuses = Arc::clone(&refuse);
    let (script, remote, _live) = Script::start(move || {
        counted.fetch_add(1, Ordering::Relaxed);
        match refuses.load(Ordering::Relaxed) {
            true => Err(NoStore::Denied),
            false => Ok(()),
        }
    });
    let backend: Arc<dyn Backend> = Arc::new(remote);
    let vote = move || {
        let command = Vote {
            id: id(1),
            votes: 1,
        };
        execute(&backend, &command)
    };
    let submitted = |call: &Called| {
        let payload = database::Call::decode(1, call.2, &call.3, HandleSet::new()).unwrap();
        let database::Call::Submit {
            session, number, ..
        } = payload
        else {
            panic!("{payload:?}");
        };
        (session, number)
    };
    let service = script.service.handle();

    // Every store ends, so the app gives up.
    let first = thread::spawn(vote.clone());
    let mut stores = Vec::new();
    for no in 0..3 {
        let call = script.next();
        assert_eq!(submitted(&call), (77, 1));
        assert!(
            !stores.contains(&call.0),
            "the store that has ended is asked again"
        );
        stores.push(call.0);
        // A call can end before the channel does.
        match no {
            0 => service.reply_error(call.0, call.1, Error::Closed),
            _ => service.close_channel(call.0),
        };
    }
    let closed = Err(CommandError::Store(StoreError::Closed));
    assert_eq!(first.join().unwrap(), closed);
    assert_eq!(connections.load(Ordering::Relaxed), 3);

    // The transport gives up while the store is still working, and the same store knows more later.
    let second = thread::spawn(vote.clone());
    let call = script.next();
    service.reply_error(call.0, call.1, Error::Timeout);
    let again = script.next();
    assert_eq!((submitted(&call), submitted(&again)), ((77, 2), (77, 2)));
    assert_eq!(call.0, again.0);
    let saved = database::Reply::Submit(proto::DatabaseSubmitReply::Committed {
        version: 6,
        change: Some(1),
    });
    let (_, payload, handles) = saved.encode(1).unwrap();
    service.reply_final(again.0, again.1, payload, handles);
    assert_eq!(second.join().unwrap().unwrap().version, Some(Version(6)));

    // The next store is busy, or takes the right away, before it looks whether it knows the batch.
    let refused = |call: &Called, answer| {
        let reply = database::Reply::Submit(proto::DatabaseSubmitReply::Refused(answer));
        let (_, payload, handles) = reply.encode(1).unwrap();
        service.reply_final(call.0, call.1, payload, handles);
    };
    let (busy, revoked) = (proto::Answer::Busy, proto::Answer::Revoked);
    let later = thread::spawn(vote.clone());
    let call = script.next();
    service.close_channel(call.0);
    for answer in [busy.clone(), busy.clone(), revoked] {
        let call = script.next();
        assert_eq!(submitted(&call), (77, 3));
        refused(&call, answer);
    }
    assert_eq!(later.join().unwrap(), closed);
    // Nobody has to ask for ever.
    let later = thread::spawn(vote.clone());
    let call = script.next();
    service.close_channel(call.0);
    for _ in 0..4 {
        let call = script.next();
        assert_eq!(submitted(&call), (77, 4));
        refused(&call, busy.clone());
    }
    assert_eq!(later.join().unwrap(), closed);

    // If the right is gone after the store has ended, nobody knows whether it was saved. "Denied"
    // would be a lie.
    let third = thread::spawn(vote);
    let call = script.next();
    refuse.store(true, Ordering::Relaxed);
    service.close_channel(call.0);
    assert_eq!(third.join().unwrap(), closed);
}

// ---------------------------------------------------------------------------------------------
// A busy store
// ---------------------------------------------------------------------------------------------

/// Busy for so many calls.
struct Busy(AtomicUsize);

impl Busy {
    fn answer<T>(&self, result: T) -> Result<T, StoreError> {
        let left = self.0.load(Ordering::Relaxed);
        self.0.store(left.saturating_sub(1), Ordering::Relaxed);
        if left > 0 {
            Err(StoreError::Busy)
        } else {
            Ok(result)
        }
    }
}

impl Backend for Busy {
    fn get(
        &self,
        table: &'static TableInfo,
        _: &[Value],
    ) -> Result<Option<Vec<Value>>, StoreError> {
        self.answer(Some(vec![Value::Null; table.columns.len()]))
    }

    fn submit(&self, _: &ChangeBatch) -> Result<Submitted, StoreError> {
        self.answer(Submitted::Saved(Version(1)))
    }

    fn preview(&self, _: &ChangeBatch) -> Result<Previewed, StoreError> {
        self.answer(Previewed::Changes(Vec::new()))
    }
}

#[test]
fn a_command_waits_for_a_busy_store_and_a_form_does_not() {
    #[command]
    fn look(tx: &mut Stage, id: TaskId) -> frt_app::Result {
        tx.tasks().get(id).map(drop)
    }
    assert_eq!(BUSY_PAUSES.map(|pause| pause.as_millis()), [20, 50, 100]);
    let whole = BUSY_PAUSES.iter().sum::<Duration>();
    let busy = |times| -> Arc<dyn Backend> { Arc::new(Busy(AtomicUsize::new(times))) };
    let vote = Vote {
        id: id(1),
        votes: 1,
    };
    let failed = CommandError::Store(StoreError::Busy);
    for times in 0..=3 {
        let start = Instant::now();
        execute(&busy(times), &vote).unwrap();
        execute(&busy(times), &Look { id: id(1) }).unwrap();
        let pauses = BUSY_PAUSES[..times].iter().sum::<Duration>();
        assert!(start.elapsed() >= pauses * 2);
    }
    let start = Instant::now();
    assert_eq!(execute(&busy(4), &vote).unwrap_err(), failed);
    assert!(start.elapsed() >= whole);

    let mut form = Stage::new(busy(1));
    form.tasks().add(id(1), |t| t.votes(), 1).unwrap();
    assert_eq!(form.preview().unwrap_err(), failed);
    form.commit().unwrap();
}

/// The broker says so once if a store ends while it is starting.
#[test]
fn a_start_that_fails_is_only_one_try() {
    let (store, app) = store(Place::with_channels());
    let (id, title) = (id(1), "Paint".to_owned());
    let votes = 0;
    run(&app, Create { id, title, votes }).unwrap();
    store.refuse([NoStore::NotNow; 2]);
    store.kill();
    assert!(run(&app, Vote { id, votes: 1 }).is_ok());

    // This one never comes back.
    store.refuse([NoStore::NotNow; 3]);
    store.kill();
    let failed = run(&app, Vote { id, votes: 1 }).unwrap_err();
    assert_eq!(failed, CommandError::Store(StoreError::Closed));
}
