//! The tables of the test program.

use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo, UniqueIndex};

pub const LISTS: TableNo = TableNo(0);
pub const TASKS: TableNo = TableNo(1);
pub const SAMPLES: TableNo = TableNo(2);
pub const TASK_TITLE: ColumnNo = ColumnNo(3);

/// The most bytes of the rows of a change. So small that random changes reach it.
const ROW_LIMIT: usize = 1_000;

/// `lists`, `tasks` with a unique title, and `samples` with every column type, each of them also in
/// a unique index.
pub fn schema() -> Schema {
    use ColumnType::{Bool, Bytes, Float32, Float64, Int32, Int64, Text, Timestamp, UInt64};

    let title = Text { max_bytes: 200 };
    let note = Text { max_bytes: 2_000 };
    let tables = vec![
        table(
            "lists",
            &[
                ("space", UInt64, "key"),
                ("id", UInt64, "key"),
                ("name", title, "not null"),
            ],
        ),
        table(
            "tasks",
            &[
                ("space", UInt64, "key"),
                ("id", UInt64, "key"),
                ("list", UInt64, "null"),
                ("title", title, "null"),
                ("done", Bool, "not null"),
                ("votes", Int64, "not null"),
                ("note", note, "not indexable"),
            ],
        ),
        table(
            "samples",
            &[
                ("space", UInt64, "key"),
                ("code", Text { max_bytes: 4 }, "key"),
                ("flag", Bool, "null"),
                ("small", Int32, "null"),
                ("large", Int64, "null"),
                ("positive", UInt64, "null"),
                ("single", Float32, "null"),
                ("double", Float64, "null"),
                ("time", Timestamp, "null"),
                ("text", Text { max_bytes: 8 }, "null"),
                ("bytes", Bytes { max_bytes: 8 }, "null"),
            ],
        ),
    ];
    let unique = vec![
        unique("tasks_title", TASKS, &[0, 3]),
        unique("samples_flag", SAMPLES, &[0, 2, 3, 4]),
        unique("samples_positive", SAMPLES, &[0, 5, 8]),
        unique("samples_float", SAMPLES, &[0, 7, 6]),
        unique("samples_text", SAMPLES, &[0, 9, 10]),
    ];
    let schema = Schema::new(tables, unique);
    (schema.expect("the tables of the test program can be shared")).with_row_limit(ROW_LIMIT)
}

fn table(name: &str, columns: &[(&str, ColumnType, &str)]) -> Table {
    let key = |(_, _, kind): &&(&str, ColumnType, &str)| *kind == "key";
    Table {
        name: name.into(),
        key: (0..)
            .map(ColumnNo)
            .take(columns.iter().filter(key).count())
            .collect(),
        columns: columns
            .iter()
            .map(|&(name, ty, kind)| Column {
                name: name.into(),
                ty,
                nullable: matches!(kind, "null" | "not indexable"),
                indexable: kind != "not indexable",
            })
            .collect(),
    }
}

fn unique(name: &str, table: TableNo, columns: &[u16]) -> UniqueIndex {
    UniqueIndex {
        name: name.into(),
        table,
        columns: columns.iter().copied().map(ColumnNo).collect(),
    }
}
