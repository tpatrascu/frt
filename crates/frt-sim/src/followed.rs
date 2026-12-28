//! Live queries of the apps in the random runs of [`apps`](crate::apps).
//!
//! The simple version of each query is a loop over all rows that the app may see. It computes the
//! result anew after each step. The app only has what the bundles contain, and must have the same.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use frt_store::answer::Answer;
use frt_store::app::{App, Query};
use frt_store::bundle::{Change, LiveId};
use frt_store::live::Group;
use frt_sync::schema::{ColumnType, TableNo};
use frt_sync::value::{Row, Value};

use crate::apps::{Counts, Rights, SPACES};
use crate::live_link::{PATIENCE, Result, Rows, add};
use crate::reference::Tables;
use crate::rng::Rng;
use crate::tables::{LISTS, SAMPLES, TASKS};

const ID: ColumnType = ColumnType::UInt64;
const INT: ColumnType = ColumnType::Int64;
const TEXT: ColumnType = ColumnType::Text { max_bytes: 200 };

struct Followed {
    sql: &'static str,
    types: &'static [ColumnType],
    /// The columns that it reads.
    needs: &'static [(TableNo, &'static [&'static str])],
    /// The same as `sql` for these complete rows.
    rows: fn(&Tables, &[Value]) -> Vec<Row>,
}

/// The values of some columns of each row that meets the condition.
fn pick(tables: &Tables, no: TableNo, columns: &[usize], test: impl Fn(&Row) -> bool) -> Vec<Row> {
    let rows = tables[&no].values().filter(|row| test(row));
    rows.map(|row| columns.iter().map(|no| row[*no].clone()).collect())
        .collect()
}

/// As in SQL, where nothing equals `NULL`.
fn equal(a: &Value, b: &Value) -> bool {
    *a != Value::Null && a == b
}

fn whole(value: &Value) -> Option<i64> {
    match value {
        Value::Int64(n) => Some(*n),
        _ => None,
    }
}

const FOLLOWED: [Followed; 11] = [
    Followed {
        sql: "SELECT id, title FROM tasks WHERE space = $1",
        types: &[ID],
        needs: &[(TASKS, &["space", "id", "title"])],
        rows: |tables, values| pick(tables, TASKS, &[1, 3], |row| equal(&row[0], &values[0])),
    },
    Followed {
        sql: "SELECT space, id, votes FROM tasks WHERE title = $1 AND votes >= $2",
        types: &[TEXT, INT],
        needs: &[(TASKS, &["space", "id", "title", "votes"])],
        rows: |tables, values| {
            pick(tables, TASKS, &[0, 1, 5], |row| {
                let least = whole(&values[1]);
                equal(&row[3], &values[0]) && least.is_some_and(|n| whole(&row[5]) >= Some(n))
            })
        },
    },
    // Some titles are there more than once.
    Followed {
        sql: "SELECT title FROM tasks",
        types: &[],
        needs: &[(TASKS, &["title"])],
        rows: |tables, _| pick(tables, TASKS, &[3], |_| true),
    },
    Followed {
        sql: "SELECT space, code FROM samples",
        types: &[],
        needs: &[(SAMPLES, &["space", "code"])],
        rows: |tables, _| pick(tables, SAMPLES, &[0, 1], |_| true),
    },
    Followed {
        sql: "SELECT single, double FROM samples WHERE space = $1",
        types: &[ID],
        needs: &[(SAMPLES, &["space", "single", "double"])],
        rows: |tables, values| pick(tables, SAMPLES, &[6, 7], |row| equal(&row[0], &values[0])),
    },
    Followed {
        sql: "SELECT space, count(*) AS n, count(title) AS titles FROM tasks GROUP BY space",
        types: &[],
        needs: &[(TASKS, &["space", "title"])],
        rows: |tables, _| {
            let mut groups = BTreeMap::<Value, [i64; 2]>::new();
            for row in tables[&TASKS].values() {
                let group = groups.entry(row[0].clone()).or_default();
                group[0] += 1;
                group[1] += i64::from(row[3] != Value::Null);
            }
            let groups = groups.into_iter();
            groups
                .map(|(space, [all, titles])| vec![space, Value::Int64(all), Value::Int64(titles)])
                .collect()
        },
    },
    Followed {
        sql: "SELECT count(*) AS n, max(votes) AS votes FROM tasks WHERE votes <> $1",
        types: &[INT],
        needs: &[(TASKS, &["votes"])],
        rows: |tables, values| {
            let votes = tables[&TASKS].values().filter_map(|row| whole(&row[5]));
            let other = whole(&values[0]);
            let votes: Vec<_> =
                (votes.filter(|n| other.is_some_and(|other| other != *n))).collect();
            let most = votes.iter().max().map_or(Value::Null, |n| Value::Int64(*n));
            vec![vec![Value::Int64(votes.len() as i64), most]]
        },
    },
    Followed {
        sql: "SELECT l.name, t.title FROM lists l JOIN tasks t ON t.space = l.space AND t.list = l.id",
        types: &[],
        needs: &[
            (LISTS, &["space", "id", "name"]),
            (TASKS, &["space", "list", "title"]),
        ],
        rows: |tables, _| {
            let mut found = Vec::new();
            for list in tables[&LISTS].values() {
                for task in tables[&TASKS].values() {
                    if equal(&task[0], &list[0]) && equal(&task[2], &list[1]) {
                        found.push(vec![list[2].clone(), task[3].clone()]);
                    }
                }
            }
            found
        },
    },
    Followed {
        sql: "SELECT l.name, s.code FROM lists l JOIN samples s ON s.space = l.space WHERE l.id = $1",
        types: &[ID],
        needs: &[
            (LISTS, &["space", "id", "name"]),
            (SAMPLES, &["space", "code"]),
        ],
        rows: |tables, values| {
            let mut found = Vec::new();
            for list in tables[&LISTS].values() {
                for sample in tables[&SAMPLES].values() {
                    if equal(&list[1], &values[0]) && equal(&sample[0], &list[0]) {
                        found.push(vec![list[2].clone(), sample[1].clone()]);
                    }
                }
            }
            found
        },
    },
    Followed {
        sql: "SELECT DISTINCT title FROM tasks WHERE space = $1",
        types: &[ID],
        needs: &[(TASKS, &["space", "title"])],
        rows: |tables, values| {
            let titles = pick(tables, TASKS, &[3], |row| equal(&row[0], &values[0]));
            BTreeSet::from_iter(titles).into_iter().collect()
        },
    },
    Followed {
        sql: "SELECT space, id, title FROM tasks ORDER BY space DESC, id LIMIT 3",
        types: &[],
        needs: &[(TASKS, &["space", "id", "title"])],
        rows: |tables, _| {
            let mut rows = pick(tables, TASKS, &[0, 1, 3], |_| true);
            rows.sort_by(|a, b| b[0].cmp(&a[0]).then(a[1].cmp(&b[1])));
            rows.truncate(3);
            rows
        },
    },
];

impl Followed {
    fn is_allowed(&self, rights: &Rights) -> bool {
        self.needs.iter().all(|(no, columns)| {
            let table = rights.table(*no);
            table.is_some_and(|table| columns.iter().all(|name| table.read.contains(name)))
        })
    }

    fn expected(&self, rights: &Rights, tables: &Tables, values: &[Value]) -> Rows {
        let mut visible = tables.clone();
        for (no, rows) in &mut visible {
            rows.retain(|_, row| rights.sees(*no, row));
        }
        let mut rows = Rows::new();
        for row in (self.rows)(&visible, values) {
            *rows.entry(row).or_default() += 1;
        }
        rows
    }

    fn random_values(&self, rng: &mut Rng, tables: &Tables) -> Vec<Value> {
        let tasks: Vec<_> = tables[&TASKS].values().collect();
        let value = |ty: &ColumnType| {
            if rng.percent(8) {
                return Value::Null;
            }
            let task = (!tasks.is_empty()).then(|| rng.pick(&tasks));
            match ty {
                ColumnType::UInt64 => Value::UInt64(*rng.pick(&SPACES)),
                ColumnType::Int64 => task.map_or(Value::Int64(0), |task| task[5].clone()),
                _ => task.map_or(Value::Text("a".into()), |task| task[3].clone()),
            }
        };
        self.types.iter().map(value).collect()
    }
}

/// The positions of all queries that an app with these rights can have.
pub fn known(rights: &Rights) -> Vec<usize> {
    let all = 0..FOLLOWED.len();
    all.filter(|no| FOLLOWED[*no].is_allowed(rights)).collect()
}

pub fn queries(known: &[usize]) -> Vec<Query> {
    let query = |no: &usize| Query::new(FOLLOWED[*no].sql, FOLLOWED[*no].types);
    known.iter().map(query).collect()
}

struct Live {
    /// The position in [`FOLLOWED`].
    query: usize,
    /// The values that the rows belong to.
    shown: Vec<Value>,
    /// Other values that the app has asked for.
    wanted: Option<Vec<Value>>,
    rows: Option<Rows>,
    /// The rights have changed since the last bundle.
    may_begin_again: bool,
    /// In between, the app could not read all of it.
    may_be_revoked: bool,
}

/// What an app knows about its live queries.
pub struct Follower {
    group: Group,
    told: Arc<AtomicUsize>,
    /// What `told` was after the last bundle.
    told_before: usize,
    /// The same before the last bundle. What came with it can also have been the next notice.
    told_early: usize,
    /// Of the package, as positions in [`FOLLOWED`].
    known: Vec<usize>,
    /// The store can drop its views as soon as it leaves something unread.
    rests: bool,
    lives: BTreeMap<LiveId, Live>,
    version: u64,
    /// Something may have changed for the app since the last bundle.
    is_touched: bool,
}

fn failed(what: &str) -> impl Fn(Answer) -> String {
    move |answer| format!("{what}: {answer:?}")
}

impl Follower {
    /// `known` are the live queries in the package of the app. With `rests`, it does not need a
    /// reason for new rows, if it was told of something.
    pub fn new(app: &App, known: Vec<usize>, rests: bool) -> Result<Self> {
        let told = Arc::new(AtomicUsize::new(0));
        let telling = Arc::clone(&told);
        let group = app.open_group(move || {
            telling.fetch_add(1, Ordering::SeqCst);
        });
        Ok(Self {
            group: group.map_err(failed("no group"))?,
            told,
            told_before: 0,
            told_early: 0,
            known,
            rests,
            lives: BTreeMap::new(),
            version: 0,
            is_touched: true,
        })
    }

    /// Follow every query of the package.
    pub fn add_all(&mut self, rng: &mut Rng, rights: &Rights, tables: &Tables) -> Result {
        (0..self.known.len()).try_for_each(|number| self.add(number, rng, rights, tables))
    }

    fn add(&mut self, number: usize, rng: &mut Rng, rights: &Rights, tables: &Tables) -> Result {
        let query = self.known[number];
        let values = FOLLOWED[query].random_values(rng, tables);
        let is_allowed = FOLLOWED[query].is_allowed(rights);
        let live = match self.group.add(number, &values) {
            Ok(live) => live,
            Err(Answer::Revoked) if !is_allowed => return Ok(()),
            Err(answer) => return Err(format!("a query was refused: {answer:?}")),
        };
        let new = Live {
            query,
            shown: values,
            wanted: None,
            rows: None,
            may_begin_again: false,
            may_be_revoked: !is_allowed,
        };
        self.is_touched = true;
        match self.lives.insert(live, new) {
            Some(_) => Err("two queries have the same number".into()),
            None => Ok(()),
        }
    }

    /// Add, change or remove a query. Returns what it did.
    pub fn step(
        &mut self,
        rng: &mut Rng,
        rights: &Rights,
        tables: &Tables,
        counts: &mut Counts,
    ) -> Result<&'static str> {
        let ids: Vec<_> = self.lives.keys().copied().collect();
        if !self.known.is_empty() && ids.len() < 6 && (ids.is_empty() || rng.percent(50)) {
            let number = rng.below(self.known.len());
            self.add(number, rng, rights, tables)?;
            counts.add("live queries added");
            return Ok("adds a live query");
        }
        if ids.is_empty() {
            return Ok("has no live query");
        }
        let id = *rng.pick(&ids);
        self.is_touched = true;
        if rng.percent(30) {
            self.group.remove(id);
            self.lives.remove(&id);
            counts.add("live queries removed");
            return Ok("removes a live query");
        }
        let live = self.lives.get_mut(&id).unwrap();
        let values = FOLLOWED[live.query].random_values(rng, tables);
        match self.group.change(id, &values) {
            Ok(()) => live.wanted = Some(values),
            // It has ended, and the app will only know with the next bundle.
            Err(Answer::NotFound | Answer::Revoked) if live.may_be_revoked => {}
            Err(answer) => return Err(format!("other values were refused: {answer:?}")),
        }
        counts.add("live queries with other values");
        Ok("asks for other values")
    }

    pub fn rights_changed(&mut self, rights: &Rights) {
        self.is_touched = true;
        for live in self.lives.values_mut() {
            live.may_begin_again = true;
            live.may_be_revoked |= !FOLLOWED[live.query].is_allowed(rights);
        }
    }

    /// Whether the app has all rows, and nothing but a change of rows can bring something new.
    fn is_settled(&self) -> bool {
        self.lives.values().all(|live| {
            live.rows.is_some()
                && live.wanted.is_none()
                && !live.may_begin_again
                && !live.may_be_revoked
        })
    }

    fn has_changed(&self, rights: &Rights, tables: &Tables) -> bool {
        self.lives.values().any(|live| {
            let expected = FOLLOWED[live.query].expected(rights, tables, &live.shown);
            live.rows.as_ref().is_some_and(|rows| *rows != expected)
        })
    }

    /// Something was committed, or could have been.
    pub fn committed(&mut self, rights: &Rights, tables: &Tables) {
        self.is_touched |= self.has_changed(rights, tables);
    }

    /// Take a bundle. If the app has everything, it must have been told exactly if there is
    /// something in it.
    pub fn look(&mut self, rights: &Rights, tables: &Tables, counts: &mut Counts) -> Result {
        if !self.is_settled() {
            return self.take(rights, tables, counts).map(drop);
        }
        if !self.is_touched {
            counts.add("not told of anything");
            return match self.take(rights, tables, counts)? {
                0 => Ok(()),
                _ => Err("an app has noticed something that does not concern it".into()),
            };
        }
        if self.has_changed(rights, tables) {
            let begin = Instant::now();
            while self.told_at_last() == self.told_before {
                if begin.elapsed() > PATIENCE {
                    return Err("an app was not told of a change".into());
                }
                std::thread::yield_now();
            }
            counts.add("told of a change");
            if self.take(rights, tables, counts)? == 0 {
                return Err("an app was told, but there is nothing".into());
            }
            return Ok(());
        }
        self.take(rights, tables, counts).map(drop)
    }

    fn told_at_last(&self) -> usize {
        self.told.load(Ordering::SeqCst)
    }

    /// Returns the number of parts.
    fn take(&mut self, rights: &Rights, tables: &Tables, counts: &mut Counts) -> Result<usize> {
        let before = self.told_at_last();
        if before > self.told_before + 1 {
            return Err("an app was told twice before a bundle".into());
        }
        let bundle = self.group.take().map_err(failed("no bundle"))?;
        let is_told = self.told_at_last() != self.told_before;
        let can_rest = self.rests && self.told_at_last() != self.told_early;
        self.told_early = before;
        if bundle.version < self.version {
            return Err(format!("version {} after {}", bundle.version, self.version));
        }
        self.version = bundle.version;
        counts.add("bundles");
        let count = bundle.parts.len();
        for part in bundle.parts {
            let live = self.lives.get_mut(&part.live);
            let live = live.ok_or("a part for a query that is gone")?;
            let sql = FOLLOWED[live.query].sql;
            match part.change {
                Change::Snapshot(batches) => {
                    let is_new = live.rows.is_none();
                    match live.wanted.take() {
                        Some(values) => live.shown = values,
                        None if is_new || live.may_begin_again => {}
                        None if can_rest => counts.add("new rows after a rest"),
                        None => return Err(format!("{sql}: a snapshot for no reason")),
                    }
                    let rows = live.rows.insert(Rows::new());
                    batches.iter().try_for_each(|batch| add(rows, batch))?;
                    counts.add(if is_new {
                        "first rows of a live query"
                    } else {
                        "new rows of a live query"
                    });
                }
                Change::Delta(batch) => {
                    let rows = live.rows.as_mut().ok_or("changes before the rows")?;
                    add(rows, &batch)?;
                    counts.add("changes of a live query");
                }
                Change::Ended(Answer::Revoked) if live.may_be_revoked => {
                    counts.add("live queries revoked");
                    self.lives.remove(&part.live);
                }
                Change::Ended(answer) => return Err(format!("{sql} has ended: {answer:?}")),
            }
        }
        for live in self.lives.values_mut() {
            let query = &FOLLOWED[live.query];
            let Some(rows) = &live.rows else {
                continue;
            };
            if !query.is_allowed(rights) {
                return Err(format!("{} goes on without the rights", query.sql));
            }
            let expected = query.expected(rights, tables, &live.shown);
            if *rows != expected {
                return Err(format!(
                    "{} {:?} has the rows {rows:#?}\ninstead of {expected:#?}",
                    query.sql, live.shown
                ));
            }
            (live.may_begin_again, live.may_be_revoked) = (false, false);
        }
        // A pending snapshot may finish just after an empty bundle. Only settled queries
        // are guaranteed to stay quiet until the next write.
        if !self.is_touched && count == 0 && is_told && self.is_settled() {
            return Err("an app was told of nothing".into());
        }
        self.told_before = self.told_at_last();
        self.is_touched = false;
        Ok(count)
    }

    /// Take bundles until the app has everything.
    pub fn settle(&mut self, rights: &Rights, tables: &Tables, counts: &mut Counts) -> Result {
        let begin = Instant::now();
        loop {
            self.take(rights, tables, counts)?;
            if self.is_settled() {
                return Ok(());
            }
            if begin.elapsed() > PATIENCE {
                return Err("the rows of a live query do not come".into());
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}
