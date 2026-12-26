//! Phase B+ toolkit tests: retained element tree, column/frame-state bindings, value diffing,
//! `When` conditional structure, command-only handlers, and `External3D`.

use std::path::Path;
use std::sync::Arc;

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, BooleanArray, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{Field, Schema};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::DataType;
use frt_app::{Batch, Bundle, Column, ColumnMask, LiveTable, OrdValue, Row, Version};
use frt_ui::{
    Badge, Binding, Checkbox, Column as UiColumn, CommandOutbox, CpuLayerRenderer,
    DirtyRectTracker, External3D, FrameStateId, FrameStateStore, FrameValue, HostConfig, Label,
    LayerBuffer, LiveQueryId, MasonryHost, Row as UiRow, TableLookup, When, build_ui,
    rasterize_root_layer,
};
use masonry::theme::BACKGROUND_COLOR;
use masonry_core::accesskit::{Role, Toggled};
use masonry_core::core::PointerEvent;
use masonry_core::dpi::{PhysicalPosition, PhysicalSize};
use masonry_core::ui_events::keyboard::Modifiers;
use masonry_core::ui_events::pointer::{
    PointerButton, PointerButtonEvent, PointerId, PointerInfo, PointerState, PointerType,
    PointerUpdate,
};

#[derive(Debug)]
enum Task {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TaskRow<'a> {
    id: i64,
    done: bool,
    title: &'a str,
    due: i64,
    note: &'a str, // Intentionally unbound in UI tests
}

const COL_ID: usize = 0;
const COL_DONE: usize = 1;
const COL_TITLE: usize = 2;
const COL_DUE: usize = 3;
const COL_NOTE: usize = 4;

const TASKS_QUERY: LiveQueryId = LiveQueryId(1);
const HOVER_STATE: FrameStateId = FrameStateId(1);
const OVERDUE_CUTOFF: i64 = 50;

fn is_overdue(due: i64) -> bool {
    due < OVERDUE_CUTOFF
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

    fn borrow(batch: &RecordBatch, row: usize) -> TaskRow<'_> {
        TaskRow {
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

fn task_schema() -> Arc<Schema> {
    let fields: Vec<Field> = Task::COLUMNS
        .iter()
        .map(|c| Field::new(c.name, c.data_type.to_arrow_type(), c.nullable))
        .collect();
    Arc::new(Schema::new(fields))
}

fn make_batch(rows: &[TaskRow<'_>]) -> RecordBatch {
    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.id))),
        Arc::new(BooleanArray::from(
            rows.iter().map(|r| Some(r.done)).collect::<Vec<_>>(),
        )),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.title))
                .collect::<StringViewArray>(),
        ),
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.due))),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.note))
                .collect::<StringViewArray>(),
        ),
    ];
    RecordBatch::try_new(task_schema(), columns).expect("valid task batch")
}

fn delta_update(version: u64, old: TaskRow<'_>, new: TaskRow<'_>) -> Bundle {
    let batch = make_batch(&[old, new]);
    let exec = ExecBatch::with_weights(batch, Int64Array::from(vec![-1, 1])).expect("weighted");
    Bundle::delta(Version(version), Batch::from(exec))
}

fn load_test_fonts() -> Vec<Vec<u8>> {
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/usr/share/fonts/opentype/unifont/unifont.otf",
    ];
    let mut fonts = Vec::new();
    for path in candidates {
        if Path::new(path).is_file()
            && let Ok(bytes) = std::fs::read(path)
        {
            fonts.push(bytes);
        }
    }
    assert!(!fonts.is_empty(), "expected at least one test font");
    fonts
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TaskCmd {
    Toggle(i64, bool),
}

fn pointer_state(x: f64, y: f64, buttons: bool) -> PointerState {
    let mut bs = masonry_core::ui_events::pointer::PointerButtons::default();
    if buttons {
        bs.insert(PointerButton::Primary);
    }
    PointerState {
        time: 0,
        position: PhysicalPosition { x, y },
        buttons: bs,
        modifiers: Modifiers::empty(),
        count: 1,
        contact_geometry: PhysicalSize {
            width: 1.0,
            height: 1.0,
        },
        orientation: Default::default(),
        pressure: if buttons { 0.5 } else { 0.0 },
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

fn click_at(host: &mut MasonryHost, x: f64, y: f64) {
    let info = primary_pointer();
    host.handle_pointer_event(PointerEvent::Move(PointerUpdate {
        pointer: info,
        current: pointer_state(x, y, false),
        coalesced: Vec::new(),
        predicted: Vec::new(),
    }));
    host.handle_pointer_event(PointerEvent::Down(PointerButtonEvent {
        button: Some(PointerButton::Primary),
        pointer: info,
        state: pointer_state(x, y, true),
    }));
    host.handle_pointer_event(PointerEvent::Up(PointerButtonEvent {
        button: Some(PointerButton::Primary),
        pointer: info,
        state: pointer_state(x, y, false),
    }));
}

#[test]
fn bindings_respect_work_classes_value_diffing_when_and_unbound_columns() {
    let initial_row = TaskRow {
        id: 1,
        done: false,
        title: "Prepare report",
        due: 100,
        note: "initial note",
    };

    let mut live = LiveTable::<Task>::new();
    let _ = live
        .apply_bundle(Bundle::snapshot(Version(1), make_batch(&[initial_row])))
        .expect("snapshot");

    // Screen description runs ONCE.
    let done_b = Binding::row::<Task, _>(
        TASKS_QUERY,
        1,
        ColumnMask::of(COL_DONE),
        initial_row.done,
        |r| r.done,
    );
    let title_b = Binding::row::<Task, _>(
        TASKS_QUERY,
        1,
        ColumnMask::of(COL_TITLE),
        Arc::<str>::from(initial_row.title),
        |r| Arc::<str>::from(r.title),
    );
    let overdue_b = Binding::row::<Task, _>(
        TASKS_QUERY,
        1,
        ColumnMask::of(COL_DUE),
        initial_row.due,
        |r| r.due,
    )
    .map(is_overdue);
    let hover_b = Binding::frame_state(HOVER_STATE, Arc::<str>::from("idle"), |fs| {
        if fs.get_bool(HOVER_STATE) {
            Arc::from("hovered")
        } else {
            Arc::from("idle")
        }
    });

    let root = UiColumn::new()
        .padding(12.0)
        .child(
            UiRow::new()
                .child(
                    Checkbox::new(done_b)
                        .with_label("Done")
                        .on_toggle(|next| TaskCmd::Toggle(1, next)),
                )
                .child(Label::new(title_b))
                .child(When::new(overdue_b, || Badge::new("Overdue"))),
        )
        .child(Label::new(hover_b));

    let (widget_tree, mut bindings) = build_ui(root);
    let (width, height) = (640, 200);
    let mut host = MasonryHost::new(
        widget_tree,
        HostConfig::new(width, height, load_test_fonts()),
    );
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut buffer = LayerBuffer::new(width, height);
    let mut dirty = DirtyRectTracker::new();
    let mut frame_state = FrameStateStore::new();

    // Initial full draw.
    let (plan, _) = host.redraw_if_needed().expect("initial draw");
    rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut buffer).expect("initial raster");
    assert!(!host.needs_redraw());
    let _ = host.take_signals();

    // 1. Changing column `done` runs ONLY the Checkbox binding (`PaintOnly`, 0 layouts).
    let row_v2 = TaskRow {
        done: true,
        ..initial_row
    };
    let summary = live
        .apply_bundle(delta_update(2, initial_row, row_v2))
        .expect("v2");
    let b0 = bindings.stats();
    let h0 = host.stats();
    let changed = bindings.apply_table_changes(
        TASKS_QUERY,
        &live,
        &summary,
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let bd = bindings.stats().delta_since(b0);
    let hd = host.stats().delta_since(h0);
    assert_eq!(changed, 1);
    assert_eq!(bd.bindings_evaluated, 1);
    assert_eq!(bd.bindings_applied, 1);
    assert_eq!(bd.paint_only_updates, 1);
    assert_eq!(bd.layout_updates, 0);
    assert_eq!(bd.structure_updates, 0);
    assert_eq!(
        hd.layout_passes, 0,
        "PaintOnly checkbox toggle must cause 0 layout passes"
    );
    assert!(host.needs_redraw());
    let rects = dirty.take(width, height);
    let (plan, _) = host.redraw_if_needed().expect("redraw after done");
    let res = rasterize_root_layer(&mut renderer, &plan, 1.0, &rects, &mut buffer).expect("draw");
    assert!(!res.full_redraw);
    assert!(res.rasterized_pixels < u64::from(width * height) / 4);

    // 2. Changing `title` runs ONLY the Label binding (`Layout`).
    let row_v3 = TaskRow {
        title: "Prepare final report",
        ..row_v2
    };
    let summary = live
        .apply_bundle(delta_update(3, row_v2, row_v3))
        .expect("v3");
    let b0 = bindings.stats();
    let h0 = host.stats();
    let changed = bindings.apply_table_changes(
        TASKS_QUERY,
        &live,
        &summary,
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let bd = bindings.stats().delta_since(b0);
    let hd = host.stats().delta_since(h0);
    assert_eq!(changed, 1);
    assert_eq!(bd.bindings_evaluated, 1);
    assert_eq!(bd.bindings_applied, 1);
    assert_eq!(bd.layout_updates, 1);
    assert_eq!(bd.paint_only_updates, 0);
    assert_eq!(hd.layout_passes, 1);
    let rects = dirty.take(width, height);
    let (plan, _) = host.redraw_if_needed().expect("redraw after title");
    rasterize_root_layer(&mut renderer, &plan, 1.0, &rects, &mut buffer).expect("draw");

    // 3. Changing `due` without crossing `is_overdue` skips `When` completely (0 layout, 0 paint).
    let row_v4 = TaskRow { due: 200, ..row_v3 };
    let summary = live
        .apply_bundle(delta_update(4, row_v3, row_v4))
        .expect("v4");
    let b0 = bindings.stats();
    let h0 = host.stats();
    let changed = bindings.apply_table_changes(
        TASKS_QUERY,
        &live,
        &summary,
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let bd = bindings.stats().delta_since(b0);
    let hd = host.stats().delta_since(h0);
    assert_eq!(changed, 0);
    assert_eq!(bd.bindings_evaluated, 1);
    assert_eq!(bd.bindings_skipped_equal, 1);
    assert_eq!(bd.bindings_applied, 0);
    assert_eq!(bd.structure_updates, 0);
    assert_eq!(hd.layout_passes, 0);
    assert!(!host.needs_redraw());
    assert!(host.redraw_if_needed().is_none());
    assert!(dirty.is_empty());

    // 4. Changing `due` across `is_overdue` flips `When` (`Structure`), showing the Badge.
    let row_v5 = TaskRow { due: 10, ..row_v4 };
    let summary = live
        .apply_bundle(delta_update(5, row_v4, row_v5))
        .expect("v5");
    let b0 = bindings.stats();
    let h0 = host.stats();
    let changed = bindings.apply_table_changes(
        TASKS_QUERY,
        &live,
        &summary,
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let bd = bindings.stats().delta_since(b0);
    let hd = host.stats().delta_since(h0);
    assert_eq!(changed, 1);
    assert_eq!(bd.bindings_evaluated, 1);
    assert_eq!(bd.structure_updates, 1);
    assert_eq!(hd.layout_passes, 1);
    assert!(host.needs_redraw());
    let (plan, _) = host.redraw_if_needed().expect("redraw after When show");
    let rects = dirty.take(width, height);
    assert!(!rects.is_empty());
    rasterize_root_layer(&mut renderer, &plan, 1.0, &rects, &mut buffer).expect("draw");

    // 5. Changing an unbound column (`note`) runs 0 bindings and emits 0 RequestRedraw signals.
    let row_v6 = TaskRow {
        note: "completely unbound column edit",
        ..row_v5
    };
    let summary = live
        .apply_bundle(delta_update(6, row_v5, row_v6))
        .expect("v6");
    let b0 = bindings.stats();
    let h0 = host.stats();
    let _ = host.take_signals();
    let changed = bindings.apply_table_changes(
        TASKS_QUERY,
        &live,
        &summary,
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let bd = bindings.stats().delta_since(b0);
    let hd = host.stats().delta_since(h0);
    assert_eq!(changed, 0);
    assert_eq!(bd.bindings_evaluated, 0);
    assert_eq!(bd.bindings_applied, 0);
    assert_eq!(hd.layout_passes, 0);
    assert!(!host.needs_redraw());
    assert!(host.take_signals().is_empty());

    // 6. Frame-state update runs ONLY the frame-state binding without touching any LiveTable.
    let b0 = bindings.stats();
    assert!(frame_state.set(HOVER_STATE, FrameValue::Bool(true)));
    let empty_tables = TableLookup::new();
    let changed = bindings.apply_frame_state_changes(
        &[HOVER_STATE],
        &empty_tables,
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let bd = bindings.stats().delta_since(b0);
    assert_eq!(changed, 1);
    assert_eq!(bd.bindings_evaluated, 1);
    assert_eq!(bd.layout_updates, 1);
    let _ = host.redraw_if_needed();
    dirty.clear();

    // Setting the same frame-state value again does nothing.
    assert!(!frame_state.set(HOVER_STATE, FrameValue::Bool(true)));
}

#[test]
fn checkbox_click_emits_command_only_without_mutating_checked() {
    let initial_row = TaskRow {
        id: 7,
        done: false,
        title: "Verify command-only click",
        due: 100,
        note: "",
    };
    let mut live = LiveTable::<Task>::new();
    let _ = live
        .apply_bundle(Bundle::snapshot(Version(1), make_batch(&[initial_row])))
        .expect("snapshot");

    let done_b = Binding::row::<Task, _>(
        TASKS_QUERY,
        7,
        ColumnMask::of(COL_DONE),
        initial_row.done,
        |r| r.done,
    );
    let root = UiColumn::new().padding(12.0).child(
        Checkbox::new(done_b)
            .with_label("Complete task")
            .on_toggle(|next| TaskCmd::Toggle(7, next)),
    );

    let (widget_tree, mut bindings) = build_ui(root);
    let (width, height) = (400, 120);
    let mut host = MasonryHost::new(
        widget_tree,
        HostConfig::new(width, height, load_test_fonts()),
    );
    host.set_screen_reader_active(true);

    let (_, a11y) = host.redraw_if_needed().expect("initial draw");
    let tree = a11y.expect("AccessKit tree enabled");
    let checkbox_toggled = |tree: &masonry_core::accesskit::TreeUpdate| -> Option<Toggled> {
        tree.nodes
            .iter()
            .find(|(_, node)| node.role() == Role::CheckBox)
            .and_then(|(_, node)| node.toggled())
    };
    assert_eq!(checkbox_toggled(&tree), Some(Toggled::False));

    // Find checkbox center coordinates in window space from Masonry layout geometry.
    let cb_id = host
        .get_widget(host.content_root_id())
        .expect("root")
        .children()[0]
        .id();
    let cb_rect = host
        .widget_window_rect(cb_id)
        .expect("checkbox window rect");
    let cx = (cb_rect.x0 + cb_rect.x1) * 0.5;
    let cy = (cb_rect.y0 + cb_rect.y1) * 0.5;

    let _ = host.take_signals();
    click_at(&mut host, cx, cy);

    let signals = host.take_signals();
    let mut outbox = CommandOutbox::new();
    bindings.dispatch_signals(&signals, &mut outbox);
    assert_eq!(outbox.take_all(), vec![TaskCmd::Toggle(7, true)]);

    // Checkbox MUST remain unchecked until a bundle updates `done`: the incremental a11y update
    // does not emit Toggled::True (in fact the checkbox node is not even dirtied), and a full
    // AccessKit refresh confirms the checkbox is still Toggled::False.
    let (_, a11y_after_click) = host.redraw();
    assert_ne!(
        checkbox_toggled(&a11y_after_click.expect("a11y")),
        Some(Toggled::True),
        "Checkbox must not mutate checked state in click handler"
    );
    host.set_screen_reader_active(false);
    host.set_screen_reader_active(true);
    let (_, a11y_full) = host.redraw();
    assert_eq!(
        checkbox_toggled(&a11y_full.expect("full a11y")),
        Some(Toggled::False),
        "Checkbox must still be unchecked before any bundle arrives"
    );

    // Now apply the bundle flipping `done = true` and confirm Checkbox updates.
    let updated = TaskRow {
        done: true,
        ..initial_row
    };
    let summary = live
        .apply_bundle(delta_update(2, initial_row, updated))
        .expect("v2");
    let frame_state = FrameStateStore::new();
    bindings.apply_table_changes(TASKS_QUERY, &live, &summary, &frame_state, &mut host, None);
    let (_, a11y_after_bundle) = host.redraw_if_needed().expect("redraw after bundle");
    assert_eq!(
        checkbox_toggled(&a11y_after_bundle.expect("a11y")),
        Some(Toggled::True)
    );
}

#[test]
fn external_3d_participates_in_layout_and_paints_zero_cpu_pixels() {
    let root = UiRow::<TaskCmd>::new()
        .padding(10.0)
        .gap(10.0)
        .child(Label::new("Left panel"))
        .child(External3D::new(99, 240.0, 160.0));

    let (widget_tree, bindings) = build_ui(root);
    assert_eq!(bindings.external_3d_widgets().len(), 1);
    let (ext_id, ext_widget_id) = bindings.external_3d_widgets()[0];
    assert_eq!(ext_id, 99);

    let (width, height) = (500, 220);
    let mut host = MasonryHost::new(
        widget_tree,
        HostConfig::new(width, height, load_test_fonts()),
    );
    let (plan, _) = host.redraw_if_needed().expect("initial draw");

    let rect = host
        .widget_window_rect(ext_widget_id)
        .expect("External3D laid out");
    assert_eq!(rect.width().round(), 240.0);
    assert_eq!(rect.height().round(), 160.0);
    assert!(
        rect.x0 > 10.0,
        "External3D should be placed to the right of Label"
    );

    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut buffer = LayerBuffer::new(width, height);
    rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut buffer).expect("rasterize");

    // Every pixel strictly inside External3D must remain untouched background color.
    let bg = [0x1Du8, 0x1D, 0x1D, 0xFF];
    for y in (rect.y0.ceil() as u32 + 1)..(rect.y1.floor() as u32 - 1) {
        for x in (rect.x0.ceil() as u32 + 1)..(rect.x1.floor() as u32 - 1) {
            assert_eq!(
                buffer.pixel(x, y),
                bg,
                "External3D painted unexpected CPU pixel at ({x}, {y})"
            );
        }
    }
}

// ---- Phase C: KeyedList tests ----

fn make_task_rows(range: std::ops::Range<i64>) -> Vec<TaskRow<'static>> {
    range
        .map(|id| TaskRow {
            id,
            done: id % 5 == 0,
            title: if id % 2 == 0 {
                "Even task title"
            } else {
                "Odd task title"
            },
            due: if id % 7 == 0 { 10 } else { 100 },
            note: "unbound",
        })
        .collect()
}

fn delta_many(version: u64, changes: &[(Option<TaskRow<'_>>, Option<TaskRow<'_>>)]) -> Bundle {
    let mut rows = Vec::with_capacity(changes.len() * 2);
    let mut weights = Vec::with_capacity(changes.len() * 2);
    for (old, new) in changes {
        if let Some(o) = old {
            rows.push(*o);
            weights.push(-1i64);
        }
        if let Some(n) = new {
            rows.push(*n);
            weights.push(1i64);
        }
    }
    let batch = make_batch(&rows);
    let exec = ExecBatch::with_weights(batch, Int64Array::from(weights)).expect("weighted");
    Bundle::delta(Version(version), Batch::from(exec))
}

#[test]
fn keyed_list_10k_rows_offscreen_zero_work_recycling_and_anchor_stability() {
    use frt_ui::{KeyedList, KeyedListConfig, RawWidget};

    // Build 10,000 tasks with keys 1_000..11_000 (leaving room to insert 500 rows above).
    let initial_rows = make_task_rows(1_000..11_000);
    let mut live = LiveTable::<Task>::new();
    let snap_summary = live
        .apply_bundle(Bundle::snapshot(Version(1), make_batch(&initial_rows)))
        .expect("10k snapshot");

    let (width, height) = (1920u32, 1080u32);
    let list_height = 1044.0; // 29 rows × 36 px
    let row_height = 36.0;

    let (mut list, list_widget) = KeyedList::<Task, TaskCmd>::new(
        TASKS_QUERY,
        KeyedListConfig::new(row_height, f64::from(width), list_height).with_overscan_screens(1.0),
        |row| {
            row.checkbox(
                ColumnMask::of(COL_DONE),
                |t| t.done,
                Some(Box::new(|key, next| TaskCmd::Toggle(*key, next))),
            );
            row.label(ColumnMask::of(COL_TITLE), |t| Arc::from(t.title));
            row.when_badge(ColumnMask::of(COL_DUE), |t| is_overdue(t.due), "Overdue");
        },
    );

    let root = UiColumn::<TaskCmd>::new()
        .gap(0.0)
        .child(Label::new("Tasks (10,000)"))
        .child(RawWidget(list_widget));
    let (widget_tree, _bindings) = build_ui(root);
    let mut host = MasonryHost::new(
        widget_tree,
        HostConfig::new(width, height, load_test_fonts()),
    );
    let frame_state = FrameStateStore::new();
    let mut dirty = DirtyRectTracker::new();

    // Initial materialize + first draw.
    list.sync_with_table(&live, Some(&snap_summary), &frame_state, &mut host, None);
    let _ = host.redraw_if_needed().expect("initial draw");
    assert!(!host.needs_redraw());
    let _ = host.take_signals();

    // Materialized window should be ~2 screens (at scroll_y = 0: visible 29 + 1 screen below),
    // far smaller than 10,000!
    assert!(
        list.allocated_slot_count() <= 100,
        "expected bounded pool <= 100 slots for 10k rows, got {}",
        list.allocated_slot_count()
    );
    assert_eq!(list.visible_rows_in_viewport().len(), 29);

    // 1. Update 1,000 off-screen rows (keys 5_000..6_000): MUST cause 0 widget edits, 0 layouts,
    // 0 paints, 0 redraws!
    let offscreen_changes: Vec<_> = (5_000..6_000)
        .map(|id| {
            let old = initial_rows[(id - 1_000) as usize];
            let new = TaskRow {
                done: !old.done,
                title: "Edited offscreen",
                ..old
            };
            (Some(old), Some(new))
        })
        .collect();
    let offscreen_sum = live
        .apply_bundle(delta_many(2, &offscreen_changes))
        .expect("offscreen delta");

    let ls0 = list.stats();
    let hs0 = host.stats();
    let touched = list.sync_with_table(
        &live,
        Some(&offscreen_sum),
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let lsd = list.stats().delta_since(ls0);
    let hsd = host.stats().delta_since(hs0);
    assert_eq!(touched, 0);
    assert_eq!(lsd.offscreen_updates_skipped, 1_000);
    assert_eq!(lsd.bindings.bindings_evaluated, 0);
    assert_eq!(lsd.bindings.bindings_applied, 0);
    assert_eq!(hsd.layout_passes, 0);
    assert_eq!(hsd.redraw_calls, 0);
    assert!(!host.needs_redraw());
    assert!(host.redraw_if_needed().is_none());
    assert!(dirty.is_empty());

    // 2. Scroll to row 500 (key 1_500) + fractional offset 12 px, then insert 500 rows ABOVE
    // (keys 0..500): visible keys and their exact pixel offsets MUST NOT JUMP!
    list.scroll_to_px(
        500.0 * row_height + 12.0,
        &live,
        &frame_state,
        &mut host,
        None,
    );
    let _ = host.redraw_if_needed();
    let before_visible = list.visible_rows_in_viewport();
    assert_eq!(before_visible[0], (1_500, -12.0));
    assert_eq!(before_visible[1], (1_501, 24.0));

    let inserted_above: Vec<_> = make_task_rows(0..500)
        .into_iter()
        .map(|r| (None, Some(r)))
        .collect();
    let insert_sum = live
        .apply_bundle(delta_many(3, &inserted_above))
        .expect("insert 500 above");

    let hs0 = host.stats();
    list.sync_with_table(
        &live,
        Some(&insert_sum),
        &frame_state,
        &mut host,
        Some((&mut dirty, width, height)),
    );
    let after_visible = list.visible_rows_in_viewport();
    assert_eq!(
        after_visible, before_visible,
        "inserting 500 rows above the viewport must keep exact visible keys and pixel offsets"
    );
    assert_eq!(
        host.stats().delta_since(hs0).layout_passes,
        0,
        "key-anchored insert above materialized window must not trigger layout"
    );
    assert!(
        !host.needs_redraw(),
        "key-anchored insert above materialized window must not trigger redraw"
    );

    // 3. Delete the anchored row itself (key 1_500): must fall back cleanly to neighbor key 1_501
    // at its exact previous y offset (24 px) without jumping to row 0!
    let row_1500 = initial_rows[500];
    let del_sum = live
        .apply_bundle(delta_many(4, &[(Some(row_1500), None)]))
        .expect("delete anchor");
    list.sync_with_table(&live, Some(&del_sum), &frame_state, &mut host, None);
    let _ = host.redraw_if_needed();
    let after_del = list.visible_rows_in_viewport();
    assert!(
        after_del.iter().any(|(k, _)| *k == 1_501),
        "neighbor key 1_501 must stay visible after anchor deletion, got: {:?}",
        &after_del[..5.min(after_del.len())]
    );

    // 4. Scroll all the way across all 10,500 rows in increments of 100 rows and back:
    // pool size MUST remain small and bounded while recycling thousands of slots!
    let mut pos = 0usize;
    while pos < live.len() {
        list.scroll_to_row(pos, &live, &frame_state, &mut host, None);
        let _ = host.redraw_if_needed();
        pos += 200;
    }
    list.scroll_to_row(
        live.len().saturating_sub(29),
        &live,
        &frame_state,
        &mut host,
        None,
    );
    let _ = host.redraw_if_needed();

    assert!(
        list.allocated_slot_count() <= 110,
        "row widget pool must stay bounded across 10k scroll, got {}",
        list.allocated_slot_count()
    );
    assert!(
        list.stats().slots_recycled > 1_000,
        "expected heavy slot recycling across 10k scroll, got {}",
        list.stats().slots_recycled
    );

    // Clicking a recycled row's checkbox must emit the NEW row's key!
    let visible_bottom = list.visible_rows_in_viewport();
    let (target_key, _) = visible_bottom[0];
    let cb_id = list.row_focusables(&target_key).expect("focusables")[0];
    let cb_rect = host.widget_window_rect(cb_id).expect("cb rect");
    let _ = host.take_signals();
    click_at(
        &mut host,
        (cb_rect.x0 + cb_rect.x1) * 0.5,
        (cb_rect.y0 + cb_rect.y1) * 0.5,
    );
    let signals = host.take_signals();
    let mut outbox = CommandOutbox::new();
    list.dispatch_signals(&signals, &mut outbox);
    let expected_next = !live.get(&target_key).unwrap().done;
    assert_eq!(
        outbox.take_all(),
        vec![TaskCmd::Toggle(target_key, expected_next)]
    );
}

#[test]
fn keyed_list_pins_focused_row_across_5000_row_scroll_and_preserves_cursor() {
    use frt_ui::{KeyedList, KeyedListConfig, RawWidget};
    use masonry::widgets::TextArea;
    use masonry_core::core::{Ime, TextEvent};

    let initial_rows = make_task_rows(0..6_000);
    let mut live = LiveTable::<Task>::new();
    let snap = live
        .apply_bundle(Bundle::snapshot(Version(1), make_batch(&initial_rows)))
        .expect("6k snapshot");

    let (width, height) = (800u32, 400u32);
    let row_height = 40.0;
    let (mut list, list_widget) = KeyedList::<Task, TaskCmd>::new(
        TASKS_QUERY,
        KeyedListConfig::new(row_height, f64::from(width), f64::from(height))
            .with_overscan_screens(0.5),
        |row| {
            row.text_input(
                ColumnMask::of(COL_TITLE),
                |t| Arc::from(t.title),
                None,
                None,
                None,
            );
        },
    );

    let root = UiColumn::<TaskCmd>::new()
        .gap(0.0)
        .child(RawWidget(list_widget));
    let (widget_tree, _) = build_ui(root);
    let mut host = MasonryHost::new(
        widget_tree,
        HostConfig::new(width, height, load_test_fonts()),
    );
    let frame_state = FrameStateStore::new();

    list.sync_with_table(&live, Some(&snap), &frame_state, &mut host, None);
    let _ = host.redraw_if_needed();

    // Focus row 10's TextArea, edit text and place caret at byte 6.
    let target_key = 10i64;
    let orig_row_widget = list
        .row_widget_id(&target_key)
        .expect("row 10 materialized");
    let area_id = list.row_focusables(&target_key).expect("row 10 focusables")[0];
    assert!(host.focus_on(Some(area_id)));
    host.edit_widget(area_id, |mut w| {
        let mut area = w.downcast::<TextArea<true>>();
        TextArea::reset_text(&mut area, "hello world");
        TextArea::select_byte_range(&mut area, 6, 6);
    });
    let _ = host.redraw_if_needed();
    assert_eq!(host.focused_widget(), Some(area_id));

    // Scroll 5,000 rows away! Row 10 MUST stay pinned (not recycled) and keep focus.
    list.scroll_to_row(5_000, &live, &frame_state, &mut host, None);
    let _ = host.redraw_if_needed();

    assert_eq!(
        host.focused_widget(),
        Some(area_id),
        "focused row must retain focus when scrolled 5,000 rows away"
    );
    assert_eq!(
        list.row_widget_id(&target_key),
        Some(orig_row_widget),
        "focused row widget must remain pinned to key 10"
    );
    assert!(
        list.stats().pinned_focus_saves >= 1,
        "expected pinned_focus_saves >= 1"
    );
    assert!(
        !list
            .visible_rows_in_viewport()
            .iter()
            .any(|(k, _)| *k == target_key),
        "pinned off-screen row must not report as visible in viewport"
    );

    // Scroll all the way back to row 0: row 10 returns with the EXACT same WidgetId, focus,
    // text, and caret at byte 6!
    list.scroll_to_row(0, &live, &frame_state, &mut host, None);
    let _ = host.redraw_if_needed();

    assert_eq!(list.row_widget_id(&target_key), Some(orig_row_widget));
    assert_eq!(host.focused_widget(), Some(area_id));

    // Commit text via IME at the preserved caret position (byte 6 -> "hello !world").
    host.handle_text_event(TextEvent::Ime(Ime::Commit("!".to_string())));
    let text_after = host
        .get_widget(area_id)
        .expect("area exists")
        .downcast::<TextArea<true>>()
        .expect("TextArea")
        .text()
        .to_string();
    assert_eq!(
        text_after, "hello !world",
        "preserved cursor must insert right at byte 6 after round-trip scroll"
    );
}
