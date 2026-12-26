//! Rows and bundles for tests.

use std::sync::Arc;

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, BooleanArray, Int64Array, RecordBatch, StringViewArray};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::DataType;

use crate::bundle::Batch;
use crate::row::{Column, OrdValue, Row, schema_of};
use crate::window::WindowRow;

/// SplitMix64, as in `frt-sim`.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

/// A row of the query `SELECT id, title, done, pos`.
#[derive(Debug)]
pub enum Task {}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TaskRow<'a> {
    pub id: i64,
    pub title: Option<&'a str>,
    pub done: bool,
    pub pos: Option<i64>,
}

pub const TITLE: usize = 1;
pub const DONE: usize = 2;
pub const POS: usize = 3;

pub fn task(id: i64, title: &str, pos: i64) -> TaskRow<'_> {
    TaskRow {
        id,
        title: Some(title),
        done: false,
        pos: Some(pos),
    }
}

fn long(batch: &RecordBatch, column: usize, row: usize) -> Option<i64> {
    let values = batch.column(column).as_primitive::<Int64Type>();
    values.is_valid(row).then(|| values.value(row))
}

impl Row for Task {
    type Key = i64;
    type OrderKey = OrdValue<Option<i64>>;
    type Borrowed<'a> = TaskRow<'a>;

    const COLUMNS: &'static [Column] = &[
        Column {
            name: "id",
            data_type: DataType::Int64,
            nullable: false,
        },
        Column {
            name: "title",
            data_type: DataType::VarChar,
            nullable: true,
        },
        Column {
            name: "done",
            data_type: DataType::Bool,
            nullable: false,
        },
        Column {
            name: "pos",
            data_type: DataType::Int64,
            nullable: true,
        },
    ];

    fn borrow(batch: &RecordBatch, row: usize) -> TaskRow<'_> {
        let titles = batch.column(TITLE).as_string_view();
        TaskRow {
            id: Self::key_at(batch, row),
            title: titles.is_valid(row).then(|| titles.value(row)),
            done: batch.column(DONE).as_boolean().value(row),
            pos: long(batch, POS, row),
        }
    }

    fn key_at(batch: &RecordBatch, row: usize) -> i64 {
        batch.column(0).as_primitive::<Int64Type>().value(row)
    }

    fn order_key_at(batch: &RecordBatch, row: usize) -> Self::OrderKey {
        OrdValue(long(batch, POS, row))
    }
}

/// For lists in which every task has a position.
impl WindowRow for Task {
    type Window = i64;

    fn window_of(order: &Self::OrderKey) -> i64 {
        order.0.expect("a task in a range has a position")
    }
}

pub fn batch(rows: &[TaskRow<'_>]) -> RecordBatch {
    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|row| row.id))),
        Arc::new(
            rows.iter()
                .map(|row| row.title)
                .collect::<StringViewArray>(),
        ),
        Arc::new(
            rows.iter()
                .map(|row| Some(row.done))
                .collect::<BooleanArray>(),
        ),
        Arc::new(rows.iter().map(|row| row.pos).collect::<Int64Array>()),
    ];
    RecordBatch::try_new(schema_of::<Task>(), columns).unwrap()
}

pub fn weighted(rows: &[(TaskRow<'_>, i64)]) -> Batch {
    let (tasks, weights): (Vec<_>, Vec<_>) = rows.iter().copied().unzip();
    let rows = ExecBatch::with_weights(batch(&tasks), Int64Array::from(weights));
    rows.unwrap().into()
}
