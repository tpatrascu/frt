//! Random changes for the views of an app, compared with fdb (`--test app-views`).
//!
//! A simple version of the rules says which rows each live query has with the staged changes on top.
//! They are in tables of a real database, which runs the SQL of each view over them. After every
//! step, the view must have the same rows, and must have reported exactly the rows that are
//! different. A part of the steps computes new parameters on a second thread, replaces all rows, or
//! lets a view fail.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, OnceLock};

use arrow_array::Int64Array;
use fdb::{Database, DbConfig, SqlResult, SqlSession};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::{OrdValue, Value};
use frt_app::{
    Batch, BatchId, Change, ChangedRow, Input, LiveQuery, LocalViewSet, NewRow, Report, SourceId,
    StageOverlay, StagedRow, TableKey, Version, ViewError, ViewId, ViewQuery, ViewState, Worker,
};

use crate::rng::Rng;
use crate::shorten::Seeded;
use crate::store::TempDir;

mod schema {
    frt_app::schema!("src/app_views.sql");
}

mod queries {
    frt_app::queries! {
        #![schema = "src/app_views.sql"]

        live_query! {
            Open(space: u64) -> OpenRow { key: id, order: votes }
            = "SELECT id, list, title, votes, upper(title) AS loud FROM tasks
               WHERE space = $space AND NOT done"
        }

        live_query! {
            Tasks() -> TaskRow { key: (space, id) }
            = "SELECT space, id, list, title, done, votes, weight FROM tasks"
        }

        live_query! {
            Lists(space: u64) -> ListRow { key: id, order: name }
            = "SELECT id, name FROM lists WHERE space = $space"
        }

        local_view! {
            Found(text: String) -> FoundRow { key: id, order: (title, votes) }
            = "SELECT id, title, votes, loud FROM Open WHERE title ILIKE '%' || $text || '%'"
        }

        local_view! {
            Between(least: i64, most: i64) -> BetweenRow { key: (space, id), order: weight }
            = "SELECT space, id, weight, votes * 2 AS twice FROM Tasks
               WHERE votes BETWEEN $least AND $most OR list IS NULL AND done"
        }

        local_view! {
            PerList() -> PerListRow { key: list, order: votes }
            = "SELECT list, count(*) AS n, sum(votes) AS votes, max(title) AS last,
                      bool_or(done) AS any_done
               FROM Tasks GROUP BY list"
        }

        local_view! {
            Top(least: i64) -> TopRow { key: (space, id), order: votes }
            = "SELECT space, id, votes, title FROM Tasks WHERE votes >= $least
               ORDER BY votes DESC, space, id LIMIT 4"
        }

        local_view! {
            Named(except: u64) -> NamedRow { key: (space, id) }
            = "SELECT t.space, t.id, t.title, l.name FROM Tasks t
               LEFT JOIN Lists l ON l.id = t.list AND l.id <> $except"
        }

        local_view! {
            Unused() -> UnusedRow { key: id }
            = "SELECT l.id, l.name FROM Lists l
               WHERE NOT EXISTS (SELECT 1 FROM Open o WHERE o.list = l.id)"
        }

        local_view! {
            Titles() -> TitleRow { key: title } = "SELECT DISTINCT title FROM Tasks"
        }

        local_view! {
            All() -> AllRow { key: (kind, id) }
            = "SELECT 'open' AS kind, id, title AS text FROM Open
               UNION ALL SELECT 'list', id, name FROM Lists"
        }

        // Fails if a row has no votes.
        local_view! {
            Share(of: i64) -> ShareRow { key: (space, id) }
            = "SELECT space, id, $of / votes AS share FROM Tasks"
        }

        // Its key is wrong if two tasks have the same list.
        local_view! {
            First() -> FirstRow { key: name }
            = "SELECT l.name, o.title FROM Lists l JOIN Open o ON o.list = l.id"
        }

        // Views over views.
        local_view! {
            FoundTotal() -> FoundTotalRow { key: () }
            = "SELECT count(*) AS n, sum(votes) AS votes, min(title) AS first FROM Found"
        }

        local_view! {
            Large() -> LargeRow { key: list } = "SELECT list, votes FROM PerList WHERE n > 1"
        }

        local_view! {
            Both() -> BothRow { key: id }
            = "SELECT f.id, f.title, t.any_done FROM Found f
               LEFT JOIN Open o ON o.id = f.id LEFT JOIN PerList t ON t.list = o.list"
        }

        local_view! {
            ShareTotal() -> ShareTotalRow { key: () } = "SELECT sum(share) AS shares FROM Share"
        }
    }
}

use queries::*;
use schema::{ListId, TaskId};

macro_rules! counts {
    ($($name:ident: $text:literal),* $(,)?) => {
        /// How often something happened.
        #[derive(Debug, Default)]
        pub struct Counts {
            pub steps: u64,
            $(pub $name: u64,)*
        }

        impl Counts {
            pub fn all(&self) -> Vec<(&'static str, u64)> {
                vec![$(($text, self.$name)),*]
            }

            fn add(&mut self, other: &Self) {
                self.steps += other.steps;
                $(self.$name += other.$name;)*
            }
        }
    };
}

counts! {
    compared: "results compared with fdb",
    saved: "saved changes",
    staged: "staged changes",
    commits: "areas committed",
    quiet_commits: "commits that changed no view",
    refused: "commits that conflict",
    cancels: "areas dropped",
    snapshots: "snapshots",
    resets: "resets",
    other_lists: "live queries with other parameters",
    params: "new parameters",
    prepared: "new parameters from the second thread",
    caught_up: "of them after other changes",
    outdated: "of them outdated",
    cancelled: "of them cancelled",
    failed: "views that failed",
    waited: "views that waited for others",
    rebuilt: "views built again",
    ended: "views that ended",
}

impl Counts {
    pub fn too_rare(&self) -> Vec<&'static str> {
        let rare = self.all().into_iter().filter(|(_, count)| *count < 50);
        rare.map(|(name, _)| name).collect()
    }
}

type Values = Vec<Value>;
/// The rows of a table or a query by key.
type Rows = BTreeMap<Vec<OrdValue>, Values>;

const TASKS: &str = "tasks";
const LISTS: &str = "lists";

/// A change of a row in an area.
#[derive(Debug, Clone)]
struct Staged {
    table: &'static str,
    key: Values,
    row: StagedRow,
}

fn sorted(values: &[Value]) -> Vec<OrdValue> {
    values.iter().cloned().map(OrdValue).collect()
}

fn text(text: &str) -> Value {
    Value::VarChar(text.into())
}

/// Do a change to a saved row, in the simplest way. `None` if the store would refuse it.
fn after(row: Option<Values>, change: &StagedRow) -> Option<Option<Values>> {
    match (row, change) {
        (None, StagedRow::Inserted(row)) => Some(Some(row.values().to_vec())),
        (Some(_), StagedRow::Deleted) => Some(None),
        (Some(row), StagedRow::Updated { set, add }) => Some(Some(patched(row, set, add))),
        _ => None,
    }
}

fn patched(mut row: Values, set: &[(usize, Value)], add: &[(usize, i64)]) -> Values {
    for (column, value) in set {
        row[*column] = value.clone();
    }
    for (column, amount) in add {
        if let Value::Int64(value) = &mut row[*column] {
            *value += amount;
        }
    }
    row
}

/// A live query, as the test understands it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum List {
    /// `Open` in a space.
    Open(u64),
    Tasks,
    /// `Lists` in a space.
    Lists(u64),
}

impl List {
    fn table(self) -> &'static str {
        match self {
            Self::Open(_) | Self::Tasks => TASKS,
            Self::Lists(_) => LISTS,
        }
    }

    /// The row of the result, if the row of the table belongs to it.
    fn select(self, row: &Values) -> Option<Values> {
        let is_in = |space| row[0] == Value::UInt64(space);
        match self {
            Self::Open(space) => {
                let Value::VarChar(title) = &row[3] else {
                    unreachable!("a title is a text");
                };
                (is_in(space) && row[4] == Value::Bool(false)).then(|| {
                    let loud = text(&title.to_uppercase());
                    vec![
                        row[1].clone(),
                        row[2].clone(),
                        row[3].clone(),
                        row[5].clone(),
                        loud,
                    ]
                })
            }
            Self::Tasks => Some(row.clone()),
            Self::Lists(space) => is_in(space).then(|| row[1..].to_vec()),
        }
    }

    fn key(self, row: &Values) -> Vec<OrdValue> {
        match self {
            Self::Tasks => sorted(&row[..2]),
            _ => sorted(&row[..1]),
        }
    }

    /// The key of a row by that of the table.
    fn key_of(self, key: &Values) -> Option<Vec<OrdValue>> {
        match self {
            Self::Tasks => Some(sorted(key)),
            Self::Open(space) | Self::Lists(space) => {
                (key[0] == Value::UInt64(space)).then(|| sorted(&key[1..]))
            }
        }
    }

    /// Change what the list shows of a row. Computed columns stay.
    fn patch(self, row: Values, set: &[(usize, Value)], add: &[(usize, i64)]) -> Values {
        let columns: &[usize] = match self {
            Self::Open(_) => &[1, 2, 3, 5],
            Self::Tasks => &[0, 1, 2, 3, 4, 5, 6],
            Self::Lists(_) => &[1, 2],
        };
        let place = |column| columns.iter().position(|other| *other == column);
        let set: Vec<_> = (set.iter())
            .filter_map(|(column, value)| Some((place(*column)?, value.clone())))
            .collect();
        let add: Vec<_> = (add.iter())
            .filter_map(|(column, amount)| Some((place(*column)?, *amount)))
            .collect();
        patched(row, &set, &add)
    }

    fn saved(self, tables: &BTreeMap<&'static str, Rows>) -> Rows {
        let rows = tables[self.table()]
            .values()
            .filter_map(|row| self.select(row));
        rows.map(|row| (self.key(&row), row)).collect()
    }

    /// The saved rows with staged changes on top.
    fn effective(self, tables: &BTreeMap<&'static str, Rows>, staged: &[Staged]) -> Rows {
        let mut rows = self.saved(tables);
        // Rows that are complete in an area are selected like saved ones.
        let mut new = BTreeMap::<Vec<OrdValue>, Values>::new();
        for Staged { table, key, row } in staged {
            let id = sorted(key);
            let Some(key) = self.key_of(key).filter(|_| *table == self.table()) else {
                continue;
            };
            match row {
                StagedRow::Inserted(row) => {
                    new.insert(id.clone(), row.values().to_vec());
                }
                StagedRow::Deleted => {
                    new.remove(&id);
                    rows.remove(&key);
                    continue;
                }
                StagedRow::Updated { set, add } => match new.get_mut(&id) {
                    Some(row) => *row = patched(row.clone(), set, add),
                    None => {
                        if let Some(row) = rows.remove(&key) {
                            rows.insert(key, self.patch(row, set, add));
                        }
                        continue;
                    }
                },
            }
            rows.remove(&key);
            if let Some(row) = self.select(&new[&id]) {
                rows.insert(key, row);
            }
        }
        rows
    }
}

/// The database with the effective rows of the three live queries.
struct Reference {
    session: SqlSession,
    /// What is in it.
    rows: [Rows; 3],
    _dir: TempDir,
}

const REFERENCE_TABLES: [&str; 3] = [
    "CREATE TABLE open (id BIGINT UNSIGNED PRIMARY KEY, list BIGINT UNSIGNED, \
     title VARCHAR NOT NULL, votes BIGINT NOT NULL, loud VARCHAR)",
    "CREATE TABLE tasks (space BIGINT UNSIGNED, id BIGINT UNSIGNED, list BIGINT UNSIGNED, \
     title VARCHAR NOT NULL, done BOOLEAN NOT NULL, votes BIGINT NOT NULL, \
     weight DOUBLE PRECISION, PRIMARY KEY (space, id))",
    "CREATE TABLE lists (id BIGINT UNSIGNED PRIMARY KEY, name VARCHAR NOT NULL)",
];
const NAMES: [&str; 3] = ["open", "tasks", "lists"];

impl Reference {
    fn new() -> Result<Self, String> {
        let dir = TempDir::new();
        let config = DbConfig {
            sync_on_commit: false,
            ..DbConfig::default()
        };
        let db = Database::open(dir.path(), config).map_err(|err| err.to_string())?;
        let mut session = SqlSession::new(Arc::new(db));
        for table in REFERENCE_TABLES {
            session.execute(table).map_err(|err| err.to_string())?;
        }
        Ok(Self {
            session,
            rows: Default::default(),
            _dir: dir,
        })
    }

    fn show(&mut self, no: usize, rows: Rows) -> Result<(), String> {
        let name = NAMES[no];
        let old = std::mem::take(&mut self.rows[no]);
        let mut run = |sql: &str, values: &[Value]| match self.session.execute_params(sql, values) {
            Ok(_) => Ok(()),
            Err(err) => Err(format!("{sql}: {err}")),
        };
        for (key, row) in &old {
            if rows.get(key).is_none_or(|new| sorted(new) != sorted(row)) {
                let key: Values = key.iter().map(|value| value.0.clone()).collect();
                let condition = match key.len() {
                    1 => "id = $1",
                    _ => "space = $1 AND id = $2",
                };
                run(&format!("DELETE FROM {name} WHERE {condition}"), &key)?;
            }
        }
        for (key, row) in &rows {
            if old.get(key).is_none_or(|old| sorted(old) != sorted(row)) {
                let values: Vec<_> = (1..=row.len()).map(|no| format!("${no}")).collect();
                run(
                    &format!("INSERT INTO {name} VALUES ({})", values.join(", ")),
                    row,
                )?;
            }
        }
        self.rows[no] = rows;
        Ok(())
    }

    /// All rows, or the error of the query.
    fn query(&mut self, sql: &str, values: &[Value]) -> Result<Vec<Vec<OrdValue>>, String> {
        match self.session.execute_params(sql, values) {
            Ok(SqlResult::Query { rows, .. }) => {
                let mut rows: Vec<_> = rows.iter().map(|row| sorted(row)).collect();
                rows.sort();
                Ok(rows)
            }
            Ok(_) => Err("not a query".into()),
            Err(err) => Err(err.to_string()),
        }
    }
}

/// What the test knows about a view.
struct Known<R> {
    id: ViewId<R>,
    query: R,
    /// SQL for fdb, where a view over views has their SQL inside.
    sql: String,
    values: Values,
    state: ViewState,
    rows: Vec<Vec<OrdValue>>,
    pending: Option<(R, Receiver<()>, Pending)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Pending {
    Fresh,
    /// Something has changed since.
    Behind,
    Outdated,
}

struct World {
    rng: Rng,
    version: u64,
    next_batch: u64,
    tables: BTreeMap<&'static str, Rows>,
    /// Two areas. The second one is on top.
    areas: [Vec<Staged>; 2],
    lists: [List; 3],
    /// Whether the app has the rows of a live query.
    loaded: [bool; 3],
    reference: Reference,
    counts: Counts,
}

/// Everything that the app has.
struct App {
    set: LocalViewSet,
    open: SourceId<Open>,
    tasks: SourceId<Tasks>,
    lists: SourceId<Lists>,
    found: Known<Found>,
    between: Known<Between>,
    per_list: Known<PerList>,
    top: Known<Top>,
    named: Known<Named>,
    unused: Known<Unused>,
    titles: Known<Titles>,
    all: Known<All>,
    share: Known<Share>,
    first: Known<First>,
    found_total: Known<FoundTotal>,
    large: Known<Large>,
    both: Known<Both>,
    share_total: Known<ShareTotal>,
}

/// Do something with every view, in the order of the set.
macro_rules! each {
    ($app:expr, $view:ident => $do:expr) => {{
        each!(@ $app, $view => $do; found between per_list top named unused titles all share first
              found_total large both share_total);
    }};
    (@ $app:expr, $view:ident => $do:expr; $($name:ident)*) => {
        $({ let $view = &mut $app.$name; $do; })*
    };
}

fn worker() -> &'static Worker {
    static WORKER: OnceLock<Worker> = OnceLock::new();
    WORKER.get_or_init(|| Worker::new().expect("a thread"))
}

pub fn run(seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let count = 5 + rng.below(25);
    let steps = Seeded::some(&mut rng, count);
    let mut done = Counts::default();
    Seeded::play(steps, |steps| {
        done = play(steps)?;
        Ok(())
    })?;
    counts.add(&done);
    Ok(())
}

fn play(steps: &[Seeded]) -> Result<Counts, String> {
    let mut world = World {
        rng: Rng::new(0),
        version: 1,
        next_batch: 1,
        tables: BTreeMap::from([(TASKS, Rows::new()), (LISTS, Rows::new())]),
        areas: Default::default(),
        lists: [List::Open(1), List::Tasks, List::Lists(1)],
        loaded: [false; 3],
        reference: Reference::new()?,
        counts: Counts::default(),
    };
    let mut app = App::new(&mut world)?;
    for (number, step) in steps.iter().enumerate() {
        world.rng = Rng::new(step.seed);
        world.counts.steps += 1;
        let at = |err| format!("step {number}: {err}");
        world.step(&mut app).map_err(at)?;
        world.finish_params(&mut app).map_err(at)?;
        world.rebuild(&mut app).map_err(at)?;
    }
    Ok(world.counts)
}

fn known<R: ViewQuery + Clone>(
    set: &mut LocalViewSet,
    query: R,
    inputs: &[Input],
    below: &[(&str, &str)],
) -> Result<Known<R>, String> {
    let id = set
        .add_view(query.clone(), inputs)
        .map_err(|err| err.to_string())?;
    let with = below.iter().map(|(name, sql)| format!("{name} AS ({sql})"));
    let with = with.collect::<Vec<_>>().join(", ");
    let sql = match below {
        [] => R::INFO.sql.to_owned(),
        _ => format!("WITH {with} {}", R::INFO.sql),
    };
    Ok(Known {
        id,
        values: query.values(),
        query,
        sql,
        state: ViewState::Waiting,
        rows: Vec::new(),
        pending: None,
    })
}

const TEXTS: [&str; 6] = [
    "Milk",
    "oat milk",
    "Bread",
    "",
    "ILK_%",
    "a title that is longer than a view",
];

impl App {
    fn new(world: &mut World) -> Result<Self, String> {
        let mut set = LocalViewSet::new();
        let open = set.add_source(Open { space: 1 });
        let tasks = set.add_source(Tasks {});
        let lists = set.add_source(Lists { space: 1 });
        let (o, t, l) = (Input::from(&open), Input::from(&tasks), Input::from(&lists));
        let rng = &mut world.rng;
        let found = known(&mut set, any_found(rng), &[o], &[])?;
        let between = known(&mut set, any_between(rng), &[t], &[])?;
        let per_list = known(&mut set, PerList {}, &[t], &[])?;
        let top = known(&mut set, any_top(rng), &[t], &[])?;
        let named = known(&mut set, any_named(rng), &[t, l], &[])?;
        let unused = known(&mut set, Unused {}, &[l, o], &[])?;
        let titles = known(&mut set, Titles {}, &[t], &[])?;
        let all = known(&mut set, All {}, &[o, l], &[])?;
        let share = known(&mut set, any_share(rng), &[t], &[])?;
        let first = known(&mut set, First {}, &[l, o], &[])?;
        let f = Input::from(&found.id);
        let p = Input::from(&per_list.id);
        let s = Input::from(&share.id);
        let of_found = ("found", Found::sql());
        let of_lists = ("perlist", PerList::sql());
        let mut app = Self {
            found_total: known(&mut set, FoundTotal {}, &[f], &[of_found])?,
            large: known(&mut set, Large {}, &[p], &[of_lists])?,
            both: known(&mut set, Both {}, &[f, o, p], &[of_found, of_lists])?,
            share_total: known(&mut set, ShareTotal {}, &[s], &[("share", Share::sql())])?,
            set,
            open,
            tasks,
            lists,
            found,
            between,
            per_list,
            top,
            named,
            unused,
            titles,
            all,
            share,
            first,
        };
        app.pass_params();
        Ok(app)
    }

    /// Views over others have the parameters of those.
    fn pass_params(&mut self) {
        self.found_total.values = self.found.query.values();
        self.both.values = self.found.query.values();
        self.share_total.values = self.share.query.values();
    }
}

trait Sql: ViewQuery {
    fn sql() -> &'static str {
        Self::INFO.sql
    }
}

impl<R: ViewQuery> Sql for R {}

/// Just `values()`, which needs the trait in scope.
trait ValuesOf {
    fn values(&self) -> Values;
}

impl<Q: frt_app::Query> ValuesOf for Q {
    fn values(&self) -> Values {
        frt_app::Query::values(self)
    }
}

fn any_found(rng: &mut Rng) -> Found {
    let text = *rng.pick(&["", "milk", "MILK", "b", "%", "_", "nothing"]);
    Found { text: text.into() }
}

fn any_between(rng: &mut Rng) -> Between {
    let least = rng.below(12) as i64 - 4;
    let most = least + rng.below(8) as i64 - 1;
    Between { least, most }
}

fn any_top(rng: &mut Rng) -> Top {
    let least = rng.below(10) as i64 - 4;
    Top { least }
}

fn any_named(rng: &mut Rng) -> Named {
    let except = rng.below(4) as u64;
    Named { except }
}

fn any_share(rng: &mut Rng) -> Share {
    let of = rng.below(200) as i64;
    Share { of }
}

/// What an update brings.
#[derive(Default)]
struct Sent {
    changes: [Option<Change>; 3],
    staged: bool,
}

impl World {
    fn step(&mut self, app: &mut App) -> Result<(), String> {
        if self.loaded != [true; 3] && self.rng.percent(60) {
            return self.load(app);
        }
        match self.rng.below(100) {
            0..30 => self.save(app),
            30..58 => self.stage(app),
            58..68 => self.commit(app),
            68..73 => self.cancel(app),
            73..77 => self.replace(app),
            77..80 => self.reset(app),
            80..83 => self.other_list(app),
            83..91 => self.set_params(app),
            _ => self.prepare_params(app),
        }
    }

    // Random rows.

    fn task(&mut self) -> Values {
        let rng = &mut self.rng;
        let list = match rng.below(4) {
            0 => Value::Null,
            list => Value::UInt64(list as u64),
        };
        vec![
            Value::UInt64(1 + rng.below(2) as u64),
            Value::UInt64(rng.below(8) as u64),
            list,
            text(rng.pick::<&str>(&TEXTS)),
            Value::Bool(rng.percent(25)),
            // Rarely 0, which makes a view fail.
            Value::Int64(match rng.below(12) as i64 {
                0 if rng.percent(60) => 1,
                votes => votes,
            }),
            self.weight(),
        ]
    }

    fn weight(&mut self) -> Value {
        match self.rng.below(5) {
            0 => Value::Null,
            1 => Value::Float64(-0.0),
            2 => Value::Float64(f64::NAN),
            weight => Value::Float64(weight as f64 / 2.0),
        }
    }

    fn list(&mut self) -> Values {
        let rng = &mut self.rng;
        vec![
            Value::UInt64(1 + rng.below(2) as u64),
            Value::UInt64(rng.below(4) as u64),
            text(rng.pick::<&str>(&TEXTS)),
        ]
    }

    /// A change of a random row, which fits what is there most of the time.
    fn change(&mut self, areas: &[Staged]) -> Staged {
        let table = if self.rng.percent(75) { TASKS } else { LISTS };
        let new = match table {
            TASKS => self.task(),
            _ => self.list(),
        };
        let key = new[..2].to_vec();
        let mut row = self.tables[table].get(&sorted(&key)).cloned();
        for staged in areas {
            if staged.table == table && sorted(&staged.key) == sorted(&key) {
                row = after(row.clone(), &staged.row).unwrap_or(row);
            }
        }
        let exists = row.is_some() != self.rng.percent(5);
        let change = if !exists {
            StagedRow::Inserted(NewRow::complete(new))
        } else if self.rng.percent(25) {
            StagedRow::Deleted
        } else {
            let mut change = (Vec::new(), Vec::new());
            for (column, value) in new.into_iter().enumerate().skip(2) {
                if self.rng.percent(30) {
                    change.0.push((column, value));
                } else if table == TASKS && column == 5 && self.rng.percent(40) {
                    change.1.push((column, self.rng.below(7) as i64 - 3));
                }
            }
            let (set, add) = change;
            StagedRow::Updated { set, add }
        };
        Staged {
            table,
            key,
            row: change,
        }
    }

    fn staged(&self) -> Vec<Staged> {
        self.areas.concat()
    }

    fn overlay(&self) -> StageOverlay {
        let mut all = StageOverlay::default();
        for area in &self.areas {
            let mut overlay = StageOverlay::default();
            for Staged { table, key, row } in area {
                let info = match *table {
                    TASKS => &TaskId::TABLE,
                    _ => &ListId::TABLE,
                };
                overlay.change(info, key, row.clone());
            }
            all.extend(&overlay);
        }
        all
    }

    // What the store sends.

    fn batch(&mut self, no: usize, rows: Vec<(Values, i64)>) -> Batch {
        let table = match no {
            0 => <Open as frt_app::Query>::INFO.table(),
            1 => <Tasks as frt_app::Query>::INFO.table(),
            _ => <Lists as frt_app::Query>::INFO.table(),
        };
        let (rows, weights): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        let rows = table.batch(rows).expect("the rows fit the query");
        let rows = ExecBatch::with_weights(rows, Int64Array::from(weights)).expect("weights");
        self.next_batch += 1;
        match self.rng.percent(50) {
            true => Batch::shared(BatchId(self.next_batch), rows),
            false => rows.into(),
        }
    }

    /// What has changed since these rows, in one or two batches.
    fn delta(&mut self, no: usize, old: &Rows) -> Option<Change> {
        let new = self.lists[no].saved(&self.tables);
        let mut rows = Vec::new();
        let differs = |a: &Values, b: Option<&Values>| b.is_none_or(|b| sorted(a) != sorted(b));
        rows.extend(
            old.iter()
                .filter(|(key, row)| differs(row, new.get(*key)))
                .map(|(_, row)| (row.clone(), -1)),
        );
        rows.extend(
            new.iter()
                .filter(|(key, row)| differs(row, old.get(*key)))
                .map(|(_, row)| (row.clone(), 1)),
        );
        if rows.is_empty() {
            return None;
        }
        for at in (1..rows.len()).rev() {
            rows.swap(at, self.rng.below(at + 1));
        }
        let rest = rows.split_off(self.rng.below(rows.len() + 1));
        let mut batches = vec![self.batch(no, rows)];
        if !rest.is_empty() {
            batches.push(self.batch(no, rest));
        }
        Some(Change::Delta(batches))
    }

    fn snapshot(&mut self, no: usize) -> Change {
        let rows = self.lists[no].saved(&self.tables);
        let rows = rows.into_values().map(|row| (row, 1)).collect();
        Change::Snapshot(vec![self.batch(no, rows)])
    }

    /// Save changes, and send them.
    fn saved(&mut self, changes: &[Staged]) -> Sent {
        let before = self.lists.map(|list| list.saved(&self.tables));
        for Staged { table, key, row } in changes {
            let rows = self.tables.get_mut(table).expect("one of two tables");
            let key = sorted(key);
            match after(rows.remove(&key), row) {
                Some(Some(row)) => _ = rows.insert(key, row),
                Some(None) => {}
                None => unreachable!("checked before"),
            }
        }
        self.version += 1;
        let mut sent = Sent::default();
        for (no, old) in before.iter().enumerate() {
            if self.loaded[no] {
                sent.changes[no] = self.delta(no, old);
            }
        }
        sent
    }

    /// Whether the store would save this.
    fn fits(&self, changes: &[Staged]) -> bool {
        let mut rows = BTreeMap::new();
        changes.iter().all(|Staged { table, key, row }| {
            let key = (*table, sorted(key));
            let saved = || self.tables[table].get(&key.1).cloned();
            let before = rows.get(&key).cloned().unwrap_or_else(saved);
            match after(before, row) {
                Some(row) => {
                    rows.insert(key, row);
                    true
                }
                None => false,
            }
        })
    }

    // The steps.

    fn load(&mut self, app: &mut App) -> Result<(), String> {
        self.version += 1;
        let mut sent = Sent::default();
        for no in 0..3 {
            if !self.loaded[no] && self.rng.percent(70) {
                sent.changes[no] = Some(self.snapshot(no));
                self.loaded[no] = true;
                self.counts.snapshots += 1;
            }
        }
        self.update(app, sent).map(drop)
    }

    fn save(&mut self, app: &mut App) -> Result<(), String> {
        let mut changes = Vec::new();
        for _ in 0..1 + self.rng.below(5) {
            let change = self.change(&changes);
            changes.push(change);
            if !self.fits(&changes) {
                changes.pop();
            }
        }
        self.counts.saved += 1;
        let sent = self.saved(&changes);
        self.update(app, sent).map(drop)
    }

    fn stage(&mut self, app: &mut App) -> Result<(), String> {
        for _ in 0..1 + self.rng.below(3) {
            let area = self.rng.below(2);
            let change = self.change(&self.staged());
            self.areas[area].push(change);
            self.counts.staged += 1;
        }
        let mut sent = Sent {
            staged: true,
            ..Sent::default()
        };
        if self.rng.percent(20) {
            // Together with a change of somebody else.
            let change = self.change(&[]);
            if self.fits(std::slice::from_ref(&change)) {
                sent.changes = self.saved(&[change]).changes;
            }
        }
        self.update(app, sent).map(drop)
    }

    fn commit(&mut self, app: &mut App) -> Result<(), String> {
        let no = self.rng.below(2);
        let area = std::mem::take(&mut self.areas[no]);
        if !self.fits(&area) {
            self.counts.refused += 1;
            self.areas[no] = area;
            return self.cancel(app);
        }
        let mut sent = self.saved(&area);
        sent.staged = true;
        self.counts.commits += 1;
        let is_quiet = self.update(app, sent)?;
        self.counts.quiet_commits += u64::from(is_quiet && !area.is_empty());
        Ok(())
    }

    fn cancel(&mut self, app: &mut App) -> Result<(), String> {
        let area = self.rng.below(2);
        self.areas[area].clear();
        self.counts.cancels += 1;
        let staged = true;
        let sent = Sent {
            staged,
            ..Sent::default()
        };
        self.update(app, sent).map(drop)
    }

    fn replace(&mut self, app: &mut App) -> Result<(), String> {
        let no = self.rng.below(3);
        self.version += 1;
        let mut sent = Sent::default();
        sent.changes[no] = Some(self.snapshot(no));
        self.loaded[no] = true;
        self.counts.snapshots += 1;
        self.update(app, sent).map(drop)
    }

    fn reset(&mut self, app: &mut App) -> Result<(), String> {
        let no = self.rng.below(3);
        let mut sent = Sent::default();
        sent.changes[no] = Some(Change::Reset);
        self.loaded[no] = false;
        self.counts.resets += 1;
        self.update(app, sent).map(drop)
    }

    fn other_list(&mut self, app: &mut App) -> Result<(), String> {
        let space = 1 + self.rng.below(2) as u64;
        self.counts.other_lists += 1;
        // The old rows say nothing about the new list.
        each!(app, view => view.behind(Pending::Outdated));
        let report = if self.rng.percent(50) {
            (self.lists[0], self.loaded[0]) = (List::Open(space), false);
            app.set.change_source(&app.open, Open { space })
        } else {
            (self.lists[2], self.loaded[2]) = (List::Lists(space), false);
            app.set.change_source(&app.lists, Lists { space })
        };
        self.compare(app, &report).map(drop)
    }

    /// Returns whether no view has changed.
    fn update(&mut self, app: &mut App, sent: Sent) -> Result<bool, String> {
        let [open, tasks, lists] = sent.changes;
        let is_replaced =
            |change: &Option<Change>| matches!(change, Some(Change::Snapshot(_) | Change::Reset));
        let replaced = [&open, &tasks, &lists].map(is_replaced);
        let state = match replaced {
            [false, false, false] => Pending::Behind,
            _ => Pending::Outdated,
        };
        // The test does not follow which view reads what, so it is careful.
        each!(app, view => view.behind(state));
        let mut update = app
            .set
            .update(Version(self.version))
            .map_err(|err| err.to_string())?;
        if let Some(change) = open {
            update.bundle(&app.open, change);
        }
        if let Some(change) = tasks {
            update.bundle(&app.tasks, change);
        }
        if let Some(change) = lists {
            update.bundle(&app.lists, change);
        }
        if sent.staged {
            update.staged(self.overlay());
        }
        let report = update.finish();
        check_source(&report, &app.open)?;
        check_source(&report, &app.tasks)?;
        check_source(&report, &app.lists)?;
        self.compare(app, &report)
    }

    fn set_params(&mut self, app: &mut App) -> Result<(), String> {
        let rng = &mut self.rng;
        self.counts.params += 1;
        let report = match rng.below(5) {
            0 => set_params(&mut app.set, &mut app.found, any_found(rng)),
            1 => set_params(&mut app.set, &mut app.between, any_between(rng)),
            2 => set_params(&mut app.set, &mut app.top, any_top(rng)),
            3 => set_params(&mut app.set, &mut app.named, any_named(rng)),
            _ => set_params(&mut app.set, &mut app.share, any_share(rng)),
        };
        app.pass_params();
        match report {
            Some(report) => self.compare(app, &report).map(drop),
            None => Ok(()),
        }
    }

    fn prepare_params(&mut self, app: &mut App) -> Result<(), String> {
        let rng = &mut self.rng;
        self.counts.prepared += 1;
        match rng.below(3) {
            0 => prepare(&mut app.set, &mut app.found, any_found(rng)),
            1 => prepare(&mut app.set, &mut app.named, any_named(rng)),
            _ => prepare(&mut app.set, &mut app.between, any_between(rng)),
        }
        app.pass_params();
        Ok(())
    }

    /// Take results of the second thread, after some more steps or at once.
    fn finish_params(&mut self, app: &mut App) -> Result<(), String> {
        for no in 0..3 {
            if self.rng.percent(60) {
                continue;
            }
            let is_dropped = self.rng.percent(15);
            let counts = &mut self.counts;
            let report = match no {
                0 => finish(&mut app.set, &mut app.found, is_dropped, counts)?,
                1 => finish(&mut app.set, &mut app.named, is_dropped, counts)?,
                _ => finish(&mut app.set, &mut app.between, is_dropped, counts)?,
            };
            if let Some(report) = report {
                app.pass_params();
                self.compare(app, &report)?;
            }
        }
        Ok(())
    }

    fn rebuild(&mut self, app: &mut App) -> Result<(), String> {
        if app.share.state != ViewState::Stale || self.rng.percent(60) {
            return Ok(());
        }
        let expected = self.reference.query(&app.share.sql, &app.share.values);
        match app.set.rebuild(&app.share.id) {
            Ok(report) => {
                self.counts.rebuilt += 1;
                self.compare(app, &report).map(drop)
            }
            Err(ViewError::Waiting) if !self.loaded[1] => Ok(()),
            Err(_) if expected.is_err() => Ok(()),
            Err(err) => Err(format!("the view was not built again: {err}")),
        }
    }

    // The comparison.

    fn compare(&mut self, app: &mut App, report: &Report) -> Result<bool, String> {
        let staged = self.staged();
        for no in 0..3 {
            if self.loaded[no] {
                let rows = self.lists[no].effective(&self.tables, &staged);
                self.reference.show(no, rows)?;
            }
        }
        let [open, tasks, lists] = self.loaded;
        let mut is_quiet = true;
        let version = Version(self.version);
        let mut ready = BTreeSet::new();
        for (name, loaded) in NAMES.iter().zip([open, tasks, lists]) {
            if loaded {
                ready.insert(name.to_string());
            }
        }
        let App { set, .. } = app;
        let set = &*set;
        each!(app, view => {
            is_quiet &= compare(set, view, report, version, &mut ready, &mut self.reference, &mut self.counts)?;
        });
        Ok(is_quiet)
    }
}

fn check_source<S: LiveQuery>(report: &Report, id: &SourceId<S>) -> Result<(), String> {
    let Some(source) = report.source(id) else {
        return Ok(());
    };
    match (&source.saved, &source.staged) {
        (Some(Err(err)), _) => Err(format!("a bundle was refused: {err}")),
        (_, Some(err)) => Err(format!("staged changes were refused: {err}")),
        _ => Ok(()),
    }
}

impl<R> Known<R> {
    fn behind(&mut self, state: Pending) {
        if let Some((_, _, pending)) = &mut self.pending
            && *pending != Pending::Outdated
        {
            *pending = state;
        }
    }
}

/// `None` if it was refused, which must only happen if fdb fails too. [`compare`] would notice if the
/// view had lost something.
fn set_params<R: ViewQuery + Clone + PartialEq>(
    set: &mut LocalViewSet,
    view: &mut Known<R>,
    query: R,
) -> Option<Report> {
    view.pending = None;
    let report = set.set_params(&view.id, query.clone()).ok()?;
    (view.values, view.query) = (query.values(), query);
    Some(report)
}

fn prepare<R: ViewQuery + Clone + Send>(set: &mut LocalViewSet, view: &mut Known<R>, query: R) {
    let (sender, ready) = channel();
    let is_waiting = set.view(&view.id).state() == ViewState::Waiting;
    let prepared = set.prepare_params(&view.id, query.clone(), worker(), move || {
        // The test may have dropped the other end.
        _ = sender.send(());
    });
    view.pending = None;
    if is_waiting {
        (view.values, view.query) = (query.values(), query);
    } else if prepared.is_ok() {
        view.pending = Some((query, ready, Pending::Fresh));
    }
}

fn finish<R: ViewQuery + Clone + Send>(
    set: &mut LocalViewSet,
    view: &mut Known<R>,
    is_dropped: bool,
    counts: &mut Counts,
) -> Result<Option<Report>, String> {
    let Some((query, ready, state)) = view.pending.take() else {
        return Ok(None);
    };
    if is_dropped {
        set.cancel_params(&view.id);
        counts.cancelled += 1;
        return match set.finish_params(&view.id) {
            None => Ok(None),
            Some(_) => Err("a cancelled view was shown".into()),
        };
    }
    ready.recv().map_err(|_| "the thread has ended")?;
    match set.finish_params(&view.id) {
        Some(Ok(report)) => {
            counts.caught_up += u64::from(state == Pending::Behind);
            (view.values, view.query) = (query.values(), query);
            Ok(Some(report))
        }
        Some(Err(ViewError::Outdated)) if state == Pending::Outdated => {
            counts.outdated += 1;
            Ok(None)
        }
        Some(Err(err)) => Err(format!("new parameters failed: {err}")),
        None => Err("the second thread said that it was ready".into()),
    }
}

/// Compare a view with fdb, and its report with what is different. Returns whether nothing is.
fn compare<R: ViewQuery + Clone>(
    set: &LocalViewSet,
    known: &mut Known<R>,
    report: &Report,
    version: Version,
    ready: &mut BTreeSet<String>,
    reference: &mut Reference,
    counts: &mut Counts,
) -> Result<bool, String> {
    let name = R::INFO.name;
    let fail = |text: String| Err(format!("{name}: {text}"));
    let view = set.view(&known.id);
    if let Err(err) = view.check() {
        return fail(err);
    }
    let table = view.table();
    let rows = (0..table.len()).filter_map(|at| Some(sorted(&table.values_at(at)?)));
    let mut rows: Vec<_> = rows.collect();
    rows.sort();
    let reported = report.view(&known.id);
    let (before, state) = (known.state, view.state());
    let inputs_ready = R::INFO
        .sources
        .iter()
        .all(|source| ready.contains(source.name));
    match state {
        ViewState::Current => {
            if !inputs_ready {
                return fail("it is current without its rows".into());
            }
            ready.insert(name.to_lowercase());
            if table.version() != Some(version) {
                return fail(format!("it shows {:?}", table.version()));
            }
            let expected = match reference.query(&known.sql, &known.values) {
                Ok(expected) => expected,
                Err(err) => return fail(format!("fdb fails with '{err}', but it has {rows:?}")),
            };
            if rows != expected {
                return fail(format!("it has {rows:?}\ninstead of {expected:?}"));
            }
            counts.compared += 1;
        }
        other => {
            if rows != known.rows {
                return fail(format!("it is {other:?}, but has other rows"));
            }
            let is_new = other != before;
            match other {
                ViewState::Waiting if inputs_ready => {
                    return fail("it waits although everything is there".into());
                }
                ViewState::Waiting => counts.waited += u64::from(is_new),
                ViewState::Stale if is_new => {
                    counts.failed += 1;
                    if reference.query(&known.sql, &known.values).is_ok() {
                        return fail(format!("it failed, but fdb does not: {reported:?}"));
                    }
                }
                ViewState::Ended if is_new => {
                    counts.ended += 1;
                    let rows = reference
                        .query(&known.sql, &known.values)
                        .unwrap_or_default();
                    let keys: BTreeSet<_> = (rows.iter())
                        .map(|row| {
                            R::INFO
                                .key
                                .iter()
                                .map(|&no| row[no].clone())
                                .collect::<Vec<_>>()
                        })
                        .collect();
                    if keys.len() == rows.len() {
                        return fail(format!("it ended, but its key is unique in {rows:?}"));
                    }
                }
                _ => {}
            }
            // A view that has failed may start to wait. The app already knows that it stopped.
            let is_known = (before, other) == (ViewState::Stale, ViewState::Waiting);
            if is_new && !is_known && !matches!(reported, Some(Err(_))) {
                return fail(format!("it is {other:?} without a report"));
            }
        }
    }
    let differs = rows != known.rows;
    match reported {
        None if differs => return fail("rows are different without a report".into()),
        Some(Ok(summary)) if !summary.replaced => {
            compare_report::<R>(&summary.rows, &known.rows, &rows)
                .map_err(|err| format!("{name}: {err}"))?;
        }
        _ => {}
    }
    (known.rows, known.state) = (rows, state);
    Ok(!differs && reported.is_none())
}

/// Whether exactly the changed rows are reported, with the right columns.
fn compare_report<R: ViewQuery>(
    reported: &[ChangedRow<R::Key>],
    old: &[Vec<OrdValue>],
    new: &[Vec<OrdValue>],
) -> Result<(), String> {
    let table = R::INFO.table();
    let by_key = |rows: &[Vec<OrdValue>]| -> BTreeMap<R::Key, Vec<OrdValue>> {
        let key = |row: &Vec<OrdValue>| {
            let values: Values = row.iter().map(|value| value.0.clone()).collect();
            let batch = table.batch([values]).expect("a row of the view");
            (R::key_at(&batch, 0), row.clone())
        };
        rows.iter().map(key).collect()
    };
    let (old, new) = (by_key(old), by_key(new));
    let mut left: BTreeSet<_> = (old.iter())
        .filter(|(key, row)| new.get(*key) != Some(*row))
        .chain(new.iter().filter(|(key, _)| !old.contains_key(*key)))
        .map(|(key, _)| key.clone())
        .collect();
    for change in reported {
        let key = change.key();
        if !left.remove(key) {
            return Err(format!("{change:?} is reported, but nothing is different"));
        }
        let is_right = match (change, old.get(key), new.get(key)) {
            (ChangedRow::Inserted { .. }, None, Some(_)) => true,
            (ChangedRow::Removed { .. }, Some(_), None) => true,
            (ChangedRow::Updated { columns, .. }, Some(old), Some(new)) => {
                let differ = (0..old.len()).filter(|&no| old[no] != new[no]);
                columns.columns().eq(differ)
            }
            _ => false,
        };
        if !is_right {
            return Err(format!("{change:?} is not what has happened"));
        }
    }
    match left.first() {
        Some(key) => Err(format!("the change of {key:?} is not reported")),
        None => Ok(()),
    }
}
