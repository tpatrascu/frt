use std::collections::BTreeMap;
use std::sync::Arc;

use fdb::{Database, DbConfig, SqlResult, SqlSession};
use frt_sync::schema::ColumnType;
use frt_sync::tx_fdb::{row_from_fdb, to_fdb};
use frt_sync::value::{Row, Value};

use super::*;
use crate::test_store::TempDir;
use crate::waiting::rows_of;

const TEXT: ColumnType = ColumnType::Text { max_bytes: 1000 };
const BYTES: ColumnType = ColumnType::Bytes { max_bytes: 1000 };

/// Name, type for the database, and type of a parameter.
const COLUMNS: [(&str, &str, ColumnType); 9] = [
    ("a", "BOOLEAN", ColumnType::Bool),
    ("b", "INT", ColumnType::Int32),
    ("c", "BIGINT", ColumnType::Int64),
    ("d", "UINT64", ColumnType::UInt64),
    ("e", "REAL", ColumnType::Float32),
    ("f", "DOUBLE", ColumnType::Float64),
    ("g", "TIMESTAMP", ColumnType::Timestamp),
    ("h", "VARCHAR", TEXT),
    ("i", "VARBYTES", BYTES),
];

fn tables() -> Vec<LocalTable> {
    let columns = COLUMNS.iter().map(|(name, _, ty)| ColumnDef {
        name: (*name).into(),
        data_type: data_type(ty),
        nullable: true,
        default: None,
    });
    vec![LocalTable::new("t", columns.collect())]
}

fn shape(sql: &str, params: &[ColumnType]) -> Refused<Shape> {
    Shape::new(&Query::new(sql, params), &tables())
}

/// Numbers that look random, always the same ones.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    /// Often something at the edge of what is possible.
    fn number(&mut self) -> u64 {
        let edges = [
            0,
            1,
            u64::MAX,
            1 << 63,
            (1 << 63) - 1,
            1 << 31,
            (1 << 31) - 1,
        ];
        match self.below(3) {
            0 => edges[self.below(edges.len())],
            1 => self.next() >> self.below(64),
            _ => self.next(),
        }
    }

    fn text(&mut self) -> String {
        let parts = [
            "'", "''", "\\", "\\'", "$1", "--", "/*", "*/", ";", "\"", "\0", "\n", "ü", "🦀", "%",
            "NULL", "a", " ", "$$", "E'", "\u{202e}", "\u{feff}", "{", "?", ":x", "0",
        ];
        let count = self.below(8);
        (0..count).map(|_| parts[self.below(parts.len())]).collect()
    }

    fn value(&mut self, ty: &ColumnType) -> Value {
        let number = self.number();
        match ty {
            _ if self.below(20) == 0 => Value::Null,
            ColumnType::Bool => Value::Bool(number.is_multiple_of(2)),
            ColumnType::Int32 => Value::Int32(number as i32),
            ColumnType::Int64 => Value::Int64(number as i64),
            ColumnType::UInt64 => Value::UInt64(number),
            ColumnType::Float32 => {
                let some = [
                    0.0,
                    -0.0,
                    f32::NAN,
                    -f32::NAN,
                    f32::from_bits(0x7fc0_0001),
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                ];
                let any = f32::from_bits(number as u32);
                Value::Float32(some.get(self.below(12)).copied().unwrap_or(any))
            }
            ColumnType::Float64 => {
                let some = [
                    0.0,
                    -0.0,
                    f64::NAN,
                    -f64::NAN,
                    f64::from_bits(0x7ff8_0000_0000_0001),
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                ];
                let any = f64::from_bits(number);
                Value::Float64(some.get(self.below(12)).copied().unwrap_or(any))
            }
            ColumnType::Timestamp => Value::Timestamp(number as i64),
            ColumnType::Text { .. } => Value::Text(self.text()),
            ColumnType::Bytes { .. } => {
                let some: [&[u8]; 4] = [b"", b"\0", b"\xff\xfe\0\x80", b"\x80'; --\0"];
                match some.get(self.below(8)) {
                    Some(bytes) => Value::Bytes(bytes.to_vec()),
                    None => {
                        let count = self.below(6);
                        Value::Bytes((0..count).map(|_| self.next() as u8).collect())
                    }
                }
            }
        }
    }
}

/// Compare the typed result and its multiplicities, independent of the order of either scan.
fn compare(
    db: &Database,
    session: &mut SqlSession,
    sql: &str,
    values: &[Value],
) -> BTreeMap<Row, i64> {
    let params: Vec<_> = values.iter().map(to_fdb).collect();
    let SqlResult::Query { columns, rows } = session.execute_params(sql, &params).unwrap() else {
        panic!("no rows");
    };
    let mut expected = BTreeMap::new();
    for row in rows {
        *expected.entry(row_from_fdb(row).unwrap()).or_default() += 1;
    }
    session
        .create_in_memory_view_params("live", sql, &params, Default::default())
        .unwrap();
    let (reader, mut snapshot) = session.open_view_cdc_reader_with_snapshot("live").unwrap();
    assert_eq!(snapshot.schema().fields().len(), columns.len());
    for (field, column) in snapshot.schema().fields().iter().zip(&columns) {
        assert_eq!(field.name(), &column.name);
        assert_eq!(field.data_type(), &column.data_type.to_arrow_type());
    }
    let mut found = BTreeMap::new();
    while let Some(batch) = snapshot.next_batch().unwrap() {
        for (row, weight) in rows_of(&batch).unwrap() {
            *found.entry(row).or_default() += weight;
        }
    }
    drop((reader, snapshot));
    db.drop_view("live").unwrap();
    assert_eq!(found, expected, "{sql}");
    found
}

fn database(dir: &TempDir) -> (Arc<Database>, SqlSession) {
    let config = DbConfig {
        sync_on_commit: false,
        ..DbConfig::default()
    };
    let db = Arc::new(Database::open(dir.path(), config).unwrap());
    let mut session = SqlSession::new(Arc::clone(&db));
    let list: Vec<_> = COLUMNS
        .iter()
        .map(|(name, ty, _)| format!("{name} {ty}"))
        .collect();
    session
        .execute(&format!(
            "CREATE TABLE t (id BIGINT PRIMARY KEY, {})",
            list.join(", ")
        ))
        .unwrap();
    (db, session)
}

/// A null alone would bind as VARCHAR in fdb. Check the original declaration independently
/// of the two execution paths, including all nine scalar types, inferred parameters, widened
/// expressions, and an all-null call.
#[test]
fn nulls_keep_the_declared_schema() {
    let dir = TempDir::new();
    let (db, mut session) = database(&dir);
    session
        .execute("INSERT INTO t (id, b) VALUES (1, 7)")
        .unwrap();
    let sql = "SELECT $1 AS p_bool, $2 AS p_i32, $3 AS p_i64, $4 AS p_u64, $5 AS p_f32, \
               $6 AS p_f64, $7 AS p_ts, $8 AS p_text, $9 AS p_bytes, \
               COALESCE($2, b) AS inferred, b + $6 AS widened FROM t";
    let types = COLUMNS.map(|(.., ty)| ty);
    let registered = shape(sql, &types).unwrap();
    let declared = LocalQuery::new(&tables(), &types.map(|ty| data_type(&ty)), sql, None).unwrap();
    for second in [Value::Null, Value::Int32(42)] {
        let mut values = vec![Value::Null; types.len()];
        values[1] = second.clone();
        let params: Vec<_> = values.iter().map(to_fdb).collect();
        let sql = &registered.query.sql;
        let SqlResult::Query { columns, .. } = session.execute_params(sql, &params).unwrap() else {
            panic!("no rows");
        };
        assert_eq!(columns, declared.columns());
        let rows = compare(&db, &mut session, sql, &values);
        let inferred = if second == Value::Null {
            Value::Int32(7)
        } else {
            second
        };
        let mut expected_row = values;
        expected_row.push(inferred);
        expected_row.push(Value::Null);
        assert_eq!(rows, BTreeMap::from([(expected_row, 1)]));
    }

    // Parameterized LIMIT keeps working after placeholder type annotation.
    session
        .execute("INSERT INTO t (id, b, c) VALUES (2, 8, 20), (3, 9, 10)")
        .unwrap();
    let limit_sql = shape(
        "SELECT b, c FROM t ORDER BY b DESC, c LIMIT $1",
        &[ColumnType::Int64],
    )
    .unwrap()
    .query
    .sql;
    let limited = compare(&db, &mut session, &limit_sql, &[Value::Int64(2)]);
    assert_eq!(
        limited,
        BTreeMap::from([
            (vec![Value::Int32(9), Value::Int64(10)], 1),
            (vec![Value::Int32(8), Value::Int64(20)], 1),
        ])
    );
}

fn comparisons(column: &str, ty: ColumnType, count: usize) -> String {
    let mut fields = Vec::new();
    for no in 1..=count {
        let compare = ["=", "<", ">=", "IS NOT DISTINCT FROM"][no % 4];
        fields.push(format!(
            "CASE WHEN {column} {compare} ${no} THEN 1 ELSE 0 END AS c{no}"
        ));
    }
    fields.extend((1..=count).map(|no| format!("${no} AS p{no}")));
    let sql = format!("SELECT {} FROM t", fields.join(", "));
    shape(&sql, &vec![ty; count]).unwrap().query.sql
}

#[test]
fn a_view_and_a_query_bind_the_same_100_000_values() {
    const VALUES: usize = 100_000;
    /// Checked with one query, because each needs its own plan.
    const TOGETHER: usize = 25;
    let threads = 4;
    std::thread::scope(|scope| {
        for thread in 0..threads {
            scope.spawn(move || {
                let dir = TempDir::new();
                let (db, mut session) = database(&dir);
                let sql = COLUMNS.map(|(column, _, ty)| comparisons(column, ty, TOGETHER));
                let mut random = Random(thread as u64);
                let mut rows_there = Vec::new();
                for id in 0..40 {
                    let mut row = vec![fdb::Value::Int64(id)];
                    let values = COLUMNS.map(|(.., ty)| random.value(&ty));
                    row.extend(values.iter().map(to_fdb));
                    let insert = "INSERT INTO t VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)";
                    session.execute_params(insert, &row).unwrap();
                    rows_there.push(values);
                }
                for no in 0..VALUES / threads / TOGETHER {
                    let index = no % COLUMNS.len();
                    let ty = &COLUMNS[index].2;
                    let values: Vec<_> = (0..TOGETHER)
                        .map(|_| match random.below(4) {
                            0 => {
                                let row = &rows_there[random.below(rows_there.len())];
                                row[index].clone()
                            }
                            _ => random.value(ty),
                        })
                        .collect();
                    let rows = compare(&db, &mut session, &sql[index], &values);
                    assert_eq!(rows.values().sum::<i64>(), 40);
                    for row in rows.keys() {
                        assert_eq!(row[TOGETHER..], values);
                    }
                }
            });
        }
    });
}

/// The store finds the same rows as fdb for every condition that it takes out of a list.
#[test]
fn lists_choose_the_same_rows_as_fdb() {
    let conditions: [(&str, usize); 8] = [
        ("= $1", 1),
        ("IN ($1, $2, $3)", 3),
        ("BETWEEN $1 AND $2", 2),
        ("< $1", 1),
        ("<= $1", 1),
        ("> $1", 1),
        (">= $1", 1),
        (">= $1 AND h = $2", 2),
    ];
    let columns = COLUMNS.iter().enumerate();
    let columns = columns.filter(|(_, (_, ty, _))| !["REAL", "DOUBLE"].contains(ty));
    std::thread::scope(|scope| {
        for (position, (column, _, ty)) in columns {
            scope.spawn(move || {
                let dir = TempDir::new();
                let (_db, mut session) = database(&dir);
                let mut random = Random(position as u64);
                let mut there = Vec::new();
                for id in 0..60 {
                    let values = COLUMNS.map(|(.., ty)| random.value(&ty));
                    let mut row = vec![fdb::Value::Int64(id)];
                    row.extend(values.iter().map(to_fdb));
                    let insert = "INSERT INTO t VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)";
                    session.execute_params(insert, &row).unwrap();
                    there.push(values);
                }
                let run = |session: &mut SqlSession, sql: &str, values: &[Value]| {
                    let values: Vec<_> = values.iter().map(to_fdb).collect();
                    let found = session.execute_params(sql, &values).unwrap();
                    let SqlResult::Query { rows, .. } = found else {
                        panic!("no rows");
                    };
                    let rows = rows.into_iter().map(|row| row_from_fdb(row).unwrap());
                    let mut rows: Vec<_> = rows.collect();
                    rows.sort();
                    rows
                };
                let mut found = 0;
                for (text, count) in conditions {
                    let sql =
                        format!("SELECT h, a FROM t WHERE NOT (a IS NULL) AND {column} {text}");
                    let mut types = vec![*ty; count];
                    if text.contains('h') {
                        types[1] = TEXT;
                    }
                    let shape = shape(&sql, &types).unwrap();
                    let list = shape.list.unwrap();
                    assert!(!list.followed.conditions.is_empty(), "{sql}");
                    assert!(list.followed.params.is_empty());
                    let source = run(&mut session, &list.followed.sql, &[]);
                    for _ in 0..150 {
                        // Mostly values that are there, so that something is equal.
                        let row = random.below(there.len());
                        let values = types.iter().enumerate().map(|(no, ty)| {
                            let position = if *ty == TEXT && no == 1 { 7 } else { position };
                            match random.below(4) {
                                0 => random.value(ty),
                                1 => there[random.below(there.len())][position].clone(),
                                _ => there[row][position].clone(),
                            }
                        });
                        let values: Vec<_> = values.collect();
                        let expected = run(&mut session, &shape.query.sql, &values);
                        let filter = list.filter(&values);
                        let chosen = source.iter().filter_map(|row| filter.choose(row));
                        let mut chosen: Vec<_> = chosen.map(<[Value]>::to_vec).collect();
                        chosen.sort();
                        assert_eq!(chosen, expected, "{sql} {values:?}");
                        found += chosen.len();
                    }
                }
                assert!(found > 1000, "{column}: {found}");
            });
        }
    });
}

/// What stays in the source of all lists must not fail for the row of another one.
#[test]
fn shared_sources_never_fail_because_of_a_value() {
    let dir = TempDir::new();
    let (_db, mut session) = database(&dir);
    let mut random = Random(5);
    for id in 0..300 {
        let mut row = vec![fdb::Value::Int64(id)];
        row.extend(COLUMNS.map(|(.., ty)| to_fdb(&random.value(&ty))));
        let insert = "INSERT INTO t VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)";
        session.execute_params(insert, &row).unwrap();
    }
    let others = ["-1", "0.5", "18446744073709551615", "'a'", "NULL", "TRUE"];
    let (mut shared, mut alone) = (0, 0);
    for (one, ..) in COLUMNS {
        for other in COLUMNS.iter().map(|(name, ..)| *name).chain(others) {
            for compared in [
                format!("{one} < {other}"),
                format!("{other} = {one}"),
                format!("{one} IS DISTINCT FROM {other}"),
                format!("{one} IN ({other}, NULL)"),
                format!("{one} BETWEEN {other} AND {other}"),
                format!("({one} OR {other})"),
                format!("NOT {one} AND {other} IS TRUE"),
            ] {
                let sql = format!("SELECT b FROM t WHERE c = $1 AND {compared}");
                let Ok(shape) = shape(&sql, &[ColumnType::Int64]) else {
                    continue;
                };
                let source = shape.list.unwrap().followed;
                if source.conditions.is_empty() {
                    alone += 1;
                    continue;
                }
                shared += 1;
                match session.execute(&source.sql) {
                    Ok(_) => {}
                    // That is so for each row, and not because of its values.
                    Err(fdb::Error::SqlExec(text))
                        if text.starts_with("cannot compare") || other == "'a'" => {}
                    Err(err) => panic!("{}: {err}", source.sql),
                }
            }
        }
    }
    assert!(shared > 200 && alone > 20, "{shared} {alone}");
}

#[test]
fn only_what_fdb_can_follow_is_accepted() {
    let long = format!("SELECT a FROM t WHERE h = '{}'", "x".repeat(MAX_BYTES));
    let refused = [
        ("SELECT a FROM t ORDER BY b", "ORDER BY"),
        ("SELECT a FROM t WHERE g < now()", ""),
        ("SELECT a, random() FROM t", ""),
        ("SELECT nothing FROM t", "nothing"),
        ("SELECT a FROM hidden", "hidden"),
        ("DELETE FROM t", ""),
        ("SELECT a FROM t; SELECT b FROM t", ""),
        ("SELECT a FROM t WHERE", ""),
        (&long, "longer"),
    ];
    for (sql, reason) in refused {
        let err = shape(sql, &[]).unwrap_err();
        assert!(err.contains(reason), "{sql}: {err}");
    }
    let int = [ColumnType::Int64];
    assert!(shape("SELECT a, b FROM t ORDER BY $1 LIMIT 5", &int).is_err());
    assert!(shape("SELECT a FROM t WHERE b = $2", &int).is_err());
    assert!(shape("SELECT a FROM t", &int).is_err());
    for sql in [
        "SELECT a FROM t WHERE c = $1",
        "SELECT DISTINCT a FROM t WHERE c > $1",
        "SELECT b, sum(c), count(*) FROM t WHERE c <> $1 GROUP BY b",
        "SELECT x.a, y.b FROM t x LEFT JOIN t y ON x.c = y.c AND y.c = $1",
        "SELECT a, b FROM t ORDER BY b, c LIMIT $1",
        r"SELECT a, 'it''s $1', 'end\' FROM t WHERE c = $1",
    ] {
        shape(sql, &int).unwrap();
    }
}

/// One operator after the other is a tree as deep as the text is long.
#[test]
fn deep_queries_need_no_deep_stack() {
    let sql = format!(
        "SELECT a FROM t WHERE c = $1{}",
        "+1".repeat(MAX_BYTES / 2 - 50)
    );
    let _ = shape(&sql, &[ColumnType::Int64]);
}
