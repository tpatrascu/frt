//! One app tries to exceed each limit, first alone and then all of them at once. Another one writes
//! ten times per second meanwhile, and must not notice much.
//!
//! A program of its own, because it measures time. Run it on a computer with little else to do.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use frt_store::answer::Answer;
use frt_store::app::{App, Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, Pending, Previewed, RowStep, Submitted};
use frt_store::errors::Error;
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::index::Index;
use frt_store::limits::Rate;
use frt_store::own::{Identity, Role, TestSpace};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

static ME: LazyLock<Identity> = LazyLock::new(|| Identity::for_tests(1));
const HOSTILE: AppId = AppId(1);
const MODEST: AppId = AppId(2);
/// The hostile app also writes here, unless both share the space 7.
const ITS_SPACE: u64 = 8;
/// So many rows exist from the beginning.
const ROWS: u64 = 20_000;
/// What can come on top of the time of one batch: saving it, a short turn of housekeeping, and waiting
/// for a processor. On a quiet computer, it is a few milliseconds.
const COMMIT: Duration = Duration::from_millis(300);

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let name = format!("frt_hostile_{}_{name}", std::process::id());
        let dir = Self(std::env::temp_dir().join(name));
        std::fs::create_dir_all(&dir.0).unwrap();
        dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const COLUMNS: [&str; 4] = ["space", "id", "title", "n"];

fn schema() -> StoreSchema {
    let column = |name: &str, ty| Column {
        name: name.into(),
        ty,
        nullable: false,
        indexable: true,
    };
    let title = ColumnType::Text { max_bytes: 200 };
    let types = [ColumnType::UInt64, ColumnType::UInt64, title];
    let types = types.into_iter().chain([ColumnType::Int64]);
    let table = Table {
        name: "tasks".into(),
        columns: COLUMNS
            .iter()
            .zip(types)
            .map(|(name, ty)| column(name, ty))
            .collect(),
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    StoreSchema::new(Schema::new(vec![table], vec![]).unwrap(), Defaults::new()).unwrap()
}

fn grant() -> Grant {
    let names = COLUMNS.map(String::from).to_vec();
    Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names.clone(),
            update: names[2..].to_vec(),
            insert: names,
            delete: true,
            condition: None,
        }],
        limits: Limits::default(),
    }
}

fn step(op: Op, space: u64, id: u64, title: Option<&str>) -> BatchStep {
    let title = title.map(|title| ("title".to_string(), Value::Text(title.into())));
    let mut set: Vec<_> = title.into_iter().collect();
    if op != Op::Delete {
        set.push(("n".into(), Value::Int64(1)));
    }
    BatchStep::Row(RowStep {
        table: "tasks".into(),
        op,
        key: vec![Value::UInt64(space), Value::UInt64(id)],
        set,
        add: vec![],
        expect: vec![],
    })
}

const ATTACKS: [&str; 12] = [
    "endless query",
    "query with much memory",
    "large sorts",
    "queries that nobody reads",
    "batch with too many rows",
    "batches with many rows",
    "endless statement",
    "endless preview",
    "statement with much memory",
    "batches without waiting",
    "too many bytes",
    "too many indexes, and others each time",
];

/// Every query and statement of the hostile app.
fn queries() -> Vec<Query> {
    let text = "x".repeat(10_000);
    [
        "SELECT count(*) FROM tasks a, tasks b, tasks c WHERE a.id + b.id < c.id".into(),
        format!(
            "SELECT length(string_agg('{text}', '')) FROM generate_series(1, 1000000) AS s (n)"
        ),
        "SELECT a.title, m FROM tasks a, generate_series(1, 40) AS s (m) ORDER BY a.title, m"
            .into(),
        "SELECT * FROM generate_series(1, 1000000000000)".into(),
    ]
    .map(|sql: String| Query::new(&sql, &[]))
    .to_vec()
}

fn statements(space: u64) -> Vec<Query> {
    let text = "x".repeat(10_000);
    [
        format!(
            "DELETE FROM tasks WHERE space = {space} AND n = \
             (SELECT count(*) FROM generate_series(1, 100000000000) AS s (n))"
        ),
        format!(
            "UPDATE tasks SET n = (SELECT length(string_agg('{text}', '')) \
             FROM generate_series(1, 100000) AS s (n)) WHERE space = {space} AND id = 1"
        ),
    ]
    .map(|sql| Query::new(&sql, &[]))
    .to_vec()
}

/// How often the hostile app got each answer.
type Answers = Mutex<BTreeMap<(&'static str, String), u64>>;

struct Hostile<'a> {
    store: &'a Store,
    app: &'a App,
    space: u64,
    /// Sessions and rows are new in each round.
    round: u64,
    /// All that run at the same time.
    attacks: &'a [&'static str],
    stop: &'a AtomicBool,
    answers: &'a Answers,
}

impl Hostile<'_> {
    fn goes_on(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }

    fn got(&self, attack: &'static str, answer: impl Into<String>) {
        let mut answers = self.answers.lock().unwrap();
        *answers.entry((attack, answer.into())).or_default() += 1;
    }

    fn query(&self, attack: &'static str, number: usize) {
        let answer = match self.app.query(number, &[], u64::MAX) {
            Err(answer) => Err(answer),
            Ok(mut rows) => loop {
                match rows.next_batch() {
                    None => break Ok(()),
                    Some(Err(answer)) => break Err(answer),
                    Some(Ok(_)) if !self.goes_on() => return,
                    Some(Ok(_)) => {}
                }
            },
        };
        self.got(attack, format!("{answer:?}"));
        if answer == Err(Answer::Busy) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn submit(
        &self,
        session: u64,
        number: &mut u64,
        steps: Vec<BatchStep>,
    ) -> Result<Pending, Answer> {
        *number += 1;
        self.app.submit(session, *number, ChangeBatch { steps })
    }

    fn batch(&self, attack: &'static str, session: u64, number: &mut u64, steps: Vec<BatchStep>) {
        let pending = self.submit(session, number, steps);
        self.wait(attack, pending);
    }

    fn wait(&self, attack: &'static str, pending: Result<Pending, Answer>) {
        match pending.and_then(Pending::wait) {
            Ok(Submitted::Committed { .. }) => self.got(attack, "Committed"),
            Err(Answer::Busy) => {
                self.got(attack, "Busy");
                std::thread::sleep(Duration::from_millis(1));
            }
            other => self.got(attack, format!("{other:?}")),
        }
    }

    /// Queries that nobody reads take all places of the app, and its other queries wait behind them.
    /// So each of those gets a turn first.
    fn wait_for_other_queries(&self) {
        let others = ["endless query", "query with much memory", "large sorts"];
        let is_missing = |attack: &&str| {
            let answers = self.answers.lock().unwrap();
            self.attacks.contains(attack) && !answers.keys().any(|(other, _)| other == attack)
        };
        while self.goes_on() && others.iter().any(is_missing) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Do this until the end.
    fn attack(&self, attack: &'static str) {
        let position = ATTACKS.iter().position(|other| *other == attack).unwrap();
        // Each attack has rows of its own.
        let session = 100 * (self.round + 1) + position as u64;
        let from = 1_000_000 * session;
        let mut number = 0;
        let mut turn = 0;
        while self.goes_on() {
            turn += 1;
            match attack {
                "endless query" => self.query(attack, 0),
                "query with much memory" => self.query(attack, 1),
                "large sorts" => self.query(attack, 2),
                "queries that nobody reads" => {
                    if turn == 1 {
                        self.wait_for_other_queries();
                    }
                    let mut open = Vec::new();
                    loop {
                        match self.app.query(3, &[], u64::MAX) {
                            Ok(rows) => open.push(rows),
                            Err(answer) => {
                                self.got(attack, format!("{answer:?}"));
                                break;
                            }
                        }
                    }
                    // Until the store ends them.
                    for mut rows in open {
                        while let Some(Ok(_)) = rows.next_batch() {
                            if !self.goes_on() {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
                "batch with too many rows" => {
                    let delete = |id| step(Op::Delete, self.space, from + id, None);
                    self.batch(
                        attack,
                        session,
                        &mut number,
                        (0..2_001).map(delete).collect(),
                    );
                }
                "batches with many rows" => {
                    let title = "x".repeat(100);
                    let (op, title) = match turn % 3 {
                        1 => (Op::Insert, Some(title.as_str())),
                        2 => (Op::Update, Some("y")),
                        _ => (Op::Delete, None),
                    };
                    let steps = (0..2_000).map(|id| step(op, self.space, from + id, title));
                    self.batch(attack, session, &mut number, steps.collect());
                    let steps = (0..2_000).map(|id| step(Op::Update, self.space, id + 1, None));
                    self.batch(attack, session, &mut number, steps.collect());
                }
                "endless statement" | "statement with much memory" => {
                    let steps = vec![BatchStep::Sql {
                        statement: usize::from(attack != "endless statement"),
                        params: vec![],
                    }];
                    self.batch(attack, session, &mut number, steps);
                }
                "endless preview" => {
                    let steps = vec![BatchStep::Sql {
                        statement: 0,
                        params: vec![],
                    }];
                    let answer = self
                        .app
                        .preview(ChangeBatch { steps })
                        .and_then(Pending::wait);
                    match answer {
                        Ok(Previewed::Rejected(reject)) => self.got(attack, format!("{reject:?}")),
                        other => self.got(attack, format!("{other:?}")),
                    }
                }
                "batches without waiting" => {
                    let mut waiting = Vec::new();
                    let busy = loop {
                        let id = from + number % 1_000;
                        let op = if number / 1_000 % 2 == 0 {
                            Op::Insert
                        } else {
                            Op::Delete
                        };
                        let title = (op == Op::Insert).then_some("x");
                        let steps = vec![step(op, self.space, id, title)];
                        match self.submit(session, &mut number, steps) {
                            Ok(pending) => waiting.push(pending),
                            Err(answer) => break answer,
                        }
                    };
                    number -= 1;
                    self.wait(attack, Err(busy));
                    for pending in waiting {
                        self.wait(attack, Ok(pending));
                    }
                }
                "too many bytes" => {
                    let title = "x".repeat(200);
                    let insert = |id| {
                        let id = from + number * 1_000 + id;
                        step(Op::Insert, self.space, id, Some(&title))
                    };
                    let steps = (0..1_000).map(insert).collect();
                    self.batch(attack, session, &mut number, steps);
                }
                "too many indexes, and others each time" => {
                    let orders = [["n", "title"], ["title", "n"], ["id", "n"], ["id", "title"]];
                    let indexes = orders.map(|columns| Index::new("tasks", &columns));
                    let open = |indexes: &[Index]| {
                        let package = Package {
                            indexes,
                            ..Package::default()
                        };
                        self.store.open_app(HOSTILE, package)
                    };
                    match open(&indexes) {
                        Err(Error::Index { .. }) => self.got(attack, "refused"),
                        other => panic!("{:?}", other.map(|_| ())),
                    }
                    let first = turn % 2;
                    open(&indexes[first..first + 3]).unwrap();
                    self.got(attack, "opened");
                    std::thread::sleep(Duration::from_millis(50));
                }
                other => panic!("{other}"),
            }
        }
    }
}

struct Test {
    store: Store,
    hostile: App,
    modest: App,
    space: u64,
    /// Of the last batch of the modest app.
    number: AtomicU64,
    round: AtomicU64,
    log: Arc<Mutex<Vec<String>>>,
    _dir: TempDir,
}

impl Test {
    fn new(name: &str, space: u64, query_open_time: Duration) -> Self {
        let dir = TempDir::new(name);
        let log = Arc::new(Mutex::new(Vec::new()));
        let to = Arc::clone(&log);
        let settings = Settings {
            query_open_time,
            // So that it is reached.
            app_bytes: 20 << 20,
            housekeeping_pause: Duration::from_millis(50),
            log: Arc::new(move |app, text| {
                if app == MODEST {
                    to.lock().unwrap().push(text.to_string());
                }
            }),
            ..Settings::default()
        };
        let store = Store::open_unsynced(&dir.0, schema(), ME.clone(), settings).unwrap();
        for space in [7, ITS_SPACE] {
            store
                .create_test_space(space, TestSpace::at(&Identity::for_tests(2), &ME))
                .unwrap();
            store
                .pretend_role(space, ME.person(), Some(Role::Writer))
                .unwrap();
        }
        let (queries, statements) = (queries(), statements(space));
        let package = Package {
            queries: &queries,
            statements: &statements,
            ..Package::default()
        };
        let hostile = store.install(HOSTILE, &grant(), package).unwrap();
        let count = Query::new("SELECT n FROM tasks WHERE space = 7 AND id = 1", &[]);
        let package = Package {
            queries: &[count],
            ..Package::default()
        };
        let modest = store.install(MODEST, &grant(), package).unwrap();
        let test = Self {
            store,
            hostile,
            modest,
            space,
            number: AtomicU64::new(0),
            round: AtomicU64::new(0),
            log,
            _dir: dir,
        };
        let title = "x".repeat(100);
        for from in (1..=ROWS).step_by(1_000) {
            let new = |id| step(Op::Insert, space, id, Some(&title));
            test.write((from..from + 1_000).map(new).collect());
        }
        if space != 7 {
            test.write(vec![step(Op::Insert, 7, 1, Some("x"))]);
        }
        test
    }

    /// As the modest app. Returns how long it took.
    fn write(&self, steps: Vec<BatchStep>) -> Duration {
        let number = self.number.fetch_add(1, Ordering::Relaxed) + 1;
        let begin = Instant::now();
        let answer = self.modest.submit(1, number, ChangeBatch { steps });
        let answer = answer.and_then(Pending::wait);
        let took = begin.elapsed();
        assert!(
            matches!(answer, Ok(Submitted::Committed { .. })),
            "{answer:?} for batch {number}: {:?}",
            self.log.lock().unwrap()
        );
        took
    }

    /// Ten batches and queries per second for so long. Returns the longest time of each.
    fn writes(&self, time: Duration) -> [Duration; 2] {
        let mut longest = [Duration::ZERO; 2];
        let begin = Instant::now();
        for turn in 0.. {
            let next = begin + Duration::from_millis(100) * turn;
            if next > begin + time {
                break;
            }
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            let took = self.write(vec![step(Op::Update, 7, 1, None)]);
            longest[0] = longest[0].max(took);
            let begin = Instant::now();
            let mut rows = self.modest.query(0, &[], u64::MAX).unwrap();
            while let Some(batch) = rows.next_batch() {
                batch.unwrap();
            }
            longest[1] = longest[1].max(begin.elapsed());
        }
        longest
    }

    /// The modest app writes during these attacks. Returns what the hostile app got.
    fn during(&self, attacks: &[&'static str], time: Duration) -> Got {
        /// Also if the modest app fails, or the others would never end.
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let (stop, answers) = (AtomicBool::new(false), Answers::default());
        let hostile = Hostile {
            store: &self.store,
            app: &self.hostile,
            space: self.space,
            round: self.round.fetch_add(1, Ordering::Relaxed),
            attacks,
            stop: &stop,
            answers: &answers,
        };
        let [write, query] = std::thread::scope(|scope| {
            let _stop = Stop(&stop);
            for attack in attacks {
                let hostile = &hostile;
                scope.spawn(move || hostile.attack(attack));
            }
            self.writes(time)
        });
        let got = answers.into_inner().unwrap();
        println!("{attacks:?}: longest write {write:?}, longest query {query:?}");
        for ((attack, answer), count) in &got {
            println!("    {attack}: {count} x {answer}");
        }
        let limit = Settings::default().batch_time + COMMIT;
        assert!(write < limit, "a write took {write:?} during {attacks:?}");
        got
    }
}

type Got = BTreeMap<(&'static str, String), u64>;

/// Without optimization, a large sort takes longer than a query may.
const SORTED: &str = if cfg!(debug_assertions) {
    "Err(Timeout)"
} else {
    "Ok(())"
};

/// What the app must get, so that the attack has reached the limit.
const LIMITS: [(&str, &str); 15] = [
    ("endless query", "Err(Timeout)"),
    ("query with much memory", "Err(TooLarge)"),
    ("large sorts", SORTED),
    ("queries that nobody reads", "Busy"),
    ("batch with too many rows", "Ok(Rejected(TooLarge))"),
    ("batches with many rows", "Committed"),
    ("endless statement", "Ok(Rejected(Timeout))"),
    ("endless preview", "Timeout"),
    ("statement with much memory", "Ok(Rejected(TooLarge))"),
    ("batches without waiting", "Busy"),
    ("batches without waiting", "Committed"),
    ("too many bytes", "Committed"),
    ("too many bytes", "Ok(Rejected(Full))"),
    ("too many indexes, and others each time", "refused"),
    ("too many indexes, and others each time", "opened"),
];

#[test]
fn no_limit_can_be_exceeded_alone() {
    let test = Test::new("alone", ITS_SPACE, Duration::from_secs(5));
    let quiet = test.during(&[], Duration::from_secs(1));
    assert!(quiet.is_empty());
    for attack in ATTACKS {
        // A query may take 2 s, and on a busy computer a sort needs most of it.
        let time = Duration::from_millis(if ["endless query", "large sorts"].contains(&attack) {
            2_500
        } else {
            1_000
        });
        let expected = || LIMITS.iter().filter(|(other, _)| *other == attack);
        let mut got = Got::new();
        // One round is enough in an optimized build.
        for _ in 0..10 {
            got.extend(test.during(&[attack], time));
            if expected().all(|(_, answer)| got.contains_key(&(attack, answer.to_string()))) {
                break;
            }
        }
        for (_, answer) in expected() {
            assert!(
                got.contains_key(&(attack, answer.to_string())),
                "{attack}: {got:?}"
            );
        }
    }
}

/// Each query ends after 5 s here, and the apps write in different spaces. Otherwise see the next
/// test.
#[test]
fn a_hostile_app_does_not_stop_another_one() {
    let test = Test::new("together", ITS_SPACE, Duration::from_secs(5));
    let got = test.during(&ATTACKS, Duration::from_secs(10));
    for attack in ATTACKS {
        assert!(
            got.keys().any(|(other, _)| *other == attack),
            "{attack}: {got:?}"
        );
    }
}

/// Each of them uses all of the time that a batch may have. Whoever has short ones only waits for the
/// one that is running.
#[test]
fn several_hostile_apps_do_not_add_up() {
    let test = Test::new("several", ITS_SPACE, Duration::from_secs(5));
    let statements = statements(ITS_SPACE);
    let package = Package {
        statements: &statements,
        ..Package::default()
    };
    let install = |no: u64| {
        test.store
            .install(AppId(10 + no), &grant(), package)
            .unwrap()
    };
    let apps: Vec<_> = (0..4).map(install).collect();
    let stop = AtomicBool::new(false);
    let longest = std::thread::scope(|scope| {
        for app in &apps {
            // Two sessions, so that the next batch waits already.
            for session in 1..=2 {
                let stop = &stop;
                scope.spawn(move || {
                    let endless = || BatchStep::Sql {
                        statement: 0,
                        params: vec![],
                    };
                    for number in 1.. {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let steps = vec![endless()];
                        let sent = app.submit(session, number, ChangeBatch { steps });
                        let _ = sent.and_then(Pending::wait);
                    }
                });
            }
        }
        // Until the store knows them.
        std::thread::sleep(Duration::from_secs(3));
        let writes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Each of the 20 writes can wait for a whole batch.
            test.writes(Duration::from_secs(2))
        }));
        stop.store(true, Ordering::Relaxed);
        writes
    });
    let [longest, _] = longest.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    println!("longest write during four hostile apps: {longest:?}");
    let limit = Settings::default().batch_time + COMMIT;
    assert!(longest < limit, "{longest:?}");
}

/// Whoever always has a query open holds back neither a new log nor the removal of an index.
#[test]
fn overlapping_queries_do_not_hold_back_housekeeping() {
    const LOG: u64 = 1 << 20;
    let dir = TempDir::new("overlapping");
    let settings = || Settings {
        batch_rate: Rate {
            per_second: 1_000_000,
            burst: 1_000_000,
        },
        housekeeping_pause: Duration::from_millis(50),
        max_log_bytes: LOG,
        ..Settings::default()
    };
    let store = Store::open_unsynced(&dir.0, schema(), ME.clone(), settings()).unwrap();
    store
        .create_test_space(7, TestSpace::at(&Identity::for_tests(2), &ME))
        .unwrap();
    store
        .pretend_role(7, ME.person(), Some(Role::Writer))
        .unwrap();
    let titles = [Query::new("SELECT id, title FROM tasks", &[])];
    let hostile = store.install(HOSTILE, &grant(), &titles).unwrap();
    let modest = store.install(MODEST, &grant(), &[]).unwrap();
    let number = AtomicU64::new(0);
    let write = |op: Op, ids: std::ops::Range<u64>, title: &str| {
        let steps = ids.map(|id| step(op, 7, id, Some(title))).collect();
        let number = number.fetch_add(1, Ordering::Relaxed) + 1;
        let begin = Instant::now();
        let answer = modest.submit(1, number, ChangeBatch { steps });
        let answer = answer.and_then(Pending::wait);
        assert!(
            matches!(answer, Ok(Submitted::Committed { .. })),
            "{answer:?}"
        );
        begin.elapsed()
    };
    let title = "x".repeat(100);
    for from in (1..=10_000).step_by(1_000) {
        write(Op::Insert, from..from + 1_000, &title);
    }
    let log = || dir.0.join("wal.log").metadata().unwrap().len();
    let open = |columns: &[&str]| {
        let index = [Index::new("tasks", columns)];
        let package = Package {
            queries: &titles,
            indexes: &index,
            ..Package::default()
        };
        drop(store.open_app(HOSTILE, package).unwrap());
    };
    let wait = |what: &str, ready: &dyn Fn() -> bool| {
        let begin = Instant::now();
        while !ready() {
            let kept = store.housekeeping();
            assert!(
                begin.elapsed() < Duration::from_secs(20),
                "{what}: {kept:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    };

    let (stop, turns) = (AtomicBool::new(false), AtomicU64::new(0));
    std::thread::scope(|scope| {
        // Each query begins before the one before it ends.
        let reading = scope.spawn(|| {
            let begin = || {
                let mut rows = hostile.query(0, &[], 1).unwrap();
                let first = rows.next_batch().unwrap().unwrap().num_rows();
                (rows, first)
            };
            let mut open = begin();
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                let next = begin();
                let (mut rows, mut count) = std::mem::replace(&mut open, next);
                rows.allow(u64::MAX);
                while let Some(batch) = rows.next_batch() {
                    count += batch.unwrap().num_rows();
                }
                assert_eq!(count, 10_000);
                turns.fetch_add(1, Ordering::Relaxed);
            }
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            wait("no query", &|| turns.load(Ordering::Relaxed) > 0);
            let before = turns.load(Ordering::Relaxed);
            let (mut shorter, mut longest, mut last) = (0, 0, log());
            let mut slowest = Duration::ZERO;
            for round in 0..200 {
                if round % 50 == 0 {
                    let dropped = store.housekeeping().indexes_dropped;
                    let columns = [["n", "title"], ["title", "n"]][round / 50 % 2];
                    open(&columns);
                    if round > 0 {
                        let gone = || store.housekeeping().indexes_dropped > dropped;
                        wait("the old index stays", &gone);
                    }
                }
                let from = round as u64 % 20 * 500 + 1;
                let title = format!("{round:0>100}");
                slowest = slowest.max(write(Op::Update, from..from + 500, &title));
                let now = log();
                shorter += u32::from(now < last);
                longest = longest.max(now);
                last = now;
                std::thread::sleep(Duration::from_millis(5));
            }
            let turns = turns.load(Ordering::Relaxed) - before;
            println!(
                "{turns} overlapping queries, {shorter} new logs, the longest had {longest} \
                 bytes, the longest write took {slowest:?}"
            );
            assert!(turns >= 5 && shorter >= 5);
            // About 500 KB for each of 200 batches would otherwise come together.
            assert!(longest < 16 * LOG);
            assert!(slowest < Settings::default().batch_time + COMMIT);

            // Whoever has written something still needs the log, as long as this is not over.
            let writing = store.run_unlimited(Box::new(|db| {
                let mut txn = db.begin_owned_txn();
                let row = vec![fdb::Value::UInt64(99), fdb::Value::UInt64(1)];
                let table = db.table_id("frt_usage")?;
                txn.insert(table, row).map(|_| txn)
            }));
            let writing = writing.unwrap().unwrap();
            let checkpoints = store.housekeeping().checkpoints;
            let mut round = 0;
            while log() < 6 * LOG {
                assert!(round < 1_000, "the log is lost");
                write(Op::Update, 1..501, &format!("{round:0>99}y"));
                round += 1;
            }
            wait("no checkpoint", &|| {
                store.housekeeping().checkpoints > checkpoints + 1
            });
            assert!(log() >= 6 * LOG);
            drop(writing);
            wait("the log stays long", &|| log() < LOG);
            write(Op::Update, 1..501, &title);
        }));
        stop.store(true, Ordering::Relaxed);
        reading.join().unwrap();
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    });

    // Without the queries, everything is cleaned and the store goes to sleep.
    drop((hostile, modest));
    wait("no rest", &|| store.is_quiet());
    let kept = store.housekeeping();
    assert_eq!(kept.last_error, None);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(store.housekeeping(), kept);
    assert!(log() < LOG);
    drop(store);
    let store = Store::open_unsynced(&dir.0, schema(), ME.clone(), settings()).unwrap();
    let app = store.open_app(HOSTILE, &titles).unwrap();
    let mut rows = app.query(0, &[], u64::MAX).unwrap();
    let batches = std::iter::from_fn(|| rows.next_batch());
    let count: usize = batches.map(|batch| batch.unwrap().num_rows()).sum();
    assert_eq!(count, 10_000);
}

/// All attacks of one app with the usual settings and in one space.
#[test]
fn a_hostile_app_does_not_stop_another_one_in_its_space() {
    let test = Test::new("space", 7, Settings::default().query_open_time);
    test.during(&ATTACKS, Duration::from_secs(40));
}

/// The other app follows ten overlapping lists. All ten must report exactly the edit just
/// submitted, even while the first app exhausts its own limits.
#[test]
fn hostile_live_queries_do_not_interrupt_another_group() {
    use frt_ipc::AppLoop;
    use frt_store::bundle::Change;
    use frt_store::client::{Host, connect};
    use std::sync::mpsc::channel;

    let test = Test::new("live", 7, Settings::default().query_open_time);
    let list = Query::new(
        "SELECT id, title FROM tasks WHERE space = 7 AND id <= $1",
        &[ColumnType::UInt64],
    );
    let open = |id, live: &[Query]| {
        test.store
            .open_app(
                id,
                Package {
                    live,
                    ..Package::default()
                },
            )
            .unwrap()
    };
    let modest = open(MODEST, std::slice::from_ref(&list));
    let (wake, ready) = channel();
    let modest = modest
        .open_group(move || {
            let _ = wake.send(());
        })
        .unwrap();
    let take = || {
        ready.recv_timeout(Duration::from_secs(10)).unwrap();
        modest.take().unwrap().parts
    };
    let mut ids = Vec::new();
    for n in 1..=10 {
        let id = modest.add(0, &[Value::UInt64(n)]).unwrap();
        let parts = take();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].live, id);
        assert!(matches!(parts[0].change, Change::Snapshot(_)));
        ids.push(id);
    }
    let mut longest = Duration::ZERO;
    let mut turn = 0;
    let mut edit = || {
        turn += 1;
        let title = format!("edit {turn}");
        let took = test.write(vec![step(Op::Update, 7, 1, Some(&title))]);
        longest = longest.max(took);
        assert!(took < Duration::from_millis(800), "write took {took:?}");
        let parts = take();
        assert_eq!(parts.len(), ids.len());
        for (part, id) in parts.iter().zip(&ids) {
            assert_eq!(part.live, *id);
            let Change::Delta(batch) = &part.change else {
                panic!("unexpected change: {:?}", part.change);
            };
            let mut rows = Vec::new();
            batch.append_rows(&mut rows).unwrap();
            let weights = batch.weights_slice().unwrap();
            assert_eq!(rows.len(), 2);
            let added = weights.iter().position(|w| *w == 1).unwrap();
            assert_eq!(weights[1 - added], -1);
            assert_eq!(rows[added][1], fdb::Value::VarChar(title.clone()));
        }
    };
    let host = Host::start().unwrap();
    let driver = AppLoop::spawn(|| ()).unwrap();
    let join = Query::new(
        "SELECT a.id, b.title FROM tasks a JOIN tasks b ON a.id = b.id AND a.space = b.space WHERE a.id >= $1",
        &[ColumnType::UInt64],
    );
    let fails = Query::new("SELECT 1 / (id - 30000) AS n FROM tasks", &[]);
    let app = Arc::new(open(HOSTILE, &[list, fails]));
    let (db, hostile) = connect(&driver, host.sockets(&app).unwrap());
    // Change the range continually, without releasing any of the snapshots. A snapshot of
    // almost the whole table takes over 2 MiB.
    let range = hostile.add(0, &[Value::UInt64(ROWS)]).unwrap();
    let mut held = 0;
    'ranges: for n in 0..60 {
        let start = Instant::now();
        edit();
        loop {
            let parts = hostile.take(&[]).unwrap().parts;
            if let Some(part) = parts.iter().find(|p| !matches!(p.change, Change::Delta(_))) {
                assert_eq!(part.live, range);
                match &part.change {
                    Change::Snapshot(rows) => held += rows.len(),
                    Change::Ended(Answer::TooLarge) => break 'ranges,
                    other => panic!("{other:?}"),
                }
                hostile
                    .change(range, &[Value::UInt64(ROWS - n - 1)])
                    .unwrap();
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(100).saturating_sub(start.elapsed()));
    }
    assert!(held > 10);
    assert_eq!(
        hostile.change(range, &[Value::UInt64(1)]),
        Err(Answer::NotFound)
    );
    hostile.close();
    db.close();
    db.wait_closed();
    let start = Instant::now();
    while host.count() != 0 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1));
    }

    // Two failures of the same view. Remove the offending row before asking for the reset.
    let group = app.open_group(|| ()).unwrap();
    let failing = group.add(1, &[]).unwrap();
    let next = || {
        let start = Instant::now();
        loop {
            if let Some(part) = group.take().unwrap().parts.pop() {
                assert_eq!(part.live, failing);
                return part.change;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    assert!(matches!(next(), Change::Snapshot(_)));
    for round in 0..2 {
        test.write(vec![step(Op::Insert, 7, 30_000, Some("bad"))]);
        edit();
        test.write(vec![step(Op::Delete, 7, 30_000, None)]);
        match (round, next()) {
            (0, Change::Snapshot(_)) | (1, Change::Ended(Answer::Invalid)) => {}
            other => panic!("{other:?}"),
        }
    }
    drop(group);

    // A separate installation has no pause from the failures above. Ask for 100 distinct
    // expensive views, then never take a bundle.
    let joins = test
        .store
        .install(
            AppId(3),
            &grant(),
            Package {
                live: &[join],
                ..Package::default()
            },
        )
        .unwrap();
    let group = joins.open_group(|| ()).unwrap();
    for n in 1..=100 {
        group.add(0, &[Value::UInt64(n)]).unwrap();
    }
    assert_eq!(group.add(0, &[Value::UInt64(101)]), Err(Answer::Busy));
    let start = Instant::now();
    for n in 0..30 {
        std::thread::sleep(
            (start + Duration::from_millis(100 * n)).saturating_duration_since(Instant::now()),
        );
        edit();
    }
    println!("longest of {turn} writes under live load: {longest:?}");
}
