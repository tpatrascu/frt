//! Times of the app library: live tables, views and commands (`plans/app_a1_plan.md`, phase G).
//!
//! Run it on an idle computer. It takes about a minute:
//!   cargo run --locked --release -p frt-sim --example app_times
//!
//! Every time is the median of many rounds, with the slowest of 20 behind it. Making the bundles is
//! not included. The store does not wait for the disk.

use std::cell::Cell;
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use arrow_array::{BooleanArray, Int64Array, RecordBatch, StringViewArray, UInt64Array};
use arrow_schema::SchemaRef;
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::Value;
use frt_app::store_backend::{StoreBackend, StorePackage};
use frt_app::{
    Backend, Batch, BatchId, Bundle, Change, Command, Input, LiveTable, LocalViewSet, Query,
    SourceId, Stage, StageOverlay, StagedRow, TableKey, Version, ViewQuery, command, execute,
};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::limits::Rate;
use frt_store::own::{Identity, Person, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table};
use frt_sync::tx_fdb::Defaults;

mod schema {
    frt_app::schema!("examples/measure/app_times.sql");
}

mod queries {
    frt_app::queries! {
        #![schema = "examples/measure/app_times.sql"]

        live_query! {
            Tasks() -> TaskRow { key: (space, id), order: votes }
            = "SELECT space, id, list, title, done, votes FROM tasks"
        }

        live_query! {
            Lists() -> ListRow { key: id } = "SELECT id, name FROM lists WHERE space = 1"
        }

        local_view! {
            Found(text: String) -> FoundRow { key: (space, id), order: votes }
            = "SELECT space, id, title, votes FROM Tasks WHERE title ILIKE '%' || $text || '%'"
        }

        local_view! {
            Open() -> OpenRow { key: (space, id), order: votes }
            = "SELECT space, id, title, votes FROM Tasks WHERE NOT done"
        }

        local_view! {
            PerList() -> PerListRow { key: list }
            = "SELECT list, count(*) AS n, sum(votes) AS votes FROM Tasks GROUP BY list"
        }

        local_view! {
            Top() -> TopRow { key: (space, id), order: votes }
            = "SELECT space, id, title, votes FROM Tasks ORDER BY votes DESC, space, id LIMIT 50"
        }

        local_view! {
            Named() -> NamedRow { key: (space, id), order: votes }
            = "SELECT t.space, t.id, t.title, t.votes, l.name
               FROM Tasks t JOIN Lists l ON l.id = t.list"
        }

        local_view! {
            FoundTotal() -> FoundTotalRow { key: () }
            = "SELECT count(*) AS n, sum(votes) AS votes FROM Found"
        }
    }
}

use queries::*;
use schema::*;

#[command]
fn nothing(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    black_box(tx.tasks().get(id)?.done());
    Ok(())
}

#[command]
fn rename(tx: &mut Stage, id: TaskId, title: String) -> frt_app::Result {
    let is_same = tx.tasks().get(id)?.title() == title;
    frt_app::ensure!(!is_same, "it has this title already");
    tx.tasks().update(id, |t| t.title(title))
}

#[command]
fn vote(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    tx.tasks().add(id, |t| t.votes(), 1)
}

#[command(schema = "examples/measure/app_times.sql")]
fn vote_in_sql(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    tx.sql("UPDATE tasks SET votes = votes + 1 WHERE space = $id.space AND id = $id.id")
}

/// xorshift, so that each run does the same.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

/// Runs a step often. Preparing it does not count.
fn times<T>(rounds: usize, mut prepare: impl FnMut() -> T, mut run: impl FnMut(T)) -> Times {
    let times = (0..rounds).map(|_| {
        let input = prepare();
        let start = Instant::now();
        run(input);
        start.elapsed()
    });
    Times::new(times.collect())
}

struct Times {
    median: Duration,
    slow: Duration,
}

impl Times {
    fn new(mut times: Vec<Duration>) -> Self {
        times.sort();
        Self {
            median: times[times.len() / 2],
            slow: times[times.len() * 19 / 20],
        }
    }
}

fn text(time: Duration) -> String {
    let us = time.as_secs_f64() * 1e6;
    match us {
        0.0..1.0 => format!("{us:.3} µs"),
        1.0..100.0 => format!("{us:.1} µs"),
        100.0..1_000.0 => format!("{us:.0} µs"),
        1_000.0..100_000.0 => format!("{:.2} ms", us / 1e3),
        _ => format!("{:.0} ms", us / 1e3),
    }
}

impl std::fmt::Display for Times {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cell = format!("{} ({})", text(self.median), text(self.slow));
        f.pad(&cell)
    }
}

/// A row of `tasks`. The title has 20 to 40 bytes, and a tenth of them contains "milk".
#[derive(Clone)]
struct Task {
    id: u64,
    title: String,
    done: bool,
    votes: i64,
}

fn task(random: &mut Random, id: u64) -> Task {
    let what = match random.below(10) {
        0 => "Buy milk",
        1 => "Paint the kitchen",
        _ => "Call somebody",
    };
    Task {
        id,
        title: format!("{what} before {:012}", random.below(1_000_000_000)),
        done: random.below(4) == 0,
        votes: random.next() as i64 >> 20,
    }
}

/// Rows as they come from the store, with -1 for removed ones.
fn batch(no: u64, rows: &[(&Task, i64)]) -> Batch {
    let columns: Vec<arrow_array::ArrayRef> = vec![
        Arc::new(UInt64Array::from_iter_values(rows.iter().map(|_| 1))),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|(t, _)| t.id),
        )),
        Arc::new(UInt64Array::from_iter_values(
            rows.iter().map(|(t, _)| t.id % 50),
        )),
        Arc::new(StringViewArray::from_iter_values(
            rows.iter().map(|(t, _)| &t.title),
        )),
        Arc::new(BooleanArray::from_iter(
            rows.iter().map(|(t, _)| Some(t.done)),
        )),
        Arc::new(Int64Array::from_iter_values(
            rows.iter().map(|(t, _)| t.votes),
        )),
    ];
    static SCHEMA: OnceLock<SchemaRef> = OnceLock::new();
    let schema = SCHEMA.get_or_init(|| {
        let empty = Tasks::INFO.table().batch(Vec::new());
        empty.expect("no rows").schema()
    });
    let batch =
        RecordBatch::try_new(Arc::clone(schema), columns).expect("the columns of the query");
    let weights = Int64Array::from_iter_values(rows.iter().map(|(_, weight)| *weight));
    let rows = ExecBatch::with_weights(batch, weights).expect("one weight for each row");
    Batch::shared(BatchId(no), rows)
}

/// All rows, and changes of them.
struct Data {
    random: Random,
    rows: Vec<Task>,
    version: u64,
}

impl Data {
    fn new(count: usize) -> Self {
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        let rows = (0..count as u64).map(|id| task(&mut random, id)).collect();
        Self {
            random,
            rows,
            version: 1,
        }
    }

    fn snapshot(&mut self) -> Bundle {
        self.version += 1;
        // The store sends at most 8,192 rows at once.
        let all: Vec<_> = self.rows.iter().map(|row| (row, 1)).collect();
        let batches = all.chunks(8_192).map(|rows| batch(self.version, rows));
        Bundle {
            version: Version(self.version),
            change: Change::Snapshot(batches.collect()),
        }
    }

    /// New values for some rows. With `moves`, each gets another place in the list.
    fn change(&mut self, count: usize, moves: bool) -> Bundle {
        self.version += 1;
        // Different rows, spread over the whole table.
        let (len, first) = (self.rows.len(), self.random.below(self.rows.len()));
        let places: Vec<_> = (0..count)
            .map(|no| (first + no * (len / count)) % len)
            .collect();
        let old: Vec<_> = places.iter().map(|&at| self.rows[at].clone()).collect();
        for &at in &places {
            let new = task(&mut self.random, at as u64);
            let votes = if moves {
                new.votes
            } else {
                self.rows[at].votes
            };
            self.rows[at] = Task { votes, ..new };
        }
        let new = places.iter().map(|&at| (&self.rows[at], 1));
        let rows: Vec<_> = old.iter().map(|row| (row, -1)).chain(new).collect();
        let batches = rows.chunks(8_192).map(|rows| batch(self.version, rows));
        Bundle {
            version: Version(self.version),
            change: Change::Delta(batches.collect()),
        }
    }
}

fn live_tables() {
    println!("LiveTable, median (slowest of 20)");
    println!(
        "{:>9} {:>20} {:>20} {:>20} {:>20} {:>20}",
        "rows", "snapshot", "1 row", "100 rows", "1,000 rows", "10,000 rows"
    );
    for count in [2_000, 10_000, 100_000, 1_000_000] {
        let mut data = Data::new(count);
        let mut table = LiveTable::<Tasks>::new();
        let rounds = if count > 100_000 { 5 } else { 20 };
        let snapshot = times(
            rounds,
            || data.snapshot(),
            |bundle| {
                table = {
                    let mut table = LiveTable::new();
                    table.apply_bundle(bundle).expect("a correct snapshot");
                    table
                }
            },
        );
        for moves in [true, false] {
            let mut cells = Vec::new();
            for changed in [1, 100, 1_000, 10_000] {
                if changed > count {
                    continue;
                }
                let rounds = if changed < 10_000 { 200 } else { 20 };
                cells.push(times(
                    rounds,
                    || data.change(changed, moves),
                    |bundle| {
                        table.apply_bundle(bundle).expect("a correct change");
                        black_box(table.take_released());
                    },
                ));
            }
            let name = if moves {
                count.to_string()
            } else {
                "same place".into()
            };
            let first = if moves {
                snapshot.to_string()
            } else {
                String::new()
            };
            print!("{name:>9} {first:>20}");
            cells.iter().for_each(|cell| print!(" {cell:>20}"));
            println!();
        }
        table.check().expect("the table is correct");

        // Too short to measure one by one.
        let places: Vec<_> = (0..10_000).map(|_| data.random.below(count)).collect();
        let keys = places.iter().map(|&at| *table.key_at(at).expect("a row"));
        let keys: Vec<_> = keys.collect();
        let each = |run: &dyn Fn(usize)| {
            let all = times(20, || (), |()| (0..places.len()).for_each(run));
            text(all.median / places.len() as u32)
        };
        let at = each(&|no| _ = black_box(table.at(places[no]).map(|row| row.votes())));
        let position = each(&|no| _ = black_box(table.position_of(&keys[no])));
        let get = each(&|no| _ = black_box(table.get(&keys[no]).map(|row| row.votes())));
        println!(
            "{:>9} at a position {at}, position of a key {position}, by key {get}",
            ""
        );
    }
    println!();
}

/// One row more is gone, and less than a quarter of a batch is in use: the rest is copied.
fn compaction() {
    let mut data = Data::new(100_000);
    let removed = |rows: &[Task], version| Bundle {
        version: Version(version),
        change: Change::Delta(vec![batch(
            version,
            &rows.iter().map(|row| (row, -1)).collect::<Vec<_>>(),
        )]),
    };
    let mut last = |before: usize| {
        times(
            20,
            || {
                let mut table = LiveTable::<Tasks>::new();
                table.apply_bundle(data.snapshot()).expect("a snapshot");
                let first = removed(&data.rows[..before], data.version);
                table.apply_bundle(first).expect("a correct change");
                (table, removed(&data.rows[before..=before], data.version))
            },
            |(mut table, bundle)| {
                table.apply_bundle(bundle).expect("a correct change");
                // Giving back the table does not count.
                std::mem::forget(table);
            },
        )
    };
    println!("Remove a row of 100,000, median (slowest of 20)");
    println!("the batch stays          {}", last(6_143));
    println!("2,047 rows are copied    {}\n", last(6_144));
}

/// What the user waits for when they search for the first time.
fn first_view() {
    let mut set = LocalViewSet::new();
    let tasks = set.add_source(Tasks {});
    let mut update = set.update(Version(1)).expect("a new version");
    update.bundle(&tasks, Data::new(10_000).snapshot().change);
    update.finish();
    println!("The first views of the program, over 10,000 rows");
    for text in ["milk", "kitchen", "call"] {
        let query = Found { text: text.into() };
        let start = Instant::now();
        let view = set.add_view(query, &[Input::from(&tasks)]);
        let time = start.elapsed();
        view.expect("a view");
        println!("ILIKE '%{text}%' {}", crate::text(time));
    }
    println!();
}

/// A set with 10,000 tasks in 50 lists.
struct Views {
    data: Data,
    set: LocalViewSet,
    tasks: SourceId<Tasks>,
    lists: SourceId<Lists>,
}

impl Views {
    fn new() -> Self {
        let mut data = Data::new(10_000);
        let mut set = LocalViewSet::new();
        let tasks = set.add_source(Tasks {});
        let lists = set.add_source(Lists {});
        let names = (0..50u64).map(|id| {
            let name = Value::VarChar(format!("List {id}"));
            vec![Value::UInt64(id), name]
        });
        let names = Lists::INFO.table().batch(names).expect("rows of lists");
        let bundle = data.snapshot();
        let mut update = set.update(bundle.version).expect("a new version");
        update.bundle(&tasks, bundle.change);
        update.bundle(&lists, Change::Snapshot(vec![ExecBatch::new(names).into()]));
        update.finish();
        Self {
            data,
            set,
            tasks,
            lists,
        }
    }

    fn change(&mut self, rows: usize) -> Times {
        let Self {
            data, set, tasks, ..
        } = self;
        times(
            200,
            || data.change(rows, true),
            |bundle| {
                let mut update = set.update(bundle.version).expect("a new version");
                update.bundle(tasks, bundle.change);
                black_box(update.finish());
            },
        )
    }

    /// A form changes a title, again and again.
    fn stage(&mut self) -> Times {
        let version = self.set.version();
        let (random, set) = (&mut self.data.random, &mut self.set);
        let result = times(
            200,
            || {
                let title = format!("Buy milk {}", random.next());
                let title = Value::VarChar(title);
                let mut overlay = StageOverlay::default();
                let row = StagedRow::Updated {
                    set: vec![(3, title)],
                    add: Vec::new(),
                };
                overlay.change(&TaskId::TABLE, &TaskId { space: 1, id: 7 }.values(), row);
                overlay
            },
            |overlay| {
                let mut update = set.update(version).expect("the same version");
                update.staged(overlay);
                black_box(update.finish());
            },
        );
        let mut update = set.update(version).expect("the same version");
        update.staged(StageOverlay::default());
        update.finish();
        result
    }
}

fn views() {
    println!("Views over 10,000 rows, with their live query, median (slowest of 20)");
    println!(
        "{:<20} {:>20} {:>20} {:>20} {:>20} {:>9}",
        "", "create", "1 row", "100 rows", "1 staged row", "memory"
    );
    let mut views = Views::new();
    let (one, many, staged) = (views.change(1), views.change(100), views.stage());
    let name = "only the live query";
    println!("{name:<20} {:>20} {one:>20} {many:>20} {staged:>20}", "");
    view("ILIKE, 1,000 rows", milk());
    let most = Found {
        text: "call".into(),
    };
    view("ILIKE, 8,000 rows", most);
    view("filter", Open {});
    view("sums of 50 groups", PerList {});
    view("LIMIT 50", Top {});
    view("join with 50 lists", Named {});
    view("total of ILIKE", FoundTotal {});
    println!();
}

fn milk() -> Found {
    Found {
        text: "milk".into(),
    }
}

fn view<R: ViewQuery + Clone>(name: &str, query: R) {
    let mut views = Views::new();
    let reads = |name| R::INFO.sources.iter().any(|source| source.name == name);
    let mut inputs = Vec::new();
    if reads("tasks") {
        inputs.push(Input::from(&views.tasks));
    }
    if reads("lists") {
        inputs.push(Input::from(&views.lists));
    }
    if reads("found") {
        let tasks = Input::from(&views.tasks);
        let found = views.set.add_view(milk(), &[tasks]).expect("a view");
        inputs.push(Input::from(&found));
    }
    let create = (0..20).map(|_| {
        let query = query.clone();
        let start = Instant::now();
        let id = views.set.add_view(query, &inputs).expect("a view");
        let time = start.elapsed();
        views.set.remove_view(id).expect("nothing reads it");
        time
    });
    let create = Times::new(create.collect());
    let id = views.set.add_view(query, &inputs).expect("a view");
    let (one, many, staged) = (views.change(1), views.change(100), views.stage());
    let table = views.set.view(&id);
    table.check().expect("the view is correct");
    let mib = table.state_bytes() as f64 / f64::from(1 << 20);
    println!("{name:<20} {create:>20} {one:>20} {many:>20} {staged:>20} {mib:>5.1} MiB");
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store_schema() -> StoreSchema {
    let column = |name: &str, ty| Column {
        name: name.into(),
        ty,
        nullable: false,
        indexable: true,
    };
    let text = ColumnType::Text { max_bytes: 100 };
    let number = ColumnType::UInt64;
    let key = vec![ColumnNo(0), ColumnNo(1)];
    let tasks = Table {
        name: "tasks".into(),
        columns: vec![
            column("space", number),
            column("id", number),
            column("list", number),
            column("title", text),
            column("done", ColumnType::Bool),
            column("votes", ColumnType::Int64),
        ],
        key: key.clone(),
    };
    let lists = Table {
        name: "lists".into(),
        columns: vec![
            column("space", number),
            column("id", number),
            column("name", text),
        ],
        key,
    };
    let schema = Schema::new(vec![tasks, lists], vec![]).expect("a correct schema");
    StoreSchema::new(schema, Defaults::new()).expect("a correct schema")
}

fn commands() {
    let path = std::env::temp_dir().join(format!("frt_app_times_{}", std::process::id()));
    std::fs::create_dir_all(&path).expect("a directory for temporary files");
    let dir = TempDir(path);
    let me = Identity {
        device: DeviceKey::from_u64_id(1),
        person: Person(1),
    };
    let rate = Rate {
        per_second: 1_000_000,
        burst: 1_000_000,
    };
    let settings = Settings {
        batch_rate: rate,
        ..Settings::default()
    };
    let store = Store::open_unsynced(&dir.0, store_schema(), me, settings).expect("a store");
    let tables = schema::TABLES.iter().map(|table| {
        let names = table.columns.iter().map(|column| column.name.to_owned());
        let names: Vec<_> = names.collect();
        TableGrant {
            table: table.name.into(),
            update: names[2..].to_vec(),
            insert: names.clone(),
            read: names,
            delete: true,
            condition: None,
        }
    });
    let grant = Grant {
        spaces: None,
        tables: tables.collect(),
        limits: Limits::default(),
    };
    let infos = [Nothing::INFO, Rename::INFO, Vote::INFO, VoteInSql::INFO];
    let package = StorePackage::new(schema::TABLES, &[Tasks::INFO], &infos);
    let app = store.install(AppId(1), &grant, package.for_store());
    let app = app.expect("the app fits the store");
    store.create_space(1, me.device).expect("a new space");
    store
        .set_role(1, me.person, Some(Role::Writer))
        .expect("a role");
    let backend: Arc<dyn Backend> = Arc::new(StoreBackend::new(app, package, 1));

    let mut random = Random(7);
    let rows: Vec<_> = (0..10_000).map(|id| task(&mut random, id)).collect();
    for rows in rows.chunks(1_000) {
        let mut stage = Stage::new(Arc::clone(&backend));
        for row in rows {
            let new = NewTask::new(1, row.id, 1, row.title.clone(), row.done, 0);
            stage.tasks().insert(new).expect("a new row");
        }
        stage.commit().expect("the rows are saved");
    }

    println!("Commands with 10,000 rows in the store, without waiting for the disk");
    // Another row each time, spread over the table.
    let last = Cell::new(0);
    let id = || {
        last.set((last.get() + 7_919) % 10_000);
        TaskId {
            space: 1,
            id: last.get(),
        }
    };
    let run = |name: &str, time: Times| println!("{name:<34} {time:>20}");
    const ROUNDS: usize = 500;
    run(
        "read one row",
        times(ROUNDS, id, |id| {
            execute(&backend, &Nothing { id }).expect("a row");
        }),
    );
    let mut no = 0;
    let mut renamed = || {
        no += 1;
        let title = format!("Another title {no}");
        Rename { id: id(), title }
    };
    run(
        "read, check and update by key",
        times(ROUNDS, &mut renamed, |command| {
            execute(&backend, &command).expect("no conflict");
        }),
    );
    run(
        "add by key",
        times(ROUNDS, id, |id| {
            execute(&backend, &Vote { id }).expect("no conflict");
        }),
    );
    run(
        "add in SQL",
        times(ROUNDS, id, |id| {
            execute(&backend, &VoteInSql { id }).expect("no conflict");
        }),
    );

    // The same without a store: what the library itself needs.
    struct Fast(Vec<Value>);
    impl Backend for Fast {
        fn get(
            &self,
            _: &'static frt_app::TableInfo,
            _: &[Value],
        ) -> Result<Option<Vec<Value>>, frt_app::StoreError> {
            Ok(Some(self.0.clone()))
        }

        fn submit(
            &self,
            batch: &frt_app::ChangeBatch,
        ) -> Result<frt_app::Submitted, frt_app::StoreError> {
            black_box(batch);
            Ok(frt_app::Submitted::Saved(Version(1)))
        }

        fn preview(
            &self,
            _: &frt_app::ChangeBatch,
        ) -> Result<frt_app::Previewed, frt_app::StoreError> {
            Ok(frt_app::Previewed::Changes(Vec::new()))
        }
    }
    let row = vec![
        Value::UInt64(1),
        Value::UInt64(1),
        Value::UInt64(1),
        Value::VarChar("Paint the kitchen".into()),
        Value::Bool(false),
        Value::Int64(0),
    ];
    let fast: Arc<dyn Backend> = Arc::new(Fast(row));
    run(
        "read, check and update, no store",
        times(ROUNDS, &mut renamed, |command| {
            execute(&fast, &command).expect("no conflict");
        }),
    );
}

fn main() {
    let start = Instant::now();
    first_view();
    live_tables();
    compaction();
    views();
    commands();
    println!("\n{:.0} s in all", start.elapsed().as_secs_f64());
}
