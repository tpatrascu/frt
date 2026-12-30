//! An app that shows a list of tasks.
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{Field, Schema};
use fdb_query::types::DataType;
use frt_app::{Bundle, Column, ColumnMask, OrdValue, Row, Version};
use frt_ipc::AppChannel;
use frt_ui::{
    BACKGROUND_COLOR, Column as UiColumn, CpuLayerRenderer, External3D, FrameDriver,
    GroupBundlePart, HostConfig, KeyedList, KeyedListConfig, Label, LiveQueryId, MasonryHost,
    RawWidget, build_ui,
};
use frt_ui::{CoalescingFrameSource, RemotePane};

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
    driver_at(size, 1.0)
}

/// The size is in pixels. The list begins at a whole pixel with scales of 1.25 and 1.5 as well.
pub fn driver_at(size: (u32, u32), scale: f64) -> FrameDriver<()> {
    let config = KeyedListConfig::new(24.0, 320.0, 200.0);
    let (list, widget) = KeyedList::<Task, ()>::new(QUERY, config, |row| {
        row.label(ColumnMask::of(1), |task| Arc::from(task.title));
    });
    let root = UiColumn::<()>::new()
        .gap(0.0)
        .child(Label::new("Tasks"))
        .child(External3D::new(1, 80.0, 42.0))
        .flex_child(RawWidget(widget), 1.0);
    let (root, bindings) = build_ui(root);
    let font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let fonts: Vec<Vec<u8>> = font.into_iter().collect();
    let config = HostConfig::new(size.0, size.1, fonts).with_scale_factor(scale);
    let host = MasonryHost::new(root, config);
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

/// The app computes for 300 ms of every second, and draws as well as it can in between.
pub fn busy(channel: AppChannel, count: i64, is_over: &AtomicBool) -> u64 {
    let mut pane = RemotePane::new(driver((1, 1)), channel);
    let titles: Vec<_> = (0..count).map(|id| (id, format!("Task {id}"))).collect();
    let all = self::rows(titles.iter().map(|(id, title)| (*id, title.as_str())));
    let mut source = CoalescingFrameSource::new();
    source.push_commit(Version(1), part(Bundle::snapshot(Version(1), all)));
    pane.driver_mut().notify_changed();
    let mut last = Instant::now();
    while !is_over.load(Ordering::SeqCst) {
        pane.turn(&mut source).unwrap();
        if last.elapsed() > Duration::from_secs(1) {
            last = Instant::now();
            while last.elapsed() < Duration::from_millis(300) {
                std::hint::spin_loop();
            }
        }
        thread::sleep(Duration::from_micros(500));
    }
    pane.driver().last_frame_no().unwrap_or(0)
}

/// Ends whatever waits for it, also when a test fails.
pub struct Over<'a>(pub &'a AtomicBool);

impl Drop for Over<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
