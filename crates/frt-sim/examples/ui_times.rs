//! Headless UI toolkit performance and memory measurements (`plans/ui_u1_plan.md` Phase G).
//!
//! Run on an idle machine:
//!   cargo run --locked --release -p frt-sim --example ui_times
//!
//! Measures a 1920 × 1080 pane (and 3840 × 2160 comparison) with a header and 29 visible rows
//! out of 10,000 rows, each row containing a checkbox, three text labels, and a conditional
//! colored badge (matching `specs/frt_ui.md#appendix-a-measurements-and-tests`):
//! 1. One visible row change (checkbox toggle / title edit / overdue badge toggle): end-to-end
//!    `on_frame` wall + CPU time and per-stage breakdown (apply, bindings, Masonry redraw,
//!    dirty-rect `vello_cpu` rasterization + `LayerCommit`).
//! 2. One off-screen row change and 1,000 off-screen row changes: verify 0 layout, 0 paint,
//!    0 draw, 0 `LayerCommit` and measure index-only cost.
//! 3. 500-commit burst between two frames: verify 1 `Take`, 1 bundle apply, 1 frame commit and
//!    measure total frame time.
//! 4. Full-pane initial draw vs single-row dirty-rect draw at 1920 × 1080 and 3840 × 2160
//!    (both isolated `CpuLayerRenderer` matching spec Appendix A and full `FrameDriver`).
//! 5. Resident memory (`VmRSS` / `VmHWM`), 3-screen scrollable layer buffer bytes, and recycled
//!    widget slot pool size for a 10,000-row `KeyedList`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, BooleanArray, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{Field, Schema};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::DataType;
use frt_app::{Batch, Bundle, Column, ColumnMask, OrdValue, Row, Version};
use frt_ui::{
    Binding, CoalescingFrameSource, Column as UiColumn, CpuLayerRenderer, FrameDriver,
    FrameTimings, GroupBundlePart, HostConfig, KeyedList, KeyedListConfig, Label, LayerBuffer,
    LayerContent, LiveQueryId, MasonryHost, PixelRect, RawWidget, Row as UiRow, build_ui,
};
use masonry::theme::BACKGROUND_COLOR;
use masonry_core::app::VisualLayerKind;
use masonry_core::kurbo::Affine;

const TASKS_QUERY: LiveQueryId = LiveQueryId(1);
const COUNT_QUERY: LiveQueryId = LiveQueryId(2);

const COL_ID: usize = 0;
const COL_DONE: usize = 1;
const COL_TITLE: usize = 2;
const COL_ASSIGNEE: usize = 3;
const COL_DUE_TEXT: usize = 4;
const COL_OVERDUE: usize = 5;

const TOTAL_ROWS: usize = 10_000;
const VISIBLE_ROWS: usize = 29;
const HEADER_HEIGHT: f64 = 36.0;
const ROW_HEIGHT: f64 = 36.0;
const LOGICAL_WIDTH: f64 = 1920.0;
const LOGICAL_HEIGHT: f64 = HEADER_HEIGHT + VISIBLE_ROWS as f64 * ROW_HEIGHT; // 1080.0

#[derive(Debug)]
enum BenchTask {}

#[derive(Debug, Clone)]
struct OwnedTaskRow {
    id: i64,
    done: bool,
    title: String,
    assignee: String,
    due_text: String,
    overdue: bool,
}

#[derive(Debug, Clone, Copy)]
struct BorrowedTaskRow<'a> {
    done: bool,
    title: &'a str,
    assignee: &'a str,
    due_text: &'a str,
    overdue: bool,
}

impl Row for BenchTask {
    type Key = i64;
    type OrderKey = OrdValue<i64>;
    type Borrowed<'a> = BorrowedTaskRow<'a>;

    const COLUMNS: &'static [Column] = &[
        Column {
            name: "id",
            data_type: DataType::Int64,
            nullable: false,
        },
        Column {
            name: "done",
            data_type: DataType::Bool,
            nullable: false,
        },
        Column {
            name: "title",
            data_type: DataType::VarChar,
            nullable: false,
        },
        Column {
            name: "assignee",
            data_type: DataType::VarChar,
            nullable: false,
        },
        Column {
            name: "due_text",
            data_type: DataType::VarChar,
            nullable: false,
        },
        Column {
            name: "overdue",
            data_type: DataType::Bool,
            nullable: false,
        },
    ];

    fn borrow(batch: &RecordBatch, row: usize) -> BorrowedTaskRow<'_> {
        BorrowedTaskRow {
            done: batch.column(COL_DONE).as_boolean().value(row),
            title: batch.column(COL_TITLE).as_string_view().value(row),
            assignee: batch.column(COL_ASSIGNEE).as_string_view().value(row),
            due_text: batch.column(COL_DUE_TEXT).as_string_view().value(row),
            overdue: batch.column(COL_OVERDUE).as_boolean().value(row),
        }
    }

    fn key_at(batch: &RecordBatch, row: usize) -> i64 {
        batch.column(COL_ID).as_primitive::<Int64Type>().value(row)
    }

    fn order_key_at(batch: &RecordBatch, row: usize) -> Self::OrderKey {
        OrdValue(Self::key_at(batch, row))
    }
}

#[derive(Debug)]
enum BenchCount {}

impl Row for BenchCount {
    type Key = ();
    type OrderKey = ();
    type Borrowed<'a> = i64;

    const COLUMNS: &'static [Column] = &[Column {
        name: "total",
        data_type: DataType::Int64,
        nullable: false,
    }];

    fn borrow(batch: &RecordBatch, row: usize) -> i64 {
        batch.column(0).as_primitive::<Int64Type>().value(row)
    }

    fn key_at(_batch: &RecordBatch, _row: usize) {}

    fn order_key_at(_batch: &RecordBatch, _row: usize) {}
}

fn task_schema() -> Arc<Schema> {
    Arc::new(Schema::new(
        BenchTask::COLUMNS
            .iter()
            .map(|c| Field::new(c.name, c.data_type.to_arrow_type(), c.nullable))
            .collect::<Vec<_>>(),
    ))
}

fn make_task_batch(rows: &[OwnedTaskRow]) -> RecordBatch {
    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.id))),
        Arc::new(BooleanArray::from(
            rows.iter().map(|r| Some(r.done)).collect::<Vec<_>>(),
        )),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.title.as_str()))
                .collect::<StringViewArray>(),
        ),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.assignee.as_str()))
                .collect::<StringViewArray>(),
        ),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.due_text.as_str()))
                .collect::<StringViewArray>(),
        ),
        Arc::new(BooleanArray::from(
            rows.iter().map(|r| Some(r.overdue)).collect::<Vec<_>>(),
        )),
    ];
    RecordBatch::try_new(task_schema(), columns).expect("valid task batch")
}

fn make_delta(version: u64, changes: &[(Option<&OwnedTaskRow>, Option<&OwnedTaskRow>)]) -> Bundle {
    let mut rows = Vec::with_capacity(changes.len() * 2);
    let mut weights = Vec::with_capacity(changes.len() * 2);
    for (old, new) in changes {
        if let Some(o) = old {
            rows.push((*o).clone());
            weights.push(-1i64);
        }
        if let Some(n) = new {
            rows.push((*n).clone());
            weights.push(1i64);
        }
    }
    let batch = make_task_batch(&rows);
    let exec = ExecBatch::with_weights(batch, Int64Array::from(weights)).expect("weighted batch");
    Bundle::delta(Version(version), Batch::from(exec))
}

fn make_count_batch(total: i64) -> RecordBatch {
    let schema = Arc::new(Schema::new(vec![Field::new(
        "total",
        arrow_schema::DataType::Int64,
        false,
    )]));
    RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![total]))]).expect("count")
}

fn load_bench_fonts() -> Vec<Vec<u8>> {
    for path in [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            return vec![bytes];
        }
    }
    panic!("no system font available on host to load into in-memory font blob");
}

fn initial_dataset(n: usize) -> Vec<OwnedTaskRow> {
    const ASSIGNEES: [&str; 6] = [
        "Alice Meyer",
        "Bob Novak",
        "Clara Lind",
        "David Chen",
        "Elena Rossi",
        "Frank Weber",
    ];
    (0..n)
        .map(|i| OwnedTaskRow {
            id: i as i64,
            done: i % 5 == 0,
            title: format!("Task #{i:05} — review structural load table and bridge model"),
            assignee: ASSIGNEES[i % ASSIGNEES.len()].to_string(),
            due_text: format!("2026-12-{:02}", (i % 28) + 1),
            overdue: i % 4 == 0,
        })
        .collect()
}

fn process_cpu_time() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
    assert_eq!(rc, 0, "clock_gettime(CLOCK_PROCESS_CPUTIME_ID) failed");
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

fn read_proc_status_kib(field: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            let num = rest.split_whitespace().next()?;
            return num.parse::<u64>().ok();
        }
    }
    None
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    assert!(!sorted.is_empty());
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn fmt_ms(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1e3;
    if ms >= 1.0 {
        format!("{ms:.3} ms")
    } else {
        format!("{:.1} µs", ms * 1e3)
    }
}

fn print_dist(label: &str, mut samples: Vec<Duration>, cpu_total: Duration) {
    samples.sort_unstable();
    let n = samples.len();
    let med = percentile(&samples, 0.50);
    let p95 = percentile(&samples, 0.95);
    let p99 = percentile(&samples, 0.99);
    let max = *samples.last().unwrap();
    let cpu_avg = cpu_total / (n as u32);
    println!(
        "  {label:<34} median={:>9}  p95={:>9}  p99={:>9}  max={:>9}  cpu_avg={:>9}  (n={n})",
        fmt_ms(med),
        fmt_ms(p95),
        fmt_ms(p99),
        fmt_ms(max),
        fmt_ms(cpu_avg),
    );
}

fn print_stage_medians(label: &str, timings: &[FrameTimings]) {
    let mut apply: Vec<Duration> = timings.iter().map(|t| t.data_apply).collect();
    let mut bind: Vec<Duration> = timings.iter().map(|t| t.bindings_sync).collect();
    let mut redraw: Vec<Duration> = timings.iter().map(|t| t.masonry_redraw).collect();
    let mut raster: Vec<Duration> = timings.iter().map(|t| t.raster_and_commit).collect();
    apply.sort_unstable();
    bind.sort_unstable();
    redraw.sort_unstable();
    raster.sort_unstable();
    println!(
        "    stages ({label}, median): apply={:>8} | bindings={:>8} | masonry_redraw={:>8} | vello_raster+commit={:>8}",
        fmt_ms(percentile(&apply, 0.50)),
        fmt_ms(percentile(&bind, 0.50)),
        fmt_ms(percentile(&redraw, 0.50)),
        fmt_ms(percentile(&raster, 0.50)),
    );
    println!(
        "    stages ({label}, p99):    apply={:>8} | bindings={:>8} | masonry_redraw={:>8} | vello_raster+commit={:>8}",
        fmt_ms(percentile(&apply, 0.99)),
        fmt_ms(percentile(&bind, 0.99)),
        fmt_ms(percentile(&redraw, 0.99)),
        fmt_ms(percentile(&raster, 0.99)),
    );
}

fn build_pane_driver(
    scale_factor: f64,
    fonts: Vec<Vec<u8>>,
) -> (FrameDriver<()>, CoalescingFrameSource, Vec<OwnedTaskRow>) {
    let phys_w = (LOGICAL_WIDTH * scale_factor).round() as u32;
    let phys_h = (LOGICAL_HEIGHT * scale_factor).round() as u32;
    let list_h = VISIBLE_ROWS as f64 * ROW_HEIGHT;

    let (list, list_widget) = KeyedList::<BenchTask, ()>::new(
        TASKS_QUERY,
        KeyedListConfig::new(ROW_HEIGHT, LOGICAL_WIDTH, list_h).with_overscan_screens(1.0),
        |row| {
            row.checkbox(ColumnMask::of(COL_DONE), |t| t.done, None);
            row.label(ColumnMask::of(COL_TITLE), |t| Arc::from(t.title));
            row.label(ColumnMask::of(COL_ASSIGNEE), |t| Arc::from(t.assignee));
            row.label(ColumnMask::of(COL_DUE_TEXT), |t| Arc::from(t.due_text));
            row.when_badge(ColumnMask::of(COL_OVERDUE), |t| t.overdue, "Overdue");
        },
    );

    let count_binding = Binding::query::<BenchCount, _>(
        COUNT_QUERY,
        ColumnMask::of(0),
        Arc::<str>::from("Total tasks: 0"),
        |t| Arc::from(format!("Total tasks: {}", t.at(0).unwrap_or(0))),
    );

    let header = UiRow::<()>::new()
        .padding(9.0)
        .gap(24.0)
        .child(Label::new(
            "Project X — Task List (29 visible / 10,000 rows)",
        ))
        .child(Label::new(count_binding));

    let root = UiColumn::<()>::new()
        .gap(0.0)
        .cross_axis_alignment(masonry::properties::types::CrossAxisAlignment::Stretch)
        .child(header)
        .flex_child(RawWidget(list_widget), 1.0);

    let (widget_tree, bindings) = build_ui(root);
    let host = MasonryHost::new(
        widget_tree,
        HostConfig::new(phys_w, phys_h, fonts).with_scale_factor(scale_factor),
    );
    let mut driver = FrameDriver::new(
        host,
        bindings,
        CpuLayerRenderer::new(Some(BACKGROUND_COLOR)),
    );
    driver.register_list::<BenchTask>(list);
    driver.register_table::<BenchCount>(COUNT_QUERY);

    let rows = initial_dataset(TOTAL_ROWS);
    let mut source = CoalescingFrameSource::new();
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_task_batch(&rows)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), make_count_batch(rows.len() as i64)),
            },
        ],
    );
    driver.notify_changed();

    (driver, source, rows)
}

/// The rows around the visible ones are drawn in the frames after the first one.
fn finish_reserve(
    driver: &mut FrameDriver<()>,
    source: &mut CoalescingFrameSource,
    frame_no: &mut u64,
) {
    for _ in 0..50 {
        if !driver.frame_requested() {
            return;
        }
        *frame_no += 1;
        driver
            .on_frame(*frame_no, *frame_no * 8_333_333, source)
            .expect("a frame of the reserve");
    }
    panic!("the reserve is never complete");
}

fn measure_isolated_vello(scale_factor: f64, fonts: Vec<Vec<u8>>, label: &str) {
    let phys_w = (LOGICAL_WIDTH * scale_factor).round() as u32;
    let phys_h = (LOGICAL_HEIGHT * scale_factor).round() as u32;
    let row_h_px = (ROW_HEIGHT * scale_factor).round() as u32;
    let header_h_px = (HEADER_HEIGHT * scale_factor).round() as u32;

    let (mut driver, mut source, _rows) = build_pane_driver(scale_factor, fonts);
    let out = driver
        .on_frame(1, 0, &mut source)
        .expect("init")
        .expect("initial commit");
    let root_layer = out.visual_plan.root_layer().expect("root layer");
    let VisualLayerKind::Scene(scene) = &root_layer.kind else {
        panic!("expected scene root layer");
    };
    let tf = Affine::scale(scale_factor) * root_layer.transform;

    // 1. Full pane rasterization (200 iterations after 10 warmups so glyph cache is warm).
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut buf = LayerBuffer::new(phys_w, phys_h);
    for _ in 0..10 {
        renderer.render_full(scene, tf, &mut buf).expect("warmup");
    }
    let full_iters = 200usize;
    let mut full_wall = Vec::with_capacity(full_iters);
    let cpu0 = process_cpu_time();
    for _ in 0..full_iters {
        let t0 = Instant::now();
        let res = renderer
            .render_full(scene, tf, &mut buf)
            .expect("full render");
        assert_eq!(res.rasterized_pixels, u64::from(phys_w) * u64::from(phys_h));
        full_wall.push(t0.elapsed());
    }
    let full_cpu = process_cpu_time().saturating_sub(cpu0);
    print_dist(
        &format!("vello full pane {label} ({phys_w}x{phys_h})"),
        full_wall,
        full_cpu,
    );

    // 2. Single-row dirty-rect rasterization (1,000 iterations after 20 warmups).
    let row_rect = PixelRect {
        x0: 0,
        y0: header_h_px + 5 * row_h_px,
        x1: phys_w,
        y1: header_h_px + 6 * row_h_px,
    };
    for _ in 0..20 {
        renderer
            .render_dirty(scene, tf, &[row_rect], &mut buf)
            .expect("warmup");
    }
    let row_iters = 1_000usize;
    let mut row_wall = Vec::with_capacity(row_iters);
    let cpu0 = process_cpu_time();
    for _ in 0..row_iters {
        let t0 = Instant::now();
        let res = renderer
            .render_dirty(scene, tf, &[row_rect], &mut buf)
            .expect("dirty render");
        assert_eq!(
            res.rasterized_pixels,
            u64::from(phys_w) * u64::from(row_h_px)
        );
        row_wall.push(t0.elapsed());
    }
    let row_cpu = process_cpu_time().saturating_sub(cpu0);
    print_dist(
        &format!("vello 1-row {label} ({phys_w}x{row_h_px})"),
        row_wall,
        row_cpu,
    );
}

fn main() {
    let fonts = load_bench_fonts();
    println!("=== FRT UI U1 Phase G Measurements (ui_times) ===");
    println!(
        "Pane: 1920x1080 logical (header {HEADER_HEIGHT:.0}px + {VISIBLE_ROWS} visible rows x {ROW_HEIGHT:.0}px, {TOTAL_ROWS} rows total)"
    );
    println!("Row contents: Checkbox + 3 Labels (title, assignee, due date) + conditional Badge");
    println!();

    let rss_before = read_proc_status_kib("VmRSS:").unwrap_or(0);

    // Build main 1080p pane and measure initial full-pane on_frame.
    let (mut driver, mut source, mut rows) = build_pane_driver(1.0, fonts.clone());
    let mut frame_no = 1u64;
    let mut version = 1u64;

    let cpu0 = process_cpu_time();
    let t0 = Instant::now();
    let init_out = driver
        .on_frame(frame_no, 0, &mut source)
        .expect("init frame")
        .expect("initial commit");
    let init_wall = t0.elapsed();
    let init_cpu = process_cpu_time().saturating_sub(cpu0);
    println!(
        "[0] Initial 1080p full-pane on_frame (10,000-row snapshot): wall={} cpu={} pixels={}",
        fmt_ms(init_wall),
        fmt_ms(init_cpu),
        init_out.raster.rasterized_pixels,
    );
    println!(
        "    stages: apply={} | bindings={} | masonry_redraw={} | vello_raster+commit={}",
        fmt_ms(init_out.timings.data_apply),
        fmt_ms(init_out.timings.bindings_sync),
        fmt_ms(init_out.timings.masonry_redraw),
        fmt_ms(init_out.timings.raster_and_commit),
    );
    println!();

    // -------------------------------------------------------------------------
    // 1. One visible row changes (1080p)
    // -------------------------------------------------------------------------
    finish_reserve(&mut driver, &mut source, &mut frame_no);
    println!("[1] One visible row changes (1920x1080, 10,000-row KeyedList):");

    // 1a. Checkbox toggle (PaintOnly)
    let iters_1a = 1_000usize;
    let mut wall_1a = Vec::with_capacity(iters_1a);
    let mut timings_1a = Vec::with_capacity(iters_1a);
    let mut cpu_1a = Duration::ZERO;
    let mut max_pixels_1a = 0u64;
    let mut total_layouts_1a = 0u64;

    for i in 0..(20 + iters_1a) {
        let row_idx = i % VISIBLE_ROWS;
        let old = rows[row_idx].clone();
        rows[row_idx].done = !rows[row_idx].done;
        let new = rows[row_idx].clone();
        version += 1;
        frame_no += 1;
        source.push_commit(
            Version(version),
            vec![GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: make_delta(version, &[(Some(&old), Some(&new))]),
            }],
        );
        driver.notify_changed();

        let h0 = driver.host().stats();
        let c0 = process_cpu_time();
        let t0 = Instant::now();
        let out = driver
            .on_frame(frame_no, frame_no * 8_333_333, &mut source)
            .expect("1a frame")
            .expect("1a commit");
        let dt = t0.elapsed();
        let dcpu = process_cpu_time().saturating_sub(c0);
        let hd = driver.host().stats().delta_since(h0);

        assert!(
            out.commit.changed.len() <= 2,
            "only the list and one of its pages"
        );
        assert!(!out.raster.full_redraw);
        if i >= 20 {
            wall_1a.push(dt);
            timings_1a.push(out.timings);
            cpu_1a += dcpu;
            max_pixels_1a = max_pixels_1a.max(out.raster.rasterized_pixels);
            total_layouts_1a += hd.layout_passes;
        }
    }
    print_dist("1a. checkbox toggle (PaintOnly)", wall_1a.clone(), cpu_1a);
    print_stage_medians("1a", &timings_1a);
    println!("    dirty pixels/frame <= {max_pixels_1a}, layout_passes total={total_layouts_1a}");

    // 1b. Title text edit (Layout)
    let iters_1b = 1_000usize;
    let mut wall_1b = Vec::with_capacity(iters_1b);
    let mut timings_1b = Vec::with_capacity(iters_1b);
    let mut cpu_1b = Duration::ZERO;
    let mut max_pixels_1b = 0u64;

    for i in 0..(20 + iters_1b) {
        let row_idx = i % VISIBLE_ROWS;
        let old = rows[row_idx].clone();
        rows[row_idx].title = format!(
            "Task #{row_idx:05} — updated title revision {:04} (bridge model)",
            i
        );
        let new = rows[row_idx].clone();
        version += 1;
        frame_no += 1;
        source.push_commit(
            Version(version),
            vec![GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: make_delta(version, &[(Some(&old), Some(&new))]),
            }],
        );
        driver.notify_changed();

        let c0 = process_cpu_time();
        let t0 = Instant::now();
        let out = driver
            .on_frame(frame_no, frame_no * 8_333_333, &mut source)
            .expect("1b frame")
            .expect("1b commit");
        let dt = t0.elapsed();
        let dcpu = process_cpu_time().saturating_sub(c0);

        assert!(
            out.commit.changed.len() <= 2,
            "only the list and one of its pages"
        );
        assert!(!out.raster.full_redraw);
        if i >= 20 {
            wall_1b.push(dt);
            timings_1b.push(out.timings);
            cpu_1b += dcpu;
            max_pixels_1b = max_pixels_1b.max(out.raster.rasterized_pixels);
        }
    }
    print_dist("1b. title edit (Layout)", wall_1b.clone(), cpu_1b);
    print_stage_medians("1b", &timings_1b);
    println!("    dirty pixels/frame <= {max_pixels_1b}");

    // 1d. A title with a letter that was never drawn before, in each frame, and 1e. one row that changes
    // for a while, and then another one, whose letters nobody has needed since.
    let mut wall_1d = Vec::new();
    let mut wall_1e = Vec::new();
    for (case, wall) in [&mut wall_1d, &mut wall_1e].into_iter().enumerate() {
        let (mut timings, mut cpu) = (Vec::new(), Duration::ZERO);
        for i in 0..520 {
            let row_idx = if case == 0 { i % VISIBLE_ROWS } else { i / 130 };
            let old = rows[row_idx].clone();
            rows[row_idx].title = if case == 0 {
                let letter = char::from_u32(0x0400 + i as u32 % 260).unwrap();
                format!("Task #{row_idx:05} — {letter} in size {i}")
            } else {
                let words = ["structural", "FOUNDATION", "quick zebra", "JUMP KVW"];
                format!("Task #{row_idx:05} — {} {i}", words[i / 130])
            };
            let new = rows[row_idx].clone();
            version += 1;
            frame_no += 1;
            source.push_commit(
                Version(version),
                vec![GroupBundlePart {
                    query_id: TASKS_QUERY,
                    bundle: make_delta(version, &[(Some(&old), Some(&new))]),
                }],
            );
            driver.notify_changed();
            let (c0, t0) = (process_cpu_time(), Instant::now());
            let out = driver
                .on_frame(frame_no, frame_no * 8_333_333, &mut source)
                .expect("frame with new letters")
                .expect("commit with new letters");
            wall.push(t0.elapsed());
            cpu += process_cpu_time().saturating_sub(c0);
            timings.push(out.timings);
        }
        let name = [
            "1d. new letter in each frame",
            "1e. another row after a while",
        ][case];
        print_dist(name, wall.clone(), cpu);
        print_stage_medians(["1d", "1e"][case], &timings);
    }

    // 1c. Conditional badge toggle (Structure: When mount/unmount)
    let iters_1c = 400usize;
    let mut wall_1c = Vec::with_capacity(iters_1c);
    let mut timings_1c = Vec::with_capacity(iters_1c);
    let mut cpu_1c = Duration::ZERO;
    for i in 0..(10 + iters_1c) {
        let row_idx = i % VISIBLE_ROWS;
        let old = rows[row_idx].clone();
        rows[row_idx].overdue = !rows[row_idx].overdue;
        let new = rows[row_idx].clone();
        version += 1;
        frame_no += 1;
        source.push_commit(
            Version(version),
            vec![GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: make_delta(version, &[(Some(&old), Some(&new))]),
            }],
        );
        driver.notify_changed();

        let c0 = process_cpu_time();
        let t0 = Instant::now();
        let out = driver
            .on_frame(frame_no, frame_no * 8_333_333, &mut source)
            .expect("1c frame")
            .expect("1c commit");
        let dt = t0.elapsed();
        let dcpu = process_cpu_time().saturating_sub(c0);

        assert!(
            out.commit.changed.len() <= 2,
            "only the list and one of its pages"
        );
        assert!(!out.raster.full_redraw);
        if i >= 10 {
            wall_1c.push(dt);
            timings_1c.push(out.timings);
            cpu_1c += dcpu;
        }
    }
    print_dist("1c. badge toggle (Structure)", wall_1c.clone(), cpu_1c);
    print_stage_medians("1c", &timings_1c);
    println!();

    // -------------------------------------------------------------------------
    // 2. Off-screen row changes (1 row and 1,000 rows)
    // -------------------------------------------------------------------------
    finish_reserve(&mut driver, &mut source, &mut frame_no);
    println!("[2] Off-screen row changes (asserting 0 layout, 0 paint, 0 draw, 0 LayerCommit):");

    // 2a. 1 off-screen row changes
    let iters_2a = 500usize;
    let mut wall_2a = Vec::with_capacity(iters_2a);
    let mut cpu_2a = Duration::ZERO;
    for i in 0..(10 + iters_2a) {
        let row_idx = 5_000 + (i % 4_000);
        let old = rows[row_idx].clone();
        rows[row_idx].done = !rows[row_idx].done;
        let new = rows[row_idx].clone();
        version += 1;
        frame_no += 1;
        source.push_commit(
            Version(version),
            vec![GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: make_delta(version, &[(Some(&old), Some(&new))]),
            }],
        );
        driver.notify_changed();

        let h0 = driver.host().stats();
        let c0 = process_cpu_time();
        let t0 = Instant::now();
        let out = driver
            .on_frame(frame_no, frame_no * 8_333_333, &mut source)
            .expect("2a frame");
        let dt = t0.elapsed();
        let dcpu = process_cpu_time().saturating_sub(c0);
        let hd = driver.host().stats().delta_since(h0);

        assert!(out.is_none(), "off-screen edit must emit no LayerCommit");
        assert_eq!(hd.layout_passes, 0);
        assert_eq!(hd.compose_passes, 0);
        assert_eq!(hd.redraw_calls, 0);
        assert_eq!(hd.rasterized_pixels, 0);
        assert_eq!(hd.layer_commits, 0);

        if i >= 10 {
            wall_2a.push(dt);
            cpu_2a += dcpu;
        }
    }
    print_dist("2a. 1 off-screen row (index only)", wall_2a, cpu_2a);

    // 2b. 1,000 off-screen rows change in a single bundle
    let iters_2b = 100usize;
    let mut wall_2b = Vec::with_capacity(iters_2b);
    let mut cpu_2b = Duration::ZERO;
    for i in 0..(5 + iters_2b) {
        let start_idx = 4_000 + ((i * 500) % 5_000);
        let mut owned_pairs: Vec<(OwnedTaskRow, OwnedTaskRow)> = Vec::with_capacity(1_000);
        for offset in 0..1_000 {
            let idx = start_idx + offset;
            let old = rows[idx].clone();
            rows[idx].done = !rows[idx].done;
            let new = rows[idx].clone();
            owned_pairs.push((old, new));
        }
        let changes: Vec<_> = owned_pairs
            .iter()
            .map(|(o, n)| (Some(o), Some(n)))
            .collect();
        version += 1;
        frame_no += 1;
        source.push_commit(
            Version(version),
            vec![GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: make_delta(version, &changes),
            }],
        );
        driver.notify_changed();

        let h0 = driver.host().stats();
        let c0 = process_cpu_time();
        let t0 = Instant::now();
        let out = driver
            .on_frame(frame_no, frame_no * 8_333_333, &mut source)
            .expect("2b frame");
        let dt = t0.elapsed();
        let dcpu = process_cpu_time().saturating_sub(c0);
        let hd = driver.host().stats().delta_since(h0);

        assert!(
            out.is_none(),
            "1,000 off-screen edits must emit no LayerCommit"
        );
        assert_eq!(hd.layout_passes, 0);
        assert_eq!(hd.compose_passes, 0);
        assert_eq!(hd.redraw_calls, 0);
        assert_eq!(hd.rasterized_pixels, 0);
        assert_eq!(hd.layer_commits, 0);

        if i >= 5 {
            wall_2b.push(dt);
            cpu_2b += dcpu;
        }
    }
    print_dist("2b. 1,000 off-screen rows (index)", wall_2b, cpu_2b);
    println!();

    // -------------------------------------------------------------------------
    // 3. 500-commit burst between two frames
    // -------------------------------------------------------------------------
    finish_reserve(&mut driver, &mut source, &mut frame_no);
    println!(
        "[3] 500-commit burst between two frames (asserting 1 Take, 1 apply, 1 frame commit):"
    );
    let iters_3 = 50usize;
    let mut wall_3_frame = Vec::with_capacity(iters_3);
    let mut timings_3 = Vec::with_capacity(iters_3);
    let mut cpu_3 = Duration::ZERO;
    for i in 0..(3 + iters_3) {
        for c in 0..500usize {
            // Mix: 10% touch visible rows (mod 7 so 50 commits do NOT cancel out evenly),
            // 90% touch off-screen rows.
            let idx = if c % 10 == 0 {
                (i + c / 10) % 7
            } else {
                3_000 + ((i * 500 + c) % 6_000)
            };
            let old = rows[idx].clone();
            rows[idx].done = !rows[idx].done;
            let new = rows[idx].clone();
            version += 1;
            source.push_commit(
                Version(version),
                vec![GroupBundlePart {
                    query_id: TASKS_QUERY,
                    bundle: make_delta(version, &[(Some(&old), Some(&new))]),
                }],
            );
        }
        driver.notify_changed();
        frame_no += 1;

        let ds0 = driver.stats();
        let c0 = process_cpu_time();
        let t0 = Instant::now();
        let out = driver
            .on_frame(frame_no, frame_no * 8_333_333, &mut source)
            .expect("burst frame")
            .expect("burst commit");
        let dt = t0.elapsed();
        let dcpu = process_cpu_time().saturating_sub(c0);
        let dsd = driver.stats().delta_since(ds0);

        assert_eq!(dsd.take_calls, 1, "500-commit burst must issue 1 Take");
        assert_eq!(
            dsd.bundles_applied, 1,
            "500-commit burst must apply 1 merged bundle"
        );
        assert_eq!(
            dsd.frames_committed, 1,
            "500-commit burst must commit at most 1 frame"
        );

        if i >= 3 {
            wall_3_frame.push(dt);
            timings_3.push(out.timings);
            cpu_3 += dcpu;
        }
    }
    print_dist("3. 500-commit burst on_frame", wall_3_frame, cpu_3);
    print_stage_medians("burst", &timings_3);
    println!();

    // -------------------------------------------------------------------------
    // 4. Memory & slot recycling across full 10,000-row scroll (measured BEFORE 4K panes so
    //    VmRSS / VmHWM reflect ONLY this single 1080p 10,000-row pane!)
    // -------------------------------------------------------------------------
    println!("[4] Memory & slot recycling (10,000-row KeyedList at 1920x1080):");
    let slots_before = driver
        .list::<BenchTask>(TASKS_QUERY)
        .expect("list")
        .allocated_slot_count();
    for step in (0..TOTAL_ROWS).step_by(200) {
        driver.scroll_list_to_row::<BenchTask>(TASKS_QUERY, step);
        frame_no += 1;
        let _ = driver
            .on_frame(frame_no, frame_no * 8_333_333, &mut source)
            .expect("scroll frame");
    }
    let slots_after = driver
        .list::<BenchTask>(TASKS_QUERY)
        .expect("list")
        .allocated_slot_count();
    let materialized = driver
        .list::<BenchTask>(TASKS_QUERY)
        .expect("list")
        .materialized_count();

    // Check list layer buffer dimensions directly from a fresh commit.
    driver.scroll_list_to_row::<BenchTask>(TASKS_QUERY, 0);
    frame_no += 1;
    let scroll_out = driver
        .on_frame(frame_no, frame_no * 8_333_333, &mut source)
        .expect("back to top")
        .expect("scroll commit");
    let list_layer_size = scroll_out
        .commit
        .changed
        .iter()
        .find_map(|l| match l.content {
            LayerContent::Pixels { size, .. } if l.parent.is_some() => Some(size),
            _ => None,
        })
        .unwrap_or((0, 0));

    let chrome_bytes = driver.buffer().pixels().len();
    let total_px_bytes = driver.total_pixel_buffer_bytes();
    let list_bytes = total_px_bytes.saturating_sub(chrome_bytes);
    let rss_after = read_proc_status_kib("VmRSS:").unwrap_or(0);
    let hwm_after = read_proc_status_kib("VmHWM:").unwrap_or(0);

    println!(
        "  Chrome buffer:        {:>8.2} MiB ({}x{})",
        chrome_bytes as f64 / (1024.0 * 1024.0),
        driver.buffer().width(),
        driver.buffer().height(),
    );
    println!(
        "  List pages:           {:>8.2} MiB ({}x{})",
        list_bytes as f64 / (1024.0 * 1024.0),
        list_layer_size.0,
        list_layer_size.1,
    );
    println!(
        "  Total pixel buffers:  {:>8.2} MiB",
        total_px_bytes as f64 / (1024.0 * 1024.0),
    );
    println!(
        "  Recycled slot pool:   before_scroll={slots_before}, after_10k_scroll={slots_after}, materialized={materialized} (out of {TOTAL_ROWS} rows)"
    );
    println!(
        "  Process VmRSS:        before={:.2} MiB, after={:.2} MiB, peak VmHWM={:.2} MiB",
        rss_before as f64 / 1024.0,
        rss_after as f64 / 1024.0,
        hwm_after as f64 / 1024.0,
    );
    println!();

    // Drop the 1080p driver before measuring isolated Vello CPU & 4K panes.
    drop(driver);
    drop(rows);

    // -------------------------------------------------------------------------
    // 5. Full-pane vs 1-row dirty-rect draw at 1080p and 4K
    // -------------------------------------------------------------------------
    println!("[5] Full-pane vs 1-row dirty-rect draw (isolated Vello CPU & full 4K FrameDriver):");
    measure_isolated_vello(1.0, fonts.clone(), "1080p");
    measure_isolated_vello(2.0, fonts.clone(), "4K");

    // Also measure 4K full FrameDriver 1-row checkbox toggle.
    {
        let (mut d4k, mut s4k, mut r4k) = build_pane_driver(2.0, fonts.clone());
        let t0 = Instant::now();
        let out_init = d4k
            .on_frame(1, 0, &mut s4k)
            .expect("4k init")
            .expect("4k commit");
        println!(
            "  4K initial full-pane on_frame:     wall={}  pixels={}",
            fmt_ms(t0.elapsed()),
            out_init.raster.rasterized_pixels,
        );

        let mut f4k = 1u64;
        let mut v4k = 1u64;
        let iters_4k = 200usize;
        let mut wall_4k_cb = Vec::with_capacity(iters_4k);
        let mut timings_4k_cb = Vec::with_capacity(iters_4k);
        let mut cpu_4k_cb = Duration::ZERO;
        for i in 0..(10 + iters_4k) {
            let row_idx = i % VISIBLE_ROWS;
            let old = r4k[row_idx].clone();
            r4k[row_idx].done = !r4k[row_idx].done;
            let new = r4k[row_idx].clone();
            v4k += 1;
            f4k += 1;
            s4k.push_commit(
                Version(v4k),
                vec![GroupBundlePart {
                    query_id: TASKS_QUERY,
                    bundle: make_delta(v4k, &[(Some(&old), Some(&new))]),
                }],
            );
            d4k.notify_changed();
            let c0 = process_cpu_time();
            let t0 = Instant::now();
            let out = d4k
                .on_frame(f4k, f4k * 8_333_333, &mut s4k)
                .expect("4k cb")
                .expect("4k cb commit");
            let dt = t0.elapsed();
            let dcpu = process_cpu_time().saturating_sub(c0);
            if i >= 10 {
                wall_4k_cb.push(dt);
                timings_4k_cb.push(out.timings);
                cpu_4k_cb += dcpu;
            }
        }
        print_dist("4K on_frame checkbox toggle", wall_4k_cb, cpu_4k_cb);
        print_stage_medians("4K cb", &timings_4k_cb);
        println!(
            "  4K total pixel buffers: {:.2} MiB",
            d4k.total_pixel_buffer_bytes() as f64 / (1024.0 * 1024.0)
        );
    }
    println!();

    // Decision gate checks (`plans/ui_u1_plan.md` §11.7)
    println!("=== Decision Gate Check (<= 2.000 ms p99 at 1080p) ===");
    for (name, mut wall) in [
        ("1a checkbox toggle", wall_1a),
        ("1b title edit", wall_1b),
        ("1d new letters", wall_1d),
        ("1e another row", wall_1e),
    ] {
        wall.sort_unstable();
        let p99 = percentile(&wall, 0.99);
        let is_fine = p99 <= Duration::from_millis(2);
        println!(
            "  {name:<20} p99 = {} max = {} ({})",
            fmt_ms(p99),
            fmt_ms(*wall.last().unwrap()),
            if is_fine { "PASS" } else { "OVER 2 ms" }
        );
    }
}
