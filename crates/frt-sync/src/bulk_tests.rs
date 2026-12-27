//! How long live views may work while the changes of others are written.
//!
//! The work of a view depends on the computer and the build. So the tests first find out how much
//! one of them has to do to need about 10 to 20 ms for [`BULK_ROWS`] rows.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use fdb::{DbConfig, EvictionReason, SqlSession, ViewReader};

use crate::change::{Change, Step};
use crate::errors::Result;
use crate::ordered::{Entry, Member};
use crate::ordered_tests::Roster;
use crate::test_tables::{TASKS, delete, insert, schema, task};
use crate::tx_fdb::{BULK_ROWS, BULK_USER_TIME, BULK_VIEW_TIME, FdbStore};
use crate::tx_tests::{TempDir, database};
use crate::value::Row;

const SPACE: u64 = 7;
const COUNT: u64 = BULK_ROWS as u64;

/// Compares each task with each number, and shows nothing.
const WORK: &str = "SELECT t.id FROM tasks t JOIN numbers o ON t.votes + o.n < 0";
/// The same with 32 times as many numbers.
const SLOW: &str = "SELECT t.id FROM tasks t JOIN more_numbers o ON t.votes + o.n < 0";
const LIST: &str = "SELECT id, title FROM tasks WHERE votes >= 0";

/// `limit` is the usual limit for a view and for all views of a user, and 0 is none.
fn open(dir: &TempDir, limit: u32, numbers: u64) -> FdbStore {
    let mut config = DbConfig {
        sync_on_commit: false,
        always_buffer_logical_deltas: true,
        ..DbConfig::default()
    };
    config.exec.in_memory_view_default_limit_step_ms = limit;
    config.exec.in_memory_view_user_limit_step_ms = limit;
    let store = FdbStore::open_unsynced(database(dir.path(), config), schema()).unwrap();
    fill(&store, "numbers", numbers);
    store
}

fn fill(store: &FdbStore, table: &str, count: u64) {
    let create = format!("CREATE TABLE {table} (n BIGINT PRIMARY KEY)");
    sql(store, &create);
    let insert = format!("INSERT INTO {table} SELECT n FROM generate_series(1, {count}) s (n)");
    sql(store, &insert);
}

fn sql(store: &FdbStore, sql: &str) {
    SqlSession::new(Arc::clone(store.db()))
        .execute(sql)
        .unwrap();
}

/// Create a view as `user`, or as the host.
fn view(store: &FdbStore, user: Option<&str>, name: &str, query: &str) -> ViewReader {
    let mut session = SqlSession::new(Arc::clone(store.db()));
    session.set_user(user).unwrap();
    let create = format!("CREATE MATERIALIZED VIEW {name} IN MEMORY AS {query}");
    session.execute(&create).unwrap();
    session.open_view_cdc_reader_with_snapshot(name).unwrap().0
}

/// The number of changed rows that were waiting, or why the view was given up.
fn read(reader: &mut ViewReader) -> std::result::Result<usize, EvictionReason> {
    let mut count = 0;
    loop {
        match reader.next_batch() {
            Ok(None) => return Ok(count),
            Ok(Some(mut change)) => {
                while let Some(rows) = change.rows.next_batch().unwrap() {
                    count += rows.num_rows();
                }
            }
            Err(fdb::Error::ViewEvicted { reason, .. }) => return Err(reason),
            Err(err) => panic!("{err}"),
        }
    }
}

fn title(id: u64) -> String {
    format!("{id:x}")
}

fn rows(from: u64, count: u64) -> Vec<Row> {
    let ids = from..from + count;
    ids.map(|id| task(id, &title(id), 0)).collect()
}

fn inserts(from: u64, count: u64) -> Vec<Step> {
    let ids = from..from + count;
    ids.map(|id| insert(id, &title(id))).collect()
}

/// The time that this thread has worked. Unlike the time on the clock, it does not depend on what
/// else the computer does.
fn worked() -> Duration {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    Duration::from_nanos(text.split(' ').next().unwrap().parse().unwrap())
}

/// With so many numbers, [`WORK`] needs about 10 to 20 ms for [`BULK_ROWS`] rows.
fn numbers() -> u64 {
    static NUMBERS: OnceLock<u64> = OnceLock::new();
    *NUMBERS.get_or_init(|| {
        let mut numbers = 16;
        loop {
            let times = |with_view: bool| {
                let dir = TempDir::new();
                let store = open(&dir, 0, numbers);
                let _reader = with_view.then(|| view(&store, None, "probe", WORK));
                [0, 1, 2].map(|portion| {
                    let begin = worked();
                    let rows = rows(portion * COUNT, COUNT);
                    store.insert_shared_portion(TASKS, &rows).unwrap();
                    worked() - begin
                })
            };
            // Much more than what else differs between two commits.
            let without = times(false).into_iter().max().unwrap();
            let with = times(true).into_iter().min().unwrap();
            if with.saturating_sub(without) >= Duration::from_millis(40) {
                return numbers / 4;
            }
            numbers *= 2;
        }
    })
}

/// A device with the usual limit of 1 ms, so that [`WORK`] only survives with more time.
struct Device {
    roster: Roster,
    store: FdbStore,
    reader: ViewReader,
    _dir: TempDir,
}

impl Device {
    fn new() -> Self {
        let dir = TempDir::new();
        let store = open(&dir, 1, numbers());
        let reader = view(&store, None, "work", WORK);
        Self {
            roster: Roster::new(),
            store,
            reader,
            _dir: dir,
        }
    }

    /// Run something as a device, and return whether the view has had enough time.
    fn enough(
        &mut self,
        as_home: bool,
        run: impl FnOnce(&Self, &Member<'_>) -> Result<()>,
    ) -> bool {
        let schema = schema();
        let member = Member {
            schema: &schema,
            space: SPACE,
            device: if as_home {
                self.roster.home()
            } else {
                self.roster.me()
            },
        };
        self.roster.init(&member, &mut self.store.space(SPACE));
        run(self, &member).unwrap();
        self.has_enough()
    }

    fn has_enough(&mut self) -> bool {
        match read(&mut self.reader) {
            Ok(_) => true,
            Err(EvictionReason::TooSlow { limit }) => {
                assert_eq!(limit, Duration::from_millis(1));
                false
            }
            Err(reason) => panic!("{reason:?}"),
        }
    }

    fn entry(&self, number: u64, steps: Vec<Step>) -> Entry {
        let change = Change::new(&schema(), steps).unwrap();
        Entry::data(self.roster.other(), number, change)
    }

    fn receive(&self, member: &Member<'_>, first: u64, entries: &[Entry]) -> Result<()> {
        let tx = &mut self.store.space(SPACE);
        member.receive(tx, first, entries).map(|_| ())
    }
}

#[test]
fn only_many_rows_of_others_give_views_more_time() {
    let change = |count| Change::new(&schema(), inserts(1, count)).unwrap();

    // An app cannot get it, however much it changes at once, not even on the home.
    for home in [false, true] {
        let own = Device::new().enough(home, |device, member| {
            let tx = &mut device.store.space(SPACE);
            member.local(tx, &change(2 * COUNT)).map(|_| ())
        });
        assert!(!own);
    }

    // The rows of a whole transaction count, and the next one has the usual limit again.
    let mut device = Device::new();
    let bulk = device.enough(false, |device, member| {
        let half = COUNT / 2;
        let entries = [inserts(1, half), inserts(1 + half, half)];
        let entries: Vec<_> = (1..).zip(entries).collect();
        let entries: Vec<_> = (entries.into_iter())
            .map(|(number, steps)| device.entry(number, steps))
            .collect();
        device.receive(member, 1, &entries)
    });
    assert!(bulk);
    let schema = schema();
    let member = Member {
        schema: &schema,
        space: SPACE,
        device: device.roster.me(),
    };
    let few = [device.entry(3, inserts(3 * COUNT, COUNT - 1))];
    device.receive(&member, 3, &few).unwrap();
    assert!(!device.has_enough());

    // Rows that come and go in one transaction do not count.
    let difference = Device::new().enough(false, |device, member| {
        let gone = (1..=COUNT / 2).map(delete).collect();
        let entries = [
            device.entry(1, inserts(1, COUNT + COUNT / 4)),
            device.entry(2, gone),
        ];
        device.receive(member, 1, &entries)
    });
    assert!(!difference);

    // The home orders the changes of others.
    for (count, enough) in [(COUNT - 1, false), (COUNT, true)] {
        let ordered = Device::new().enough(true, |device, member| {
            let entry = device.entry(1, inserts(1, count));
            let tx = &mut device.store.space(SPACE);
            member
                .order(tx, entry.device, 1, &[entry.payload])
                .map(|_| ())
        });
        assert_eq!(ordered, enough, "{count}");
    }
}

#[test]
fn portions_of_a_new_space_give_views_more_time() {
    let mut device = Device::new();
    let portion = |device: &Device, from, count| {
        let rows = rows(from, count);
        device.store.insert_shared_portion(TASKS, &rows).unwrap();
    };
    portion(&device, 1, 5_000);
    assert_eq!(read(&mut device.reader), Ok(0));
    let deleted = device.store.delete_shared_portion(SPACE, TASKS, 5_000);
    assert_eq!(deleted, Ok(5_000));
    assert!(device.has_enough());
    portion(&device, 10_000, COUNT - 1);
    assert!(!device.has_enough());
}

/// The time has a limit here too, for each view and for all views of an app. Only those that exceed
/// it are given up, and the rows are written.
#[test]
fn views_that_need_too_much_are_given_up_in_large_changes_too() {
    let dir = TempDir::new();
    let store = open(&dir, 50, numbers());
    fill(&store, "more_numbers", 32 * numbers());
    let users = ["healthy", "many", "slow"];
    for user in users {
        let mut grants = vec![
            format!("CREATE USER {user}"),
            format!("GRANT CREATE VIEW ON DATABASE TO {user}"),
        ];
        let tables = ["tasks", "numbers", "more_numbers"];
        grants.extend(tables.map(|table| format!("GRANT SELECT ON {table} TO {user}")));
        let grants: Vec<_> = grants.iter().map(String::as_str).collect();
        store.db().change_rights(&grants).unwrap();
    }
    let mut list = view(&store, Some("healthy"), "list", LIST);
    let mut work = view(&store, Some("healthy"), "work", WORK);
    let mut slow = view(&store, Some("slow"), "slow", SLOW);
    let mut beside = view(&store, Some("slow"), "beside", LIST);
    let many = (0..60).map(|n| view(&store, Some("many"), &format!("many_{n}"), WORK));
    let mut many: Vec<_> = many.collect();

    store.insert_shared_portion(TASKS, &rows(1, COUNT)).unwrap();
    assert_eq!(read(&mut list), Ok(BULK_ROWS));
    assert_eq!(read(&mut work), Ok(0));
    let limit = BULK_VIEW_TIME;
    assert_eq!(read(&mut slow), Err(EvictionReason::TooSlow { limit }));
    // A view beside it goes on, because one view cannot use up the time of its app.
    assert_eq!(read(&mut beside), Ok(BULK_ROWS));
    let limit = BULK_USER_TIME;
    let gone = many.iter_mut().filter_map(|reader| read(reader).err());
    let gone: Vec<_> = gone.collect();
    assert!(!gone.is_empty());
    for reason in gone {
        assert_eq!(reason, EvictionReason::UserTooSlow { limit });
    }

    // All rows were written, and the views that are left go on.
    store.insert_shared_portion(TASKS, &rows(9_000, 3)).unwrap();
    assert_eq!(read(&mut list), Ok(3));
    assert_eq!(read(&mut work), Ok(0));
    let count = store.count_shared_space_rows(SPACE, TASKS);
    assert_eq!(count, Ok(COUNT + 3));
}
