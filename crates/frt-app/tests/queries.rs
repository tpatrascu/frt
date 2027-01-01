//! What the macros write works: rows, keys, orders, parameters and changes of tables.

use std::collections::HashMap;
use std::fmt::Debug;

use fdb_query::exec::batch::ExecBatch;
use fdb_query::local::{LocalLimits, LocalTable, LocalView};
use fdb_query::types::{DataType, Value};
use frt_app::{
    Bundle, ChangeSummary, ChangedRow, ColumnMask, Condition, LiveQuery, LiveTable, OrdValue,
    Query, QueryKind, Row, SingleQuery, Test, Timestamp, Version, ViewQuery, WindowRange,
    WindowedLiveTable, WindowedQuery,
};

mod schema {
    frt_app::schema!("tests/schema.sql");
}

mod names {
    frt_app::schema!("tests/names.sql");
}

mod queries {
    use super::schema::{KindId, ListId};
    use frt_app::Timestamp;

    frt_app::queries! {
        #![schema = "tests/schema.sql"]

        /// The first screen.
        live_query! {
            OpenTasks(list: ListId) -> TaskRow { key: (space, id), order: pos }
            = "SELECT space, id, title, done, due, pos FROM tasks
               WHERE space = $list.space AND list = $list.id AND NOT done"
        }

        live_query! {
            AllEvents(space: u64) -> EventRow { key: (id), order: (at, id), window: at, }
            = "SELECT id, at, what FROM events WHERE space = $space"
        }

        // The total for a window is one row, so it needs no window itself.
        live_query! {
            EventCount(space: u64) -> EventCountRow { key: () }
            = "SELECT count(*) AS n FROM events WHERE space = $space"
        }

        live_query! {
            ByList(space: u64) -> ByListRow { key: list, order: (open, list) }
            = "SELECT list, count(*) AS open, sum(votes) AS votes FROM tasks
               WHERE space = $space GROUP BY list"
        }

        // Not provable, but right.
        live_query! {
            Named(space: u64) -> NamedRow { key: task }
            = "SELECT t.id AS task, l.name FROM tasks t
               LEFT JOIN lists l ON l.space = t.space AND l.id = t.list WHERE t.space = $space"
        }

        // One UNIQUE is as good as the primary key.
        live_query! {
            ListNames() -> ListNameRow { key: (space, name) } = "SELECT space, name FROM lists"
        }

        live_query! {
            Kinds(kind: KindId, since: Option<Timestamp>, bytes: Vec<u8>, real: f32, r#type: i32)
            -> KindRow { key: (double, name), order: (maybe, flag, real, type) }
            = "SELECT name, type, small, real, double, at, bytes, maybe, flag FROM kinds
               WHERE (name <> $kind.name OR at > $since OR bytes = $bytes) AND real > $real
               AND type = $type"
        }

        local_view! {
            Found(text: String) -> FoundRow { key: (space, id), order: pos }
            = "SELECT space, id, title, pos FROM OpenTasks WHERE title ILIKE '%' || $text || '%'"
        }

        local_view! {
            FoundCount() -> FoundCountRow { key: () } = "SELECT count(*) AS n FROM Found"
        }

        query! {
            Export(space: u64) -> ExportRow
            = "SELECT title, votes FROM tasks WHERE space = $space ORDER BY votes DESC"
        }
    }
}

mod alone {
    use super::queries;

    frt_app::local_view! {
        #![schema = "tests/schema.sql"]
        Lists() from queries::ByList(list: Option<u64>, open: i64, votes: Option<i64>)
        -> ListsRow { key: list }
        = "SELECT list, open FROM ByList WHERE open > 1"
    }
}

use queries::*;
use schema::*;

const LIST: ListId = ListId { space: 1, id: 7 };

fn table_of(query: &frt_app::QueryInfo, name: &str) -> LocalTable {
    let source = query
        .sources
        .iter()
        .find(|source| source.name == name)
        .unwrap();
    let columns = source.columns.iter().map(|column| {
        fdb_query::types::ColumnDef::new(column.name, column.data_type, column.nullable)
    });
    LocalTable::new(name, columns.collect())
}

/// What the store will do: run the query, and send its changes.
struct Source {
    view: LocalView,
    table: LocalTable,
    version: u64,
}

impl Source {
    fn new<Q: Query>(values: &[Value], rows: Vec<Vec<Value>>) -> (Self, ExecBatch) {
        let query = Q::INFO.bind().unwrap();
        let table = table_of(&Q::INFO, query.inputs().next().unwrap());
        let limits = LocalLimits::memory(8 << 20);
        let view = LocalView::create(&query, values, limits, |name, add| {
            assert_eq!(name, table.name());
            add(table.batch(rows.clone())?)
        });
        let view = view.unwrap();
        let rows = result(view.rows().to_vec().unwrap(), &Q::INFO.table());
        let source = Self {
            view,
            table,
            version: 1,
        };
        (source, rows)
    }

    fn change(&mut self, output: &LocalTable, rows: Vec<(Vec<Value>, i64)>) -> Bundle {
        let input = result(rows, &self.table);
        let changes = self.view.apply(&[(self.table.name(), input)]).unwrap();
        self.version += 1;
        Bundle::delta(
            Version(self.version),
            result(changes.to_vec().unwrap(), output),
        )
    }
}

fn result(rows: Vec<(Vec<Value>, i64)>, table: &LocalTable) -> ExecBatch {
    let (rows, weights): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    ExecBatch::with_weights(table.batch(rows).unwrap(), weights.into()).unwrap()
}

fn live<Q: Query + Row>(values: &[Value], rows: Vec<Vec<Value>>) -> (LiveTable<Q>, Source) {
    let (source, rows) = Source::new::<Q>(values, rows);
    let mut table = LiveTable::new();
    table
        .apply_bundle(Bundle::snapshot(Version(1), rows))
        .unwrap();
    table.check().unwrap();
    (table, source)
}

fn text(text: &str) -> Value {
    Value::VarChar(text.into())
}

fn task(id: u64, title: &str, pos: f64) -> Vec<Value> {
    vec![
        Value::UInt64(1),
        Value::UInt64(id),
        Value::UInt64(LIST.id),
        text(title),
        Value::Bool(false),
        Value::Null,
        Value::Int64(id as i64),
        Value::Float64(pos),
    ]
}

fn debug<Q: Row>(table: &LiveTable<Q>) -> Vec<String>
where
    for<'a> Q::Borrowed<'a>: Debug,
{
    let rows = table.rows(0..table.len());
    rows.map(|(_, row)| format!("{row:?}")).collect()
}

#[test]
fn a_live_query_fills_a_table() {
    fn is_live<Q: LiveQuery>() {}
    is_live::<OpenTasks>();
    let query = OpenTasks { list: LIST };
    let tasks = vec![task(1, "Bread", 2.0), task(2, "Milk", 1.0)];
    let (mut table, mut source) = live::<OpenTasks>(&query.values(), tasks);
    let first = table.at(0).unwrap();
    assert_eq!((first.id(), first.title(), first.due()), (2, "Milk", None));
    let bread = OpenTasksKey { space: 1, id: 1 };
    assert_eq!(table.position_of(&bread), Some(1));
    assert_eq!(
        format!("{:?}", table.get(&bread).unwrap()),
        "TaskRow { space: 1, id: 1, title: \"Bread\", done: false, due: None, pos: 2.0 }"
    );

    // It moves to the front, and only the columns of the result are compared.
    let (mut other_votes, moved) = (task(2, "Milk", 1.0), task(1, "Bread", 0.5));
    other_votes[6] = Value::Int64(100);
    let bundle = source.change(
        &OpenTasks::INFO.table(),
        vec![
            (task(1, "Bread", 2.0), -1),
            (moved, 1),
            (task(2, "Milk", 1.0), -1),
            (other_votes, 1),
        ],
    );
    let summary = table.apply_bundle(bundle).unwrap();
    let columns = ColumnMask::of(5);
    let expected = ChangeSummary {
        version: Version(2),
        replaced: false,
        rows: vec![ChangedRow::Updated {
            key: bread,
            columns,
        }],
    };
    assert_eq!(summary, expected);
    assert_eq!(table.key_at(0), Some(&bread));
}

#[test]
fn everything_about_a_query_is_known() {
    let info = OpenTasks::INFO;
    assert_eq!((info.name, info.kind), ("OpenTasks", QueryKind::Live));
    assert!(info.sql.contains("space = $1 AND list = $2 AND NOT done"));
    assert_eq!(info.params, [DataType::UInt64; 2]);
    assert_eq!(
        (info.key, info.order, info.window),
        (&[0, 1][..], &[5][..], None)
    );
    let equals = |column, no| Condition {
        column,
        test: Test::Equals(no),
    };
    let conditions = [equals("space", 0), equals("list", 1)];
    assert_eq!(info.conditions, Some(&conditions[..]));
    assert_eq!(info.sources.len(), 1);
    assert_eq!(info.sources[0].columns.len(), 8);
    let names: Vec<_> = OpenTasks::COLUMNS
        .iter()
        .map(|column| column.name)
        .collect();
    assert_eq!(names, ["space", "id", "title", "done", "due", "pos"]);
    assert!(OpenTasks::COLUMNS[4].nullable);
    let query = OpenTasks { list: LIST };
    assert_eq!(query.values(), [Value::UInt64(1), Value::UInt64(7)]);

    // Not a list, so its values go into the text.
    assert_eq!(ByList::INFO.conditions, None);
    assert_eq!(Named::INFO.sources.len(), 2);
    assert_eq!(
        (Export::INFO.kind, Export::INFO.key),
        (QueryKind::Single, &[][..])
    );
    fn is_single<Q: SingleQuery>() {}
    is_single::<Export>();
    assert!(Export::INFO.sql.ends_with("ORDER BY votes DESC"));
    assert_eq!(Found::INFO.kind, QueryKind::View);
}

#[test]
fn a_window_follows_the_screen() {
    let query = AllEvents { space: 1 };
    let range = WindowRange {
        low: Timestamp(0),
        high: Timestamp(100),
    };
    assert_eq!(AllEvents::INFO.window, Some(1));
    let values = query.values_in(range);
    let (low, high) = (Value::Timestamp(0), Value::Timestamp(100));
    assert_eq!(values, [Value::UInt64(1), low, high]);
    let conditions = AllEvents::INFO.conditions.unwrap();
    assert_eq!(conditions[1].column, "at");
    assert_eq!(conditions[1].test, Test::Between(1, 2));

    let events = (0..100).map(|id| {
        let at = Value::Timestamp(id as i64 * 10);
        vec![Value::UInt64(1), Value::UInt64(id), at, text("x")]
    });
    let (_, rows) = Source::new::<AllEvents>(&values, events.collect());
    let mut events = WindowedLiveTable::<AllEvents>::new(range, 4);
    events
        .apply_bundle(Bundle::snapshot(Version(1), rows))
        .unwrap();
    assert_eq!(events.table().len(), 11);
    assert_eq!(events.table().at(3).unwrap().at(), Timestamp(30));
    let next = events.scroll_to(7..11).unwrap();
    assert!(next.low > range.low && next.high > range.high, "{next:?}");
}

#[test]
fn a_total_has_a_key_without_columns() {
    let query = EventCount { space: 1 };
    let (mut table, mut source) = live::<EventCount>(&query.values(), Vec::new());
    assert_eq!(debug(&table), ["EventCountRow { n: 0 }"]);
    let event = vec![
        Value::UInt64(1),
        Value::UInt64(5),
        Value::Timestamp(1),
        text("x"),
    ];
    let bundle = source.change(&EventCount::INFO.table(), vec![(event, 1)]);
    let summary = table.apply_bundle(bundle).unwrap();
    let key = EventCountKey {};
    let columns = ColumnMask::of(0);
    assert_eq!(summary.rows, [ChangedRow::Updated { key, columns }]);
    assert_eq!(table.get(&key).unwrap().n(), 1);
}

/// `NULL` is a value of a key, and comes last.
#[test]
fn groups_can_have_null_as_their_key() {
    let mut rows = vec![task(1, "a", 0.0), task(2, "b", 0.0), task(3, "c", 0.0)];
    rows[1][2] = Value::UInt64(3);
    rows[2][2] = Value::Null;
    let (table, _) = live::<ByList>(&ByList { space: 1 }.values(), rows);
    let lists: Vec<_> = table.rows(0..3).map(|(_, row)| row.list()).collect();
    assert_eq!(lists, [Some(3), Some(7), None]);
    let key = ByListKey {
        list: OrdValue(None),
    };
    assert_eq!(table.position_of(&key), Some(2));
}

#[test]
fn every_type_can_be_a_parameter_a_column_and_a_key() {
    let query = Kinds {
        kind: KindId { name: "x".into() },
        since: None,
        bytes: vec![1],
        real: 0.5,
        r#type: 4,
    };
    let mut values = vec![text("x"), Value::Null, Value::VarBytes(vec![1])];
    values.extend([Value::Float32(0.5), Value::Int32(4)]);
    assert_eq!(query.values(), values);

    let full = NewKind::new("full", 4, [1, 2]);
    let empty = NewKind::new("empty", 4, [1, 2])
        .small(None)
        .double(Some(-0.0))
        .at(None)
        .maybe(None);
    let rows = [&empty, &full].map(|row| {
        let mut area = Area::default();
        area.kinds().insert(row.clone()).unwrap();
        area.inserted.remove(0)
    });
    let (table, _) = live::<Kinds>(&query.values(), rows.to_vec());
    let row = table.at(0).unwrap();
    assert_eq!(
        (row.name(), row.r#type(), row.small()),
        ("full", 4, Some(-7))
    );
    assert_eq!((row.real(), row.double()), (1.5, Some(f64::INFINITY)));
    assert_eq!((row.at(), row.flag()), (Some(Timestamp(1_000_000)), None));
    assert_eq!((row.bytes(), row.maybe()), (&[1, 2][..], Some(&b"ab"[..])));
    let key = |double, name: &str| KindsKey {
        double: OrdValue(Some(double)),
        name: name.into(),
    };
    assert!(table.get(&key(0.0, "empty")).is_none());
    let row = table.get(&key(-0.0, "empty")).unwrap();
    assert_eq!((row.small(), row.at(), row.maybe()), (None, None, None));
}

/// A column called `value` once got the value of the column before it.
#[test]
fn a_column_can_have_any_name() {
    use names::{NewSetting, Tables};
    let mut area = Area::default();
    let new = NewSetting::new(1, 2, 3, 4, 5);
    Tables::settings(&mut area).insert(new.clone()).unwrap();
    Tables::settings(&mut area)
        .insert(new.given(8).column_(9))
        .unwrap();
    let numbers = |all: [u64; 7]| all.map(Value::UInt64).to_vec();
    assert_eq!(
        area.inserted,
        [
            numbers([1, 2, 3, 4, 5, 6, 7]),
            numbers([1, 2, 3, 4, 5, 9, 8])
        ]
    );
}

#[test]
fn views_read_the_queries_before_them() {
    fn is_view<Q: ViewQuery>() {}
    is_view::<Found>();
    let milk = Found { text: "MIL".into() };
    let open = |id, title: &str| {
        let ids = [Value::UInt64(1), Value::UInt64(id)];
        let rest = [
            text(title),
            Value::Bool(false),
            Value::Null,
            Value::Float64(0.0),
        ];
        ids.into_iter().chain(rest).collect::<Vec<_>>()
    };
    let rows = vec![open(1, "Bread"), open(2, "Milk")];
    let (table, mut source) = live::<Found>(&milk.values(), rows);
    assert_eq!(
        debug(&table),
        ["FoundRow { space: 1, id: 2, title: \"Milk\", pos: 0.0 }"]
    );
    assert_eq!(Found::INFO.sources[0].name, "opentasks");
    assert_eq!(Found::INFO.sources[0].columns, OpenTasks::COLUMNS);

    // Its changes go into the next view.
    let found = table.rows(0..1).map(|(_, row)| {
        let ids = [Value::UInt64(row.space()), Value::UInt64(row.id())];
        ids.into_iter()
            .chain([text(row.title()), Value::Float64(row.pos())])
            .collect()
    });
    let (mut count, mut counter) = live::<FoundCount>(&FoundCount {}.values(), found.collect());
    let Bundle { change, .. } = source.change(&Found::INFO.table(), vec![(open(3, "Milk 2"), 1)]);
    let frt_app::Change::Delta(batches) = change else {
        panic!("a change was expected");
    };
    let changes = counter
        .view
        .apply(&[("found", batches[0].rows.clone())])
        .unwrap();
    let rows = result(changes.to_vec().unwrap(), &FoundCount::INFO.table());
    count.apply_bundle(Bundle::delta(Version(2), rows)).unwrap();
    assert_eq!(debug(&count), ["FoundCountRow { n: 2 }"]);
}

#[test]
fn a_view_can_be_outside_of_the_block() {
    assert_eq!(alone::Lists::INFO.sources[0].name, "bylist");
    let row = |list, open| vec![list, Value::Int64(open), Value::Null];
    let rows = vec![row(Value::Null, 2), row(Value::UInt64(1), 1)];
    let (table, _) = live::<alone::Lists>(&[], rows);
    assert_eq!(debug(&table), ["ListsRow { list: None, open: 2 }"]);
}

/// A staging area that only notes what it was told.
#[derive(Default)]
struct Area {
    rows: HashMap<String, Vec<Value>>,
    inserted: Vec<Vec<Value>>,
    calls: Vec<String>,
}

#[derive(Debug, Clone)]
struct AreaRow {
    values: Vec<Value>,
    read: std::cell::RefCell<Vec<usize>>,
}

impl frt_app::SavedRow for AreaRow {
    fn read(&self, column: usize) -> &Value {
        self.read.borrow_mut().push(column);
        &self.values[column]
    }
}

impl frt_app::Staging for Area {
    type Row = AreaRow;
    type Error = String;

    fn get(
        &mut self,
        table: &'static frt_app::TableInfo,
        key: Vec<Value>,
    ) -> Result<AreaRow, String> {
        let found = self.rows.get(&format!("{} {key:?}", table.name));
        let values = found.cloned().ok_or("no such row")?;
        let read = Vec::new().into();
        Ok(AreaRow { values, read })
    }

    fn insert(
        &mut self,
        _: &'static frt_app::TableInfo,
        row: frt_app::NewRow,
    ) -> Result<(), String> {
        self.inserted.push(row.values().to_vec());
        Ok(())
    }

    fn update(
        &mut self,
        table: &'static frt_app::TableInfo,
        key: Vec<Value>,
        set: frt_app::NewValues,
    ) -> Result<(), String> {
        let set = set.into_vec();
        self.calls
            .push(format!("update {} {key:?} {set:?}", table.name));
        Ok(())
    }

    fn add(
        &mut self,
        table: &'static frt_app::TableInfo,
        key: Vec<Value>,
        column: usize,
        amount: i64,
    ) -> Result<(), String> {
        self.calls
            .push(format!("add {} {key:?} {column} {amount}", table.name));
        Ok(())
    }

    fn delete(
        &mut self,
        table: &'static frt_app::TableInfo,
        key: Vec<Value>,
    ) -> Result<(), String> {
        self.calls.push(format!("delete {} {key:?}", table.name));
        Ok(())
    }
}

#[test]
fn rows_of_tables_are_read_and_changed_by_key() {
    let mut tx = Area::default();
    let id = TaskId { space: 1, id: 2 };
    let new = NewTask::new(1, 2, "Milk").due(Some(Timestamp(5)));
    tx.tasks().insert(new).unwrap();
    let mut row = task(2, "Milk", 0.0);
    // `DEFAULT 2 + 3`
    (row[2], row[5], row[6]) = (Value::Null, Value::Timestamp(5), Value::Int64(5));
    assert_eq!(tx.inserted, [row.clone()]);

    assert_eq!(tx.tasks().get(id).unwrap_err(), "no such row");
    tx.rows.insert("tasks [UInt64(1), UInt64(2)]".into(), row);
    let saved = tx.tasks().get(id).unwrap();
    assert_eq!((saved.title(), saved.list()), ("Milk", None));

    tx.tasks()
        .update(id, |t| {
            t.title("Bread");
            t.list(Some(4));
            t.title("Butter");
        })
        .unwrap();
    tx.tasks().add(id, |t| t.votes(), -1).unwrap();
    tx.lists().delete(LIST).unwrap();
    assert_eq!(
        tx.calls,
        [
            "update tasks [UInt64(1), UInt64(2)] [(2, UInt64(4)), (3, VarChar(\"Butter\"))]",
            "add tasks [UInt64(1), UInt64(2)] 6 -1",
            "delete lists [UInt64(1), UInt64(7)]",
        ]
    );
}

/// The library notes which columns a command reads, so only those may be read.
#[test]
fn only_columns_that_are_asked_for_are_read() {
    let mut tx = Area::default();
    let key = format!("tasks {:?}", [Value::UInt64(1), Value::UInt64(2)]);
    tx.rows.insert(key, task(2, "Milk", 0.0));
    let saved = tx.tasks().get(TaskId { space: 1, id: 2 }).unwrap();
    assert!(!saved.done() && saved.votes() == 2);
    // The wrapper shows its content only as text.
    let read = format!("{saved:?}");
    assert!(read.contains("read: RefCell { value: [4, 6] }"), "{read}");
}
