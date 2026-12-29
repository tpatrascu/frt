//! An app that shows a list of tasks.
#![allow(dead_code)]

use std::sync::Arc;

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{Field, Schema};
use fdb_query::types::DataType;
use frt_app::{Bundle, Column, ColumnMask, OrdValue, Row};
use frt_ui::{
    BACKGROUND_COLOR, Column as UiColumn, CpuLayerRenderer, External3D, FrameDriver,
    GroupBundlePart, HostConfig, KeyedList, KeyedListConfig, Label, LiveQueryId, MasonryHost,
    RawWidget, build_ui,
};

pub const QUERY: LiveQueryId = LiveQueryId(1);
pub enum Task {}

#[derive(Clone, Copy)]
pub struct TaskRow<'a> {
    pub title: &'a str,
}

impl Row for Task {
    type Key = i64;
    type OrderKey = OrdValue<i64>;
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
            nullable: false,
        },
    ];

    fn borrow(batch: &RecordBatch, row: usize) -> TaskRow<'_> {
        TaskRow {
            title: batch.column(1).as_string_view().value(row),
        }
    }

    fn key_at(batch: &RecordBatch, row: usize) -> i64 {
        batch.column(0).as_primitive::<Int64Type>().value(row)
    }

    fn order_key_at(batch: &RecordBatch, row: usize) -> OrdValue<i64> {
        OrdValue(Self::key_at(batch, row))
    }
}

pub fn rows<'a>(rows: impl IntoIterator<Item = (i64, &'a str)>) -> RecordBatch {
    let (ids, titles): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Int64Array::from(ids)),
        Arc::new(titles.into_iter().map(Some).collect::<StringViewArray>()),
    ];
    let fields = Task::COLUMNS.iter();
    let fields = fields.map(|at| Field::new(at.name, at.data_type.to_arrow_type(), at.nullable));
    let schema = Schema::new(fields.collect::<Vec<_>>());
    RecordBatch::try_new(Arc::new(schema), columns).unwrap()
}

pub fn driver(size: (u32, u32)) -> FrameDriver<()> {
    let config = KeyedListConfig::new(24.0, 320.0, 200.0);
    let (list, widget) = KeyedList::<Task, ()>::new(QUERY, config, |row| {
        row.label(ColumnMask::of(1), |task| Arc::from(task.title));
    });
    let root = UiColumn::<()>::new()
        .gap(0.0)
        .child(Label::new("Tasks"))
        .child(External3D::new(1, 80.0, 40.0))
        .flex_child(RawWidget(widget), 1.0);
    let (root, bindings) = build_ui(root);
    let font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let fonts: Vec<Vec<u8>> = font.into_iter().collect();
    let host = MasonryHost::new(root, HostConfig::new(size.0, size.1, fonts));
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = FrameDriver::new(host, bindings, renderer);
    driver.register_list::<Task>(list);
    driver
}

pub fn part(bundle: Bundle) -> Vec<GroupBundlePart> {
    let query_id = QUERY;
    vec![GroupBundlePart { query_id, bundle }]
}

/// Numbers that look random, and are the same each time.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}
