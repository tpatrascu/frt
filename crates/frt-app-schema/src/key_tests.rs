use std::collections::HashMap;

use fdb_query::local::{LocalLimits, LocalQuery, LocalTable, LocalView};
use fdb_query::types::{ColumnDef, DataType, Value};

use super::{Uniqueness, check};
use crate::error::Error;
use crate::params::Translated;
use crate::query::{Source, bind};
use crate::schema::AppSchema;
use crate::test_schema::{ID, INT, value};

/// All values are small, so that random rows often have the same ones.
const TABLES: &str = "
    CREATE TABLE tasks (
        space BIGINT UNSIGNED, id BIGINT UNSIGNED, list BIGINT UNSIGNED, code BIGINT UNSIGNED NOT NULL,
        slot BIGINT UNSIGNED, title VARCHAR(10) NOT NULL, done BOOLEAN NOT NULL,
        PRIMARY KEY (space, id), UNIQUE (space, code), UNIQUE (space, slot)
    );
    CREATE TABLE lists (
        space BIGINT UNSIGNED, id BIGINT UNSIGNED, name VARCHAR(10) NOT NULL, PRIMARY KEY (space, id)
    );
    CREATE TABLE points (
        at DOUBLE PRECISION PRIMARY KEY, votes BIGINT NOT NULL
    ) WITH (sync = 'none');";

fn sources() -> Vec<Source> {
    let schema = AppSchema::parse(TABLES).unwrap();
    let mut sources: Vec<_> = schema.tables().iter().map(Source::from).collect();
    let columns = |names: [&str; 2]| names.map(|name| ColumnDef::new(name, ID, true)).to_vec();
    // The results of other queries. The key of the last one is not known.
    for (name, keys) in [
        ("perlist", Some(vec![vec![0]])),
        ("total", Some(vec![vec![]])),
        ("other", None),
    ] {
        sources.push(Source {
            table: LocalTable::new(name, columns(["list", "n"])),
            keys,
            large: false,
        });
    }
    sources
}

struct Case {
    query: Translated,
    bound: LocalQuery,
    key: Vec<usize>,
    result: Result<Uniqueness, Error>,
}

/// `key` has names of columns.
fn case(sql: &str, key: &str) -> Case {
    let mut declared = vec![
        value("p", ID),
        value("i", INT),
        value("f", DataType::Float64),
    ];
    declared.retain(|param| sql.contains(&format!("${}", param.name)));
    let (query, sources) = (Translated::new(sql, &declared).unwrap(), sources());
    let bound = bind(&query, &sources).unwrap_or_else(|err| panic!("{sql}: {err}"));
    let names: Vec<_> = bound
        .columns()
        .iter()
        .map(|column| column.name.clone())
        .collect();
    let position = |name: &str| names.iter().position(|known| known == name).unwrap();
    let key: Vec<_> = key.split_whitespace().map(position).collect();
    let result = check(&query, &sources, &names, &key);
    Case {
        query,
        bound,
        key,
        result,
    }
}

/// SplitMix64, as in `frt-sim`.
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

/// Random rows that respect all keys.
fn rows_of(source: &Source, rng: &mut Rng) -> Vec<Vec<Value>> {
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let count = [0, 1, 6, 12][rng.below(4) as usize];
    for _ in 0..count {
        let columns = source.table.columns().iter();
        let row: Vec<_> = columns
            .map(|column| match (column.data_type, rng.below(3)) {
                (_, 0) if column.nullable => Value::Null,
                (DataType::Bool, no) => Value::Bool(no == 1),
                (DataType::Int64, _) => Value::Int64((1 << 53) + rng.below(2) as i64),
                (DataType::Float64, no) => Value::Float64([0.0, -0.0, 1.0][no as usize]),
                (DataType::VarChar, no) => Value::VarChar(["a", "b", "c"][no as usize].into()),
                _ => Value::UInt64(rng.below(3)),
            })
            .collect();
        let is_free = |key: &Vec<usize>| {
            let same = |other: &Vec<Value>| {
                key.iter()
                    .all(|&no| format!("{:?}", row[no]) == format!("{:?}", other[no]))
            };
            !rows.iter().any(same)
        };
        // Without a known key, this one has the first column.
        let first = vec![vec![0]];
        let mut keys = source.keys.as_ref().unwrap_or(&first).iter();
        if keys.all(is_free) {
            rows.push(row);
        }
    }
    rows
}

/// Whether two rows of the result have the same key, for some rows of the tables.
fn can_repeat(case: &Case, sql: &str) -> bool {
    let sources = sources();
    let mut rng = Rng(7);
    let values: Vec<_> = (case.query.types().into_iter())
        .map(|ty| match ty {
            DataType::Int64 => Value::Int64(1),
            DataType::Float64 => Value::Float64((1_u64 << 53) as f64),
            _ => Value::UInt64(1),
        })
        .collect();
    (0..100).any(|_| {
        let limits = LocalLimits::memory(8 << 20);
        let view = LocalView::create(&case.bound, &values, limits, |name, add| {
            let source = sources.iter().find(|source| source.table.name() == name);
            let source = source.unwrap();
            let rows = rows_of(source, &mut rng);
            add(source.table.batch(rows)?)
        });
        let view = view.unwrap_or_else(|err| panic!("{sql}: {err}"));
        let mut counts: HashMap<String, i64> = HashMap::new();
        for (row, weight) in view.rows().to_vec().unwrap() {
            let key: Vec<_> = case.key.iter().map(|&no| &row[no]).collect();
            *counts.entry(format!("{key:?}")).or_default() += weight;
        }
        counts.values().any(|&count| count > 1)
    })
}

/// A proven key never repeats with random rows, and a refused one does.
#[test]
fn keys_are_accepted_exactly_if_they_are_unique() {
    let proven = [
        // One table: the primary key, also with fixed columns.
        ("SELECT space, id FROM tasks", "space id"),
        ("SELECT * FROM tasks", "id space title"),
        ("SELECT t.*, done AS d FROM tasks t", "space id"),
        ("SELECT space AS s, id AS i FROM tasks", "i s"),
        ("SELECT s, i FROM tasks AS t(s, i)", "i s"),
        ("SELECT id FROM tasks WHERE space = $p", "id"),
        (
            "SELECT id, title FROM public.tasks WHERE NOT done AND ($p) = (tasks.space)",
            "id",
        ),
        ("SELECT id FROM tasks WHERE space = 1 AND list = 2", "id"),
        ("SELECT list, id FROM tasks WHERE space = list", "id list"),
        ("SELECT title FROM tasks WHERE space = $p AND id = $p", ""),
        // A UNIQUE without NULL.
        ("SELECT space, code FROM tasks", "code space"),
        ("SELECT code FROM tasks WHERE space = $p", "code"),
        // GROUP BY.
        (
            "SELECT list, count(*) AS n FROM tasks GROUP BY list",
            "list",
        ),
        (
            "SELECT list, count(*) AS n FROM tasks WHERE space = $p GROUP BY space, list",
            "list",
        ),
        (
            "SELECT upper(title) AS t FROM tasks GROUP BY upper(title)",
            "t",
        ),
        (
            "SELECT title AS t FROM tasks GROUP BY title, upper(title), 1",
            "t",
        ),
        (
            "SELECT space, id, title FROM tasks GROUP BY space, id, title",
            "space id",
        ),
        (
            "SELECT l.space, l.id, l.name, count(*) AS n FROM lists l
             JOIN tasks t ON t.space = l.space AND t.list = l.id GROUP BY l.space, l.id, l.name",
            "space id",
        ),
        (
            "SELECT l.id, count(*) AS n FROM lists l JOIN tasks t ON t.space = l.space
             WHERE t.space = $p GROUP BY l.space, l.id, l.name",
            "id",
        ),
        (
            "SELECT l.space, l.id, l.name, t.done FROM tasks t
             LEFT JOIN lists l ON t.space = l.space AND t.list = l.id
             GROUP BY l.space, l.id, l.name, t.done",
            "space id done",
        ),
        // Numbers of different types are compared exactly, and `0.0` is not `-0.0`.
        ("SELECT at, votes FROM points WHERE at = 0.0", ""),
        ("SELECT at, votes FROM points WHERE at = 0", ""),
        (
            "SELECT votes, count(*) AS n FROM points WHERE votes = $f GROUP BY votes",
            "",
        ),
        ("SELECT id FROM tasks WHERE space = $i", "id"),
        (
            "SELECT count(*) AS n FROM points WHERE votes = (-(5)) GROUP BY votes",
            "",
        ),
        // One row.
        ("SELECT count(*) AS n FROM tasks", ""),
        ("SELECT sum(votes) + 1 AS n FROM points", "n"),
        ("SELECT title FROM tasks ORDER BY id, space LIMIT 1", ""),
        // DISTINCT.
        ("SELECT DISTINCT list, title FROM tasks", "list title"),
        (
            "SELECT DISTINCT space, title FROM tasks WHERE space = $p",
            "title",
        ),
        ("SELECT DISTINCT space, id, title FROM tasks", "id space"),
        ("SELECT DISTINCT ON (list) list, title FROM tasks", "list"),
        // Results of other queries. Two of them have a key with NULL, or none.
        ("SELECT list, n FROM PerList", "list"),
        ("SELECT n FROM Total", ""),
        ("SELECT list, sum(n) AS n FROM Other GROUP BY list", "list"),
    ];
    for (sql, key) in proven {
        let case = case(sql, key);
        assert_eq!(case.result, Ok(Uniqueness::Proven), "{sql}, key: {key}");
        assert!(!can_repeat(&case, sql), "{sql}, key: {key}");
    }

    let refused = [
        // `ON` of an outer join does not hold for all rows.
        (
            "SELECT l.id, count(*) AS n FROM lists l
             LEFT JOIN tasks t ON t.list = l.id AND l.space = $p GROUP BY l.space, l.id",
            "id",
            "add `space` to SELECT",
        ),
        (
            "SELECT space, id FROM tasks WHERE space = list + 0",
            "id",
            "Missing: `space`",
        ),
        ("SELECT space, id FROM tasks", "id", "Missing: `space`"),
        ("SELECT space, id FROM tasks", "", "Missing: `space`, `id`"),
        (
            "SELECT id FROM tasks",
            "id",
            "add `space` to SELECT and to `key:`",
        ),
        (
            "SELECT id FROM tasks WHERE space = $p OR done",
            "id",
            "Missing: `space`",
        ),
        (
            "SELECT id FROM tasks WHERE space >= $p",
            "id",
            "Missing: `space`",
        ),
        (
            "SELECT id FROM tasks WHERE NOT (space = $p)",
            "id",
            "Missing: `space`",
        ),
        (
            "SELECT id FROM tasks WHERE space = ANY(ARRAY[0, 1])",
            "id",
            "Missing: `space`",
        ),
        (
            "SELECT id + 0 AS id FROM tasks WHERE space = list",
            "id",
            "is (space, id)",
        ),
        (
            "SELECT space, id / 2 AS id FROM tasks",
            "space id",
            "add `id` to SELECT",
        ),
        (
            "SELECT space, slot FROM tasks",
            "space slot",
            "Missing: `id`",
        ),
        (
            "SELECT code, title FROM tasks WHERE done",
            "code",
            "a UNIQUE of 'tasks' is (space, code)",
        ),
        (
            "SELECT s, i FROM tasks AS t(s, i)",
            "i",
            "add `s` to `key:`",
        ),
        (
            "SELECT space AS s, id FROM tasks",
            "id",
            "add `s` to `key:`",
        ),
        (
            "SELECT list, done FROM tasks GROUP BY list, done",
            "list",
            "add `done` to `key:`",
        ),
        (
            "SELECT list FROM tasks GROUP BY list, done",
            "list",
            "add `done` to SELECT",
        ),
        (
            "SELECT list, count(*) AS n FROM tasks GROUP BY list",
            "n",
            "GROUP BY makes a row",
        ),
        (
            "SELECT count(*) AS n FROM tasks GROUP BY upper(title), 1",
            "n",
            "Missing: `upper(title)`",
        ),
        (
            "SELECT l.space, l.id, t.done FROM lists l JOIN tasks t ON t.list = l.id
             GROUP BY l.space, l.id, t.done",
            "space id",
            "add `done` to `key:`",
        ),
        (
            "SELECT DISTINCT space, title FROM tasks",
            "space",
            "DISTINCT leaves a row",
        ),
        (
            "SELECT DISTINCT ON (list, done) list, title FROM tasks",
            "list",
            "Missing: `done`",
        ),
        (
            "SELECT list, n FROM PerList",
            "n",
            "the primary key of 'perlist' is (list)",
        ),
        ("SELECT id FROM tasks LIMIT 10", "id", "Missing: `space`"),
    ];
    for (sql, key, message) in refused {
        let case = case(sql, key);
        let err = case.result.as_ref().unwrap_err().to_string();
        assert!(err.contains(message), "{sql}, key: {key}: {err}");
        assert!(can_repeat(&case, sql), "{sql}, key: {key}");
    }
}

/// What only the rows show is accepted.
#[test]
fn keys_that_cannot_be_proven_are_accepted() {
    let cases = [
        // `USING` makes one column of two, so this is not even checked with `GROUP BY`.
        (
            "SELECT space, count(*) AS n FROM tasks JOIN lists USING (space) GROUP BY space",
            "n",
        ),
        (
            "SELECT t.space, t.id, l.name FROM tasks t JOIN lists l ON t.list = l.id",
            "id",
        ),
        ("SELECT t.id FROM tasks t JOIN lists l USING (space)", "id"),
        ("SELECT id FROM tasks UNION SELECT id FROM lists", "id"),
        ("SELECT id FROM (SELECT id FROM tasks) AS t", "id"),
        (
            "WITH tasks AS (SELECT list AS id FROM tasks) SELECT id FROM tasks",
            "id",
        ),
    ];
    for (sql, key) in cases {
        assert_eq!(case(sql, key).result, Ok(Uniqueness::Unknown), "{sql}");
    }
    let found = case("SELECT list AS l, n FROM Other WHERE n = $p", "l").result;
    let expected = Uniqueness::IfKeyIn {
        source: "other".into(),
        columns: vec!["list".into(), "n".into()],
    };
    assert_eq!(found, Ok(expected));
}

/// `NULL` in the key of a source can be a row, or stand for none.
#[test]
fn a_join_without_a_match_is_not_a_row_with_null() {
    let sql = "SELECT p.list, p.n FROM tasks t LEFT JOIN PerList p ON p.list = t.list
               GROUP BY p.list, p.n";
    let err = case(sql, "list").result.unwrap_err().to_string();
    assert!(err.contains("Missing: `n`"), "{err}");
}
