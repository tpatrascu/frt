//! Seeded random headless UI runs (`--test ui-runs`) comparing `frt-ui` (`MasonryHost`,
//! `BindingTable`, `KeyedList`, `FrameDriver`, `LayerCommit`, IME) against a reference `BTreeMap`
//! model across bursts, off-screen/on-screen edits, inserts above anchor, scrolls, focus pinning,
//! stale-frame clicks, resizes, >2 ms slow bundles, screen-reader toggles, and IME sequences.

use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, BooleanArray, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{Field, Schema};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::DataType;
use frt_app::{Batch, Bundle, Column, ColumnMask, OrdValue, Row, Version};
use frt_ui::{
    Binding, BufferSource, CoalescingFrameSource, Column as UiColumn, CommandOutbox,
    CpuLayerRenderer, External3D, FrameDriver, FrameError, FrameOutput, GroupBundlePart,
    HostConfig, KeyedList, KeyedListConfig, Label, Layer, LayerBuffer, LayerContent, LayerId,
    LiveQueryId, MasonryHost, RawWidget, RenderError, RgbaBufferId, Row as UiRow, RowKeyId,
    TextInput, WhenSlot, build_ui, rasterize_root_layer,
};
use masonry::properties::types::CrossAxisAlignment;
use masonry::theme::BACKGROUND_COLOR;
use masonry::widgets::{Label as MasonryLabel, TextArea};
use masonry_core::core::{Ime, PointerEvent, TextEvent, WindowEvent};
use masonry_core::dpi::{PhysicalPosition, PhysicalSize};
use masonry_core::kurbo::{Point, Rect};
use masonry_core::ui_events::keyboard::Modifiers;
use masonry_core::ui_events::pointer::{
    PointerButton, PointerButtonEvent, PointerButtons, PointerId, PointerInfo, PointerState,
    PointerType,
};

use crate::rng::Rng;

macro_rules! counts {
    ($($name:ident: $text:literal),* $(,)?) => {
        #[derive(Debug, Default)]
        pub struct Counts {
            pub steps: u64,
            $(pub $name: u64,)*
        }

        impl Counts {
            pub fn all(&self) -> Vec<(&'static str, u64)> {
                vec![$(($text, self.$name)),*]
            }

            pub fn too_rare(&self) -> Vec<&'static str> {
                self.all()
                    .into_iter()
                    .filter(|(_, count)| *count < 100)
                    .map(|(name, _)| name)
                    .collect()
            }
        }
    };
}

counts! {
    frames_committed: "frames committed",
    frames_offscreen_noop: "off-screen-only frames skipped (0 work)",
    bursts: "multi-commit bursts coalesced",
    commits_coalesced: "individual commits merged into bursts",
    asked_early: "bursts that went on after the app had asked",
    visible_edits: "visible row edits",
    offscreen_edits: "off-screen row edits",
    inserts_above_anchor: "inserts above scroll anchor verified",
    scrolls: "scroll actions",
    focus_pin_roundtrips: "focused row scroll-away & back round-trips",
    stale_frame_clicks: "clicks remapped via displayed frame map",
    resizes: "pane resizes with External3D bounds verified",
    slow_bundle_timeouts: "slow (>2 ms) bundle timeouts",
    ime_sequences: "IME preedit/commit/cancel sequences",
    a11y_toggles: "AccessKit screen-reader toggles",
}

const TASKS_QUERY: LiveQueryId = LiveQueryId(1);
const COUNT_QUERY: LiveQueryId = LiveQueryId(2);
const EXT_3D_ID: u64 = 707;
const OVERDUE_CUTOFF: i64 = 50;

const COL_ID: usize = 0;
const COL_DONE: usize = 1;
const COL_TITLE: usize = 2;
const COL_DUE: usize = 3;
const COL_NOTE: usize = 4;

#[derive(Debug)]
enum SimTask {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnedTask {
    id: i64,
    done: bool,
    title: String,
    due: i64,
    note: String,
}

#[derive(Debug, Clone, Copy)]
struct SimTaskRef<'a> {
    id: i64,
    done: bool,
    title: &'a str,
    due: i64,
    note: &'a str,
}

impl Row for SimTask {
    type Key = i64;
    type OrderKey = OrdValue<i64>;
    type Borrowed<'a> = SimTaskRef<'a>;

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
            name: "due",
            data_type: DataType::Int64,
            nullable: false,
        },
        Column {
            name: "note",
            data_type: DataType::VarChar,
            nullable: false,
        },
    ];

    fn borrow(batch: &RecordBatch, row: usize) -> SimTaskRef<'_> {
        SimTaskRef {
            id: batch.column(COL_ID).as_primitive::<Int64Type>().value(row),
            done: batch.column(COL_DONE).as_boolean().value(row),
            title: batch.column(COL_TITLE).as_string_view().value(row),
            due: batch.column(COL_DUE).as_primitive::<Int64Type>().value(row),
            note: batch.column(COL_NOTE).as_string_view().value(row),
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
enum SimCount {}

impl Row for SimCount {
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum SimCmd {
    Toggle(i64, bool),
    InputChanged(String),
}

fn task_schema() -> Arc<Schema> {
    static SCHEMA: OnceLock<Arc<Schema>> = OnceLock::new();
    Arc::clone(SCHEMA.get_or_init(|| {
        let fields: Vec<Field> = SimTask::COLUMNS
            .iter()
            .map(|c| Field::new(c.name, c.data_type.to_arrow_type(), c.nullable))
            .collect();
        Arc::new(Schema::new(fields))
    }))
}

fn count_schema() -> Arc<Schema> {
    static SCHEMA: OnceLock<Arc<Schema>> = OnceLock::new();
    Arc::clone(SCHEMA.get_or_init(|| {
        Arc::new(Schema::new(vec![Field::new(
            "total",
            DataType::Int64.to_arrow_type(),
            false,
        )]))
    }))
}

fn sim_fonts() -> Vec<Vec<u8>> {
    static FONTS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let candidates = [
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
            ];
            let mut out = Vec::new();
            for path in candidates {
                if Path::new(path).is_file()
                    && let Ok(bytes) = std::fs::read(path)
                {
                    out.push(bytes);
                    break;
                }
            }
            out
        })
        .clone()
}

fn make_task_batch(rows: &[&OwnedTask]) -> RecordBatch {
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
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.due))),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.note.as_str()))
                .collect::<StringViewArray>(),
        ),
    ];
    RecordBatch::try_new(task_schema(), columns).expect("valid task batch")
}

fn make_delta(version: u64, ops: &[(Option<&OwnedTask>, Option<&OwnedTask>)]) -> Bundle {
    let mut rows = Vec::with_capacity(ops.len() * 2);
    let mut weights = Vec::with_capacity(ops.len() * 2);
    for (old, new) in ops {
        if let Some(o) = old {
            rows.push(*o);
            weights.push(-1i64);
        }
        if let Some(n) = new {
            rows.push(*n);
            weights.push(1i64);
        }
    }
    let batch = make_task_batch(&rows);
    let exec = ExecBatch::with_weights(batch, Int64Array::from(weights)).expect("weighted");
    Bundle::delta(Version(version), Batch::from(exec))
}

fn make_count_snapshot(version: u64, total: i64) -> Bundle {
    let batch = RecordBatch::try_new(
        count_schema(),
        vec![Arc::new(Int64Array::from(vec![total]))],
    )
    .expect("count snap");
    Bundle::snapshot(Version(version), batch)
}

fn make_count_delta(version: u64, old_total: i64, new_total: i64) -> Bundle {
    let batch = RecordBatch::try_new(
        count_schema(),
        vec![Arc::new(Int64Array::from(vec![old_total, new_total]))],
    )
    .expect("count delta");
    let exec = ExecBatch::with_weights(batch, Int64Array::from(vec![-1, 1])).expect("weighted");
    Bundle::delta(Version(version), Batch::from(exec))
}

fn pointer_state(x: f64, y: f64, pressed: bool) -> PointerState {
    let mut buttons = PointerButtons::default();
    if pressed {
        buttons.insert(PointerButton::Primary);
    }
    PointerState {
        time: 0,
        position: PhysicalPosition { x, y },
        buttons,
        modifiers: Modifiers::empty(),
        count: 1,
        contact_geometry: PhysicalSize {
            width: 1.0,
            height: 1.0,
        },
        orientation: Default::default(),
        pressure: if pressed { 0.5 } else { 0.0 },
        tangential_pressure: 0.0,
        scale_factor: 1.0,
    }
}

fn primary_pointer() -> PointerInfo {
    PointerInfo {
        pointer_id: Some(PointerId::PRIMARY),
        persistent_device_id: None,
        pointer_type: PointerType::Mouse,
    }
}

fn rects_overlap(a: Rect, b: Rect) -> bool {
    let ix0 = a.x0.max(b.x0);
    let iy0 = a.y0.max(b.y0);
    let ix1 = a.x1.min(b.x1);
    let iy1 = a.y1.min(b.y1);
    (ix1 - ix0) > 0.5 && (iy1 - iy0) > 0.5
}

fn check_invariants(
    driver: &mut Window,
    model: &BTreeMap<i64, OwnedTask>,
    count_label_id: masonry_core::core::WidgetId,
    expected_version: Version,
    check_table_matches_model: bool,
) -> Result<(), String> {
    let live = driver
        .table::<SimTask>(TASKS_QUERY)
        .ok_or("missing tasks table")?;
    let count_tbl = driver
        .table::<SimCount>(COUNT_QUERY)
        .ok_or("missing count table")?;
    let list = driver
        .list::<SimTask>(TASKS_QUERY)
        .ok_or("missing tasks list")?;

    // 1. Neither table may ever advance ahead of the driver's single displayed version.
    if live.version() > Some(expected_version) || count_tbl.version() > Some(expected_version) {
        return Err(format!(
            "table version ahead of frame {:?}: tasks={:?}, count={:?}",
            expected_version,
            live.version(),
            count_tbl.version()
        ));
    }

    // 2. List count and displayed count label must agree on EVERY frame.
    let count_val = count_tbl.at(0).unwrap_or(-1);
    if count_val as usize != live.len() {
        return Err(format!(
            "count table {count_val} != live table len {}",
            live.len()
        ));
    }
    let label_text = driver
        .host()
        .get_widget(count_label_id)
        .ok_or("missing count label")?
        .downcast::<MasonryLabel>()
        .ok_or("count label wrong type")?
        .text()
        .to_string();
    let expected_label = format!("Count: {}", live.len());
    if label_text != expected_label {
        return Err(format!(
            "count label '{label_text}' != expected '{expected_label}'"
        ));
    }

    // 3. Slot pool must stay bounded relative to viewport + overscan (never materializing 5,000 rows).
    let max_reasonable_slots =
        ((list.viewport_height() / list.row_height()).ceil() as usize + 4) * 4 + 16;
    if list.allocated_slot_count() > max_reasonable_slots {
        return Err(format!(
            "slot pool grew unbounded: {} > {max_reasonable_slots} (total rows={})",
            list.allocated_slot_count(),
            live.len()
        ));
    }

    // 4. Visible rows and their properties must equal the reference BTreeMap at Bundle.version.
    if check_table_matches_model {
        if driver.displayed_version() != Some(expected_version) {
            return Err(format!(
                "displayed version {:?} != expected {:?}",
                driver.displayed_version(),
                expected_version
            ));
        }
        if live.len() != model.len() {
            return Err(format!(
                "live table len {} != model len {}",
                live.len(),
                model.len()
            ));
        }
        check_rows(driver, model)?;
    }
    check_picture(driver)
}

/// The elements of the list show exactly the rows of the model that belong there.
fn check_rows(
    driver: &FrameDriver<SimCmd>,
    model: &BTreeMap<i64, OwnedTask>,
) -> Result<(), String> {
    let list = (driver.list::<SimTask>(TASKS_QUERY)).ok_or("missing tasks list")?;
    let (height, view) = (list.row_height(), list.viewport_height());
    // Masonry puts everything at whole points.
    let offset = list.scroll_y().round();
    let end = (model.len() as f64 * height - view).max(0.0);
    if !(0.0..=end.round()).contains(&offset) {
        return Err(format!("the list is at {offset}, and its end at {end}"));
    }
    let places = (0..model.len()).map(|at| at as f64 * height - offset);
    let wanted = model.keys().copied().zip(places);
    let wanted: Vec<_> = wanted
        .filter(|(_, y)| y + height > 0.0 && *y < view)
        .collect();
    let visible = list.visible_rows_in_viewport();
    if visible != wanted {
        return Err(format!("visible rows {visible:?} instead of {wanted:?}"));
    }
    for (key, _) in visible {
        let row = list.row_widget_id(&key).ok_or("a row without an element")?;
        let row = driver.host().get_widget(row).ok_or("an unknown element")?;
        let [checkbox, label, badge] = &row.children()[..] else {
            return Err("a row with other elements".into());
        };
        let title = label.downcast::<MasonryLabel>().ok_or("no title")?;
        let badge = badge.downcast::<WhenSlot>().ok_or("no badge")?;
        let is_done = checkbox.get_debug_text().as_deref() == Some("[X]");
        let shown = (is_done, title.text().to_string(), badge.is_visible());
        let task = &model[&key];
        let live = driver.table::<SimTask>(TASKS_QUERY);
        let live = live.and_then(|it| it.get(&key)).ok_or("no such row")?;
        if (live.id, live.note) != (task.id, task.note.as_str()) {
            return Err(format!("row {key} has other columns in the table"));
        }
        let wanted = (task.done, task.title.clone(), task.due < OVERDUE_CUTOFF);
        if shown != wanted {
            return Err(format!("row {key} shows {shown:?} instead of {wanted:?}"));
        }
    }
    Ok(())
}

/// All layers together look as if everything had just been drawn at once.
fn check_picture(driver: &mut Window) -> Result<(), String> {
    // Drawing everything would take away what a frame has still to say.
    if driver.host().access_tree_active() || driver.host().needs_redraw() {
        return Ok(());
    }
    let size = driver.host().size();
    let (plan, _) = driver.host_mut().redraw();
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut whole = LayerBuffer::new(size.width, size.height);
    rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut whole)
        .map_err(|e| format!("drawing everything: {e}"))?;

    let list = (driver.list::<SimTask>(TASKS_QUERY)).ok_or("missing tasks list")?;
    let offset = list.scroll_y().round();
    let layers = driver.layers.values();
    let others = layers.clone().filter(|it| it.id != LayerId::CHROME);
    let above: Vec<Rect> = (others.filter(|it| it.parent.is_none()))
        .map(|it| it.position)
        .collect();
    let at_pixel = |x: usize, y: usize| y * size.width as usize + x;
    let mut compared = vec![false; at_pixel(0, size.height as usize)];
    for layer in layers {
        let LayerContent::Pixels {
            rgba_buffer_id,
            source,
            ..
        } = &layer.content
        else {
            continue;
        };
        let buffer = driver.compositor().buffer_by_id(*rgba_buffer_id);
        let buffer = buffer.ok_or("a layer without a buffer")?;
        // The layers of a list have their places in its content.
        let list = layer.parent.and_then(|id| driver.layers.get(&id));
        let (left, top) = list.map_or((0.0, 0.0), |list| {
            (list.position.x0, list.position.y0 - offset)
        });
        let left = (left + layer.position.x0).round() as i64;
        let top = (top + layer.position.y0).round() as i64;
        let pane = Rect::new(0.0, 0.0, size.width.into(), size.height.into());
        let clip = list.map_or(pane, |list| list.position.intersect(pane));
        for y in 0..source.height() {
            for x in 0..source.width() {
                let at = (left + i64::from(x), top + i64::from(y));
                let middle = Point::new(at.0 as f64 + 0.5, at.1 as f64 + 0.5);
                let is_covered = list.is_none() && above.iter().any(|it| it.contains(middle));
                if !clip.contains(middle) || is_covered {
                    continue;
                }
                compared[at_pixel(at.0 as usize, at.1 as usize)] = true;
                let shown = buffer.pixel(source.x0 + x, source.y0 + y);
                let wanted = whole.pixel(at.0 as u32, at.1 as u32);
                // The same text rounds differently if it lies elsewhere in a tile of the renderer.
                if shown.iter().zip(wanted).any(|(a, b)| a.abs_diff(b) > 1) {
                    return Err(format!("pixel {at:?} is {shown:?} instead of {wanted:?}"));
                }
            }
        }
    }
    // Somebody else draws the 3D view.
    let mut views = driver.layers.values();
    let view = views.find(|it| matches!(it.content, LayerContent::Image { .. }));
    let view = view.map_or(Rect::ZERO, |it| it.position.inflate(1.0, 1.0));
    for (at, _) in compared.iter().enumerate().filter(|(_, is)| !**is) {
        let (x, y) = (at % size.width as usize, at / size.width as usize);
        if !view.contains(Point::new(x as f64 + 0.5, y as f64 + 0.5)) {
            return Err(format!("pixel {:?} is in no layer", (x, y)));
        }
    }
    Ok(())
}

/// The driver, and everything that the UI service knows of it.
struct Window {
    driver: FrameDriver<SimCmd>,
    layers: HashMap<LayerId, Layer>,
}

impl Window {
    fn on_frame(
        &mut self,
        frame_no: u64,
        time: u64,
        source: &mut CoalescingFrameSource,
    ) -> Result<Option<FrameOutput>, FrameError> {
        let output = self.driver.on_frame(frame_no, time, source)?;
        if let Some(output) = &output {
            for layer in &output.commit.changed {
                self.layers.insert(layer.id, layer.clone());
            }
            for id in &output.commit.removed {
                self.layers.remove(id);
            }
        }
        Ok(output)
    }
}

impl Deref for Window {
    type Target = FrameDriver<SimCmd>;

    fn deref(&self) -> &Self::Target {
        &self.driver
    }
}

impl DerefMut for Window {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.driver
    }
}

/// Buffers as the UI service hands them out: colours are multiplied by their opacity, and another size
/// is another buffer.
struct DeskBuffers(u64);

impl BufferSource for DeskBuffers {
    fn add(&mut self, width: u32, height: u32) -> Result<(RgbaBufferId, LayerBuffer), RenderError> {
        self.0 += 1;
        let memory = vec![0; width as usize * height as usize * 4];
        let buffer = LayerBuffer::shared(width, height, Box::new(memory));
        Ok((RgbaBufferId(self.0), buffer.ok_or(RenderError::NoBuffer)?))
    }

    fn remove(&mut self, _: RgbaBufferId) {}
}

/// Whether the frame changes the picture. A screen reader may hear of something that nobody sees.
fn is_drawn(driver: &Window, out: Option<&FrameOutput>) -> bool {
    let hears = driver.host().access_tree_active();
    out.is_some_and(|it| !it.commit.changed.is_empty() || !it.commit.removed.is_empty() || !hears)
}

/// The rows that a list draws before anybody sees them come in the frames after a change. Only then does
/// a frame in which nothing has changed commit nothing.
fn finish_reserve(
    driver: &mut Window,
    source: &mut CoalescingFrameSource,
    frame_no: &mut u64,
) -> Result<(), String> {
    for _ in 0..20 {
        if !driver.frame_requested() {
            return Ok(());
        }
        *frame_no += 1;
        driver
            .on_frame(*frame_no, *frame_no * 16_000_000, source)
            .map_err(|e| format!("reserve error: {e}"))?;
    }
    Err("the reserve is never complete".into())
}

/// Run one seeded headless UI simulation and update aggregate `counts`.
pub fn run(seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let (mut width, mut height) = (640u32, 320u32);
    let row_height = 36.0;

    // Choose initial size between 80 and 5,000 rows (scaling up on ~1 in 15 runs so 2,000 runs
    // exercise full 5,000-row lists while completing rapidly).
    let initial_count: usize = if rng.percent(7) {
        1_500 + rng.below(3_501) // up to 5,000 rows
    } else {
        120 + rng.below(180)
    };

    let count_binding = Binding::query::<SimCount, _>(
        COUNT_QUERY,
        ColumnMask::of(0),
        Arc::<str>::from("Count: 0"),
        |t| Arc::from(format!("Count: {}", t.at(0).unwrap_or(0))),
    );

    let (list, list_widget) = KeyedList::<SimTask, SimCmd>::new(
        TASKS_QUERY,
        KeyedListConfig::new(row_height, 420.0, 280.0).with_overscan_screens(0.5),
        |row| {
            row.checkbox(
                ColumnMask::of(COL_DONE),
                |t| t.done,
                Some(Box::new(|key, next| SimCmd::Toggle(*key, next))),
            );
            row.label(ColumnMask::of(COL_TITLE), |t| Arc::from(t.title));
            row.when_badge(
                ColumnMask::of(COL_DUE),
                |t| t.due < OVERDUE_CUTOFF,
                "Overdue",
            );
        },
    );

    let header = UiRow::<SimCmd>::new()
        .gap(8.0)
        .child(Label::new(count_binding))
        .child(TextInput::new("").on_change(SimCmd::InputChanged));

    let body = UiRow::<SimCmd>::new()
        .gap(0.0)
        .cross_axis_alignment(CrossAxisAlignment::Stretch)
        .flex_child(RawWidget(list_widget), 2.0)
        .flex_child(External3D::new(EXT_3D_ID, 200.0, 280.0), 1.0);

    let root = UiColumn::<SimCmd>::new()
        .gap(0.0)
        .cross_axis_alignment(CrossAxisAlignment::Stretch)
        .child(header)
        .flex_child(body, 1.0);

    let (widget_tree, bindings) = build_ui(root);
    let host = MasonryHost::new(widget_tree, HostConfig::new(width, height, sim_fonts()));

    // Locate header count label and header TextArea IDs.
    let (count_label_id, text_area_id) = {
        let root_children = host.get_widget(host.content_root_id()).unwrap().children();
        let header_children = root_children[0].children();
        let count_label_id = header_children[0].id();
        let input_widget = header_children[1];
        let text_area_id = input_widget
            .downcast::<masonry::widgets::TextInput>()
            .expect("header child 1 is TextInput")
            .area_pod()
            .id();
        (count_label_id, text_area_id)
    };

    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = Window {
        driver: FrameDriver::new(host, bindings, renderer),
        layers: HashMap::new(),
    };
    if seed % 2 == 1 {
        driver.use_buffers(Box::new(DeskBuffers(0)));
    }
    driver.register_table::<SimCount>(COUNT_QUERY);
    driver.register_list::<SimTask>(list);

    let mut model: BTreeMap<i64, OwnedTask> = BTreeMap::new();
    // Leave key space [0..10_000) free for inserts above the scroll anchor!
    let mut next_high_id = 10_000i64;
    let mut next_low_id = 9_999i64;
    for i in 0..initial_count {
        let id = next_high_id;
        next_high_id += 1;
        model.insert(
            id,
            OwnedTask {
                id,
                done: i % 3 == 0,
                title: format!("Task {id}"),
                due: if i % 5 == 0 { 20 } else { 100 },
                note: "init".into(),
            },
        );
    }

    let mut source = CoalescingFrameSource::new();
    let mut version = 1u64;
    let mut frame_no = 1u64;
    let snap_refs: Vec<&OwnedTask> = model.values().collect();
    source.push_commit(
        Version(version),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(version), make_task_batch(&snap_refs)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: make_count_snapshot(version, model.len() as i64),
            },
        ],
    );
    driver.notify_changed();
    let init_frame = driver
        .on_frame(frame_no, frame_no * 16_000_000, &mut source)
        .map_err(|e| format!("init frame error: {e}"))?
        .ok_or("init frame must commit")?;
    counts.frames_committed += 1;
    if init_frame.commit.a11y.is_some() {
        return Err("a11y emitted while screen reader inactive".into());
    }
    check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;

    // Run 12 randomized steps per seed (across 2,000 seeds = 24,000+ steps covering every scenario).
    let steps_in_run = 10 + rng.below(6);
    for _ in 0..steps_in_run {
        counts.steps += 1;
        let action = rng.below(100);

        if action < 14 {
            finish_reserve(&mut driver, &mut source, &mut frame_no)?;
            // Off-screen-only edit: MUST return None (0 layout, 0 paint, 0 LayerCommit)!
            let list = driver.list::<SimTask>(TASKS_QUERY).unwrap();
            let offscreen_key = model
                .keys()
                .rev()
                .find(|k| !list.is_materialized(k))
                .copied();
            if let Some(key) = offscreen_key {
                let old = model[&key].clone();
                let mut new = old.clone();
                new.done = !new.done;
                new.title = format!("Offscreen {version}");
                model.insert(key, new.clone());
                version += 1;
                source.push_commit(
                    Version(version),
                    vec![GroupBundlePart {
                        query_id: TASKS_QUERY,
                        bundle: make_delta(version, &[(Some(&old), Some(&new))]),
                    }],
                );
                driver.notify_changed();
                frame_no += 1;
                let h0 = driver.host().stats();
                let out = driver
                    .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                    .map_err(|e| format!("offscreen frame error: {e}"))?;
                if is_drawn(&driver, out.as_ref()) {
                    return Err(format!(
                        "off-screen-only edit on key {key} emitted a LayerCommit"
                    ));
                }
                let hd = driver.host().stats().delta_since(h0);
                let redraws = u64::from(driver.host().access_tree_active());
                if hd.layout_passes != 0 || hd.redraw_calls > redraws || hd.rasterized_pixels != 0 {
                    return Err(format!(
                        "off-screen edit caused work: layout={}, redraw={}, pixels={}",
                        hd.layout_passes, hd.redraw_calls, hd.rasterized_pixels
                    ));
                }
                counts.offscreen_edits += 1;
                counts.frames_offscreen_noop += 1;
                check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
                continue;
            }
        } else if action < 26 {
            // Multi-commit burst (2..=500 commits between two on_frame calls) coalesced to 1 Take!
            let burst_len = if rng.percent(15) {
                100 + rng.below(401) // up to 500 commits in a burst!
            } else {
                2 + rng.below(20)
            };
            // The app asks at some moment of the burst, or only when the frame begins.
            let asks_after = rng.percent(50).then(|| rng.below(burst_len));
            let mut asked = None;
            let s0 = driver.stats();
            for b in 0..burst_len {
                let old_count = model.len() as i64;
                version += 1;
                if b % 3 == 0 && next_high_id < 1_000_000 {
                    let id = next_high_id;
                    next_high_id += 1;
                    let row = OwnedTask {
                        id,
                        done: rng.percent(50),
                        title: format!("Burst {id}"),
                        due: if rng.percent(25) { 10 } else { 120 },
                        note: "b".into(),
                    };
                    model.insert(id, row.clone());
                    let new_count = model.len() as i64;
                    source.push_commit(
                        Version(version),
                        vec![
                            GroupBundlePart {
                                query_id: TASKS_QUERY,
                                bundle: make_delta(version, &[(None, Some(&row))]),
                            },
                            GroupBundlePart {
                                query_id: COUNT_QUERY,
                                bundle: make_count_delta(version, old_count, new_count),
                            },
                        ],
                    );
                } else if let Some(&key) = model.keys().next() {
                    let old = model[&key].clone();
                    let mut new = old.clone();
                    new.done = !new.done;
                    model.insert(key, new.clone());
                    source.push_commit(
                        Version(version),
                        vec![GroupBundlePart {
                            query_id: TASKS_QUERY,
                            bundle: make_delta(version, &[(Some(&old), Some(&new))]),
                        }],
                    );
                }
                if b == 0 {
                    driver.notify_changed();
                }
                if asks_after == Some(b) {
                    driver.ask(&mut source);
                    asked = Some(version);
                }
            }
            // Nothing applied yet before on_frame!
            if driver.stats().delta_since(s0).take_calls != 0 {
                return Err("burst triggered Take before on_frame".into());
            }
            frame_no += 1;
            let out = driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("burst frame error: {e}"))?;
            let sd = driver.stats().delta_since(s0);
            if sd.take_calls != 1 || sd.bundles_applied != 1 || sd.frames_committed > 1 {
                return Err(format!(
                    "burst of {burst_len} commits did not coalesce: takes={}, applied={}, frames={}",
                    sd.take_calls, sd.bundles_applied, sd.frames_committed
                ));
            }
            if out.is_some() {
                counts.frames_committed += 1;
            }
            // Whatever came after the question is in the next frame, although nobody tells of it again.
            if let Some(asked) = asked
                && asked != version
            {
                if driver.displayed_version() != Some(Version(asked)) {
                    return Err("the frame does not show what was asked for".into());
                }
                driver.ask(&mut source);
                if !driver.frame_requested() {
                    return Err("what came after the question is lost".into());
                }
                frame_no += 1;
                let out = driver
                    .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                    .map_err(|e| format!("second burst frame error: {e}"))?;
                counts.frames_committed += u64::from(out.is_some());
                counts.asked_early += 1;
            }
            counts.bursts += 1;
            counts.commits_coalesced += burst_len as u64;
            check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
            continue;
        } else if action < 38 {
            // Visible row edit (toggle done / title / due / unbound note).
            finish_reserve(&mut driver, &mut source, &mut frame_no)?;
            let visible = driver
                .list::<SimTask>(TASKS_QUERY)
                .unwrap()
                .visible_rows_in_viewport();
            if !visible.is_empty() {
                let (key, _) = visible[rng.below(visible.len())];
                let old = model[&key].clone();
                let mut new = old.clone();
                let col_kind = rng.below(4);
                match col_kind {
                    0 => new.done = !new.done,
                    1 => new.title = format!("Edited {key} v{version}"),
                    2 => new.due = if new.due < OVERDUE_CUTOFF { 120 } else { 15 },
                    _ => new.note = format!("unbound {version}"),
                }
                model.insert(key, new.clone());
                version += 1;
                source.push_commit(
                    Version(version),
                    vec![GroupBundlePart {
                        query_id: TASKS_QUERY,
                        bundle: make_delta(version, &[(Some(&old), Some(&new))]),
                    }],
                );
                driver.notify_changed();
                frame_no += 1;
                let out = driver
                    .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                    .map_err(|e| format!("visible edit error: {e}"))?;
                if col_kind == 3 && is_drawn(&driver, out.as_ref()) {
                    return Err("unbound column edit emitted a LayerCommit".into());
                }
                if out.is_some() {
                    counts.frames_committed += 1;
                }
                counts.visible_edits += 1;
                check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
                continue;
            }
        } else if action < 48 {
            // Scroll to middle + insert rows ABOVE the scroll anchor -> visible keys & offsets stay pinned!
            let target_row = (model.len() / 3)
                .max(20)
                .min(model.len().saturating_sub(10));
            driver.scroll_list_to_row::<SimTask>(TASKS_QUERY, target_row);
            frame_no += 1;
            if driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("pre-insert scroll error: {e}"))?
                .is_some()
            {
                counts.frames_committed += 1;
            }
            let before_vis = driver
                .list::<SimTask>(TASKS_QUERY)
                .unwrap()
                .visible_rows_in_viewport();
            if !before_vis.is_empty() && next_low_id >= 10 {
                let insert_n = 1 + rng.below(5);
                let old_count = model.len() as i64;
                let mut added = Vec::with_capacity(insert_n);
                for _ in 0..insert_n {
                    let id = next_low_id;
                    next_low_id -= 1;
                    let row = OwnedTask {
                        id,
                        done: false,
                        title: format!("Above {id}"),
                        due: 100,
                        note: "a".into(),
                    };
                    model.insert(id, row.clone());
                    added.push(row);
                }
                let ops: Vec<_> = added.iter().map(|r| (None, Some(r))).collect();
                version += 1;
                source.push_commit(
                    Version(version),
                    vec![
                        GroupBundlePart {
                            query_id: TASKS_QUERY,
                            bundle: make_delta(version, &ops),
                        },
                        GroupBundlePart {
                            query_id: COUNT_QUERY,
                            bundle: make_count_delta(version, old_count, model.len() as i64),
                        },
                    ],
                );
                driver.notify_changed();
                frame_no += 1;
                if driver
                    .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                    .map_err(|e| format!("insert-above error: {e}"))?
                    .is_some()
                {
                    counts.frames_committed += 1;
                }
                let after_vis = driver
                    .list::<SimTask>(TASKS_QUERY)
                    .unwrap()
                    .visible_rows_in_viewport();
                if after_vis != before_vis {
                    return Err(format!(
                        "scroll anchor jumped after inserting {insert_n} rows above: before={:?}, after={:?}",
                        &before_vis[..before_vis.len().min(3)],
                        &after_vis[..after_vis.len().min(3)]
                    ));
                }
                counts.inserts_above_anchor += 1;
                check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
                continue;
            }
        } else if action < 58 {
            // Random scroll.
            let target = rng.below(model.len().max(1));
            driver.scroll_list_to_row::<SimTask>(TASKS_QUERY, target);
            frame_no += 1;
            if driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("scroll error: {e}"))?
                .is_some()
            {
                counts.frames_committed += 1;
            }
            counts.scrolls += 1;
            check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
            continue;
        } else if action < 68 {
            // Focus pinning round-trip: focus a visible row's checkbox, scroll far away and back!
            let visible = driver
                .list::<SimTask>(TASKS_QUERY)
                .unwrap()
                .visible_rows_in_viewport();
            if !visible.is_empty() && model.len() >= 80 {
                let (focus_key, _) = visible[0];
                let orig_widget = driver
                    .list::<SimTask>(TASKS_QUERY)
                    .unwrap()
                    .row_widget_id(&focus_key)
                    .ok_or("missing row widget")?;
                let cb_id = driver
                    .list::<SimTask>(TASKS_QUERY)
                    .unwrap()
                    .row_focusables(&focus_key)
                    .ok_or("missing focusables")?[0];
                driver.host_mut().focus_on(Some(cb_id));
                let orig_row_pos = driver
                    .table::<SimTask>(TASKS_QUERY)
                    .unwrap()
                    .position_of(&focus_key)
                    .unwrap_or(0);
                let far_row = if orig_row_pos < model.len() / 2 {
                    model.len() - 1
                } else {
                    0
                };
                driver.scroll_list_to_row::<SimTask>(TASKS_QUERY, far_row);
                frame_no += 1;
                if driver
                    .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                    .map_err(|e| format!("focus away error: {e}"))?
                    .is_some()
                {
                    counts.frames_committed += 1;
                }
                if driver.host().focused_widget() != Some(cb_id) {
                    return Err(format!(
                        "focused row widget lost focus when scrolled to row {far_row}"
                    ));
                }
                if driver
                    .list::<SimTask>(TASKS_QUERY)
                    .unwrap()
                    .row_widget_id(&focus_key)
                    != Some(orig_widget)
                {
                    return Err("focused row widget was recycled while scrolled away".into());
                }
                // Scroll back and verify same WidgetId and focus!
                driver.scroll_list_to_row::<SimTask>(TASKS_QUERY, orig_row_pos);
                frame_no += 1;
                if driver
                    .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                    .map_err(|e| format!("focus back error: {e}"))?
                    .is_some()
                {
                    counts.frames_committed += 1;
                }
                if driver.host().focused_widget() != Some(cb_id) {
                    return Err("focused row lost focus after scrolling back".into());
                }
                counts.focus_pin_roundtrips += 1;
                check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
                continue;
            }
        } else if action < 76 {
            // Stale-frame click mapping: record a row on frame F, scroll by 2 rows on frame F+1,
            // then click the old Frame-F coordinates tagged with Frame F -> must hit original row!
            let start_row = (model.len() / 4).min(model.len().saturating_sub(15));
            driver.scroll_list_to_row::<SimTask>(TASKS_QUERY, start_row);
            frame_no += 1;
            let _ = driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("click setup error: {e}"))?;
            let displayed_f = driver.last_frame_no().unwrap_or(frame_no);
            let vis = driver
                .list::<SimTask>(TASKS_QUERY)
                .unwrap()
                .visible_rows_in_viewport();
            if vis.len() >= 4 {
                let (target_key, _) = vis[2];
                let cb_id = driver
                    .list::<SimTask>(TASKS_QUERY)
                    .unwrap()
                    .row_focusables(&target_key)
                    .unwrap()[0];
                if let Some(cb_rect) = driver.host().widget_window_rect(cb_id) {
                    let cx = (cb_rect.x0 + cb_rect.x1) * 0.5;
                    let cy = (cb_rect.y0 + cb_rect.y1) * 0.5;
                    // Shift list by 2 rows so a different row occupies (cx, cy)!
                    driver.scroll_list_to_row::<SimTask>(TASKS_QUERY, start_row + 2);
                    frame_no += 1;
                    if driver
                        .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                        .map_err(|e| format!("click shift error: {e}"))?
                        .is_some()
                    {
                        counts.frames_committed += 1;
                    }
                    let mut outbox = CommandOutbox::new();
                    let info = primary_pointer();
                    let hit = driver.on_pointer_event(
                        displayed_f,
                        PointerEvent::Down(PointerButtonEvent {
                            button: Some(PointerButton::Primary),
                            pointer: info,
                            state: pointer_state(cx, cy, true),
                        }),
                        None,
                        &mut outbox,
                    );
                    driver.on_pointer_event(
                        displayed_f,
                        PointerEvent::Up(PointerButtonEvent {
                            button: Some(PointerButton::Primary),
                            pointer: info,
                            state: pointer_state(cx, cy, false),
                        }),
                        None,
                        &mut outbox,
                    );
                    if hit != Some((TASKS_QUERY, RowKeyId::I64(target_key))) {
                        return Err(format!(
                            "stale-frame click hit {hit:?} instead of key {target_key}"
                        ));
                    }
                    let cmds = outbox.take_all();
                    let expected_next = !model[&target_key].done;
                    if cmds != vec![SimCmd::Toggle(target_key, expected_next)] {
                        return Err(format!(
                            "stale-frame click emitted {cmds:?}, expected Toggle({target_key}, {expected_next})"
                        ));
                    }
                    // Settle hover/press visual state from the click on the next frame.
                    frame_no += 1;
                    if driver
                        .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                        .map_err(|e| format!("post-click frame error: {e}"))?
                        .is_some()
                    {
                        counts.frames_committed += 1;
                    }
                    counts.stale_frame_clicks += 1;
                    continue;
                }
            }
        } else if action < 84 {
            // Resize pane and check External3D bounds update cleanly and remain non-overlapping!
            let sizes = [(640u32, 320u32), (800, 480), (520, 360), (960, 540)];
            let (nw, nh) = *rng.pick(&sizes);
            if (nw, nh) != (width, height) {
                width = nw;
                height = nh;
                driver.on_window_event(WindowEvent::Resize(PhysicalSize::new(width, height)));
                frame_no += 1;
                let out = driver
                    .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                    .map_err(|e| format!("resize error: {e}"))?
                    .ok_or("resize must emit LayerCommit")?;
                counts.frames_committed += 1;
                let ext = out
                    .commit
                    .changed
                    .iter()
                    .find(|l| {
                        matches!(
                            l.content,
                            LayerContent::Image {
                                external_id: EXT_3D_ID
                            }
                        )
                    })
                    .ok_or("resize must emit updated External3D layer")?;
                if ext.position.x1 > f64::from(width) + 1.0
                    || ext.position.y1 > f64::from(height) + 1.0
                {
                    return Err(format!(
                        "External3D {:?} exceeds resized pane {width}x{height}",
                        ext.position
                    ));
                }
                if let Some(chrome) = out.commit.changed.iter().find(|l| l.id == LayerId::CHROME)
                    && rects_overlap(chrome.position, ext.position)
                {
                    return Err(format!(
                        "chrome {:?} overlaps External3D {:?}",
                        chrome.position, ext.position
                    ));
                }
                counts.resizes += 1;
                check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
                continue;
            }
        } else if action < 91 {
            // Slow (> 2 ms) bundle timeout: skips data on this frame, then delivers on next frame!
            let old_ver = Version(version);
            let old_count = model.len() as i64;
            let id = next_high_id;
            next_high_id += 1;
            let row = OwnedTask {
                id,
                done: false,
                title: format!("Slow {id}"),
                due: 100,
                note: "s".into(),
            };
            model.insert(id, row.clone());
            version += 1;
            source.push_commit(
                Version(version),
                vec![
                    GroupBundlePart {
                        query_id: TASKS_QUERY,
                        bundle: make_delta(version, &[(None, Some(&row))]),
                    },
                    GroupBundlePart {
                        query_id: COUNT_QUERY,
                        bundle: make_count_delta(version, old_count, model.len() as i64),
                    },
                ],
            );
            source.set_simulated_delay(Duration::from_millis(5));
            driver.notify_changed();
            frame_no += 1;
            let t0 = driver.stats().bundle_timeouts;
            let _ = driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("slow frame error: {e}"))?;
            if driver.stats().bundle_timeouts != t0 + 1 {
                return Err("slow >2 ms bundle did not time out".into());
            }
            if driver.displayed_version() != Some(old_ver) {
                return Err("slow bundle applied despite exceeding 2 ms budget".into());
            }
            // Next frame: store responds within budget.
            source.set_simulated_delay(Duration::ZERO);
            frame_no += 1;
            let out = driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("recovery frame error: {e}"))?;
            if out.is_some() {
                counts.frames_committed += 1;
            }
            counts.slow_bundle_timeouts += 1;
            check_invariants(&mut driver, &model, count_label_id, Version(version), true)?;
            continue;
        } else if action < 96 {
            // IME sequence: preedit (zero Changed emitted!) -> commit or cancel!
            driver.host_mut().focus_on(Some(text_area_id));
            driver.host_mut().edit_widget(text_area_id, |mut w| {
                let mut area = w.downcast::<TextArea<true>>();
                TextArea::reset_text(&mut area, "");
            });
            let _ = driver.host_mut().take_signals();

            let mut outbox = CommandOutbox::new();
            driver.on_text_event(TextEvent::Ime(Ime::Enabled), &mut outbox);
            driver.on_text_event(
                TextEvent::Ime(Ime::Preedit("にほ".into(), Some((0, 6)))),
                &mut outbox,
            );
            if !outbox.is_empty() {
                return Err(format!(
                    "IME preedit emitted app commands: {:?}",
                    outbox.take_all()
                ));
            }
            let do_commit = rng.percent(70);
            if do_commit {
                let payload = *rng.pick(&["日本 café 🎉", "東京", "über 😊"]);
                driver.on_text_event(TextEvent::Ime(Ime::Commit(payload.into())), &mut outbox);
                let cmds = outbox.take_all();
                if cmds != vec![SimCmd::InputChanged(payload.to_string())] {
                    return Err(format!(
                        "IME commit produced {cmds:?} instead of InputChanged({payload:?})"
                    ));
                }
            } else {
                driver.on_text_event(
                    TextEvent::Ime(Ime::Preedit(String::new(), None)),
                    &mut outbox,
                );
                if !outbox.is_empty() {
                    return Err("IME cancel emitted app commands".into());
                }
            }
            frame_no += 1;
            if driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("ime frame error: {e}"))?
                .is_some()
            {
                counts.frames_committed += 1;
            }
            counts.ime_sequences += 1;
            check_picture(&mut driver)?;
            continue;
        } else {
            // Toggle screen-reader AccessKit mode and verify gating!
            let next_active = !driver.host().access_tree_active();
            driver.host_mut().set_screen_reader_active(next_active);
            frame_no += 1;
            let out = driver
                .on_frame(frame_no, frame_no * 16_000_000, &mut source)
                .map_err(|e| format!("a11y frame error: {e}"))?;
            if next_active {
                let committed = out.ok_or("enabling a11y must commit a frame")?;
                counts.frames_committed += 1;
                if committed.commit.a11y.is_none() {
                    return Err("enabling a11y returned None TreeUpdate".into());
                }
            } else if let Some(committed) = out {
                counts.frames_committed += 1;
                if committed.commit.a11y.is_some() {
                    return Err("disabling a11y still emitted TreeUpdate".into());
                }
            }
            counts.a11y_toggles += 1;
            continue;
        }
    }

    Ok(())
}
