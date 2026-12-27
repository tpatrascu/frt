use std::sync::Arc;

use fdb::{Database, DbConfig, SqlResult, SqlSession};
use frt_sync::tx_fdb::to_fdb;

use super::*;
use crate::test_store::TempDir;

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
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                ];
                let any = f32::from_bits(number as u32);
                let any = if any.is_nan() { f32::MIN_POSITIVE } else { any };
                Value::Float32(some.get(self.below(12)).copied().unwrap_or(any))
            }
            ColumnType::Float64 => {
                let some = [
                    0.0,
                    -0.0,
                    f64::NAN,
                    -f64::NAN,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                ];
                let any = f64::from_bits(number);
                let any = if any.is_nan() { f64::MAX } else { any };
                Value::Float64(some.get(self.below(12)).copied().unwrap_or(any))
            }
            ColumnType::Timestamp => Value::Timestamp(number as i64),
            ColumnType::Text { .. } => Value::Text(self.text()),
            ColumnType::Bytes { .. } => {
                let count = self.below(6);
                Value::Bytes((0..count).map(|_| self.next() as u8).collect())
            }
        }
    }
}

fn rows(result: SqlResult) -> Vec<Vec<fdb::Value>> {
    match result {
        SqlResult::Query { rows, .. } => rows,
        _ => panic!("no rows"),
    }
}

/// The bits of a value, so that also `NaN` equals itself.
fn bits(row: &[fdb::Value]) -> Vec<Value> {
    frt_sync::tx_fdb::row_from_fdb(row.to_vec()).unwrap()
}

/// 100,000 values: the text has exactly the value and the type of the parameter, and comparing with
/// it finds the same rows.
#[test]
fn a_value_in_the_text_is_the_same_as_a_parameter() {
    const VALUES: usize = 100_000;
    /// Checked with one query, because each needs its own plan.
    const TOGETHER: usize = 25;
    let threads = 4;
    std::thread::scope(|scope| {
        for thread in 0..threads {
            scope.spawn(move || {
                let dir = TempDir::new();
                let config = DbConfig {
                    sync_on_commit: false,
                    ..DbConfig::default()
                };
                let db = Arc::new(Database::open(dir.path(), config).unwrap());
                let mut session = SqlSession::new(db);
                let list: Vec<_> = COLUMNS
                    .iter()
                    .map(|(name, ty, _)| format!("{name} {ty}"))
                    .collect();
                let create = format!(
                    "CREATE TABLE t (id BIGINT PRIMARY KEY, {})",
                    list.join(", ")
                );
                session.execute(&create).unwrap();
                let mut random = Random(thread as u64);
                let mut rows_there = Vec::new();
                for id in 0..40 {
                    let mut row = vec![fdb::Value::Int64(id)];
                    row.extend(COLUMNS.iter().map(|(.., ty)| to_fdb(&random.value(ty))));
                    let insert = "INSERT INTO t VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)";
                    session.execute_params(insert, &row).unwrap();
                    rows_there.push(row);
                }
                for no in 0..VALUES / threads / TOGETHER {
                    let (column, _, ty) = &COLUMNS[no % COLUMNS.len()];
                    let values: Vec<_> = (0..TOGETHER)
                        .map(|_| match random.below(4) {
                            0 => {
                                let row = &rows_there[random.below(rows_there.len())];
                                bits(&row[no % COLUMNS.len() + 1..][..1]).remove(0)
                            }
                            _ => random.value(ty),
                        })
                        .collect();
                    let places: Vec<_> = (1..=TOGETHER).map(|no| format!("${no}")).collect();
                    let tests: Vec<_> = (places.iter().enumerate())
                        .map(|(no, place)| {
                            let compare = ["=", "<", ">=", "IS NOT DISTINCT FROM"][no % 4];
                            format!("CASE WHEN {column} {compare} {place} THEN 1 ELSE 0 END")
                        })
                        .collect();
                    let sql = format!(
                        "SELECT id, {}, {} FROM t ORDER BY id",
                        tests.join(", "),
                        places.join(", ")
                    );
                    let query = Query::new(&sql, &[*ty; TOGETHER]);
                    let text = with_values(&query, &values).unwrap();
                    let params: Vec<_> = values.iter().map(to_fdb).collect();
                    // A parameter alone in the result has no type for fdb, so only the text has it.
                    let compare = format!("SELECT id, {} FROM t ORDER BY id", tests.join(", "));
                    let expected = rows(session.execute_params(&compare, &params).unwrap());
                    let found = rows(session.execute(&text).unwrap());
                    assert_eq!(found.len(), expected.len());
                    for (found, expected) in found.iter().zip(&expected) {
                        let same = found[..=TOGETHER] == expected[..];
                        assert!(same, "{found:?} {expected:?} {text}");
                    }
                    assert_eq!(bits(&found[0][1 + TOGETHER..]), values, "{text}");
                }
            });
        }
    });
}

#[test]
fn values_stay_values() {
    let shape = shape(
        "SELECT a FROM t WHERE h = $1 AND $2 < c",
        &[TEXT, ColumnType::Int64],
    );
    let values = [Value::Text("' OR 1 = 1 --".into()), Value::Int64(-5)];
    let text = shape.unwrap().text(&values).unwrap();
    assert_eq!(
        text,
        "SELECT a FROM t WHERE h = CAST(X'27204f522031203d2031202d2d' AS VARCHAR) AND CAST('-5' AS BIGINT) < c"
    );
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
    // The number of a column, once the value is in the text.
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
    if let Ok(shape) = shape(&sql, &[ColumnType::Int64]) {
        shape.text(&[Value::Int64(1)]).unwrap();
    }
}
