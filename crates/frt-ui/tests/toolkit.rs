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
    Badge, Binding, Button, Checkbox, Column as UiColumn, CommandOutbox, CpuLayerRenderer,
    DirtyRectTracker, Element, External3D, FrameStateId, FrameStateStore, FrameValue, HostConfig,
    Label, LayerBuffer, LiveQueryId, MasonryHost, Row as UiRow, TableLookup, TextInput, When,
    build_ui, rasterize_root_layer,
};
use masonry::theme::BACKGROUND_COLOR;
use masonry_core::accesskit::{Role, Toggled};
use masonry_core::core::keyboard::{Code, Key, KeyboardEvent, NamedKey};
use masonry_core::core::{PointerEvent, TextEvent};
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

/// Everything that the host shows now.
fn full_picture(host: &mut MasonryHost, width: u32, height: u32) -> Vec<u8> {
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut buffer = LayerBuffer::new(width, height);
    let (plan, _) = host.redraw_if_needed().expect("something to draw");
    rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut buffer).expect("a picture");
    buffer.pixels().to_vec()
}

/// The first font has no Japanese letters, and the second one has them.
#[test]
fn letters_that_the_first_font_lacks_come_from_the_others() {
    let read = |path: &str| std::fs::read(path).expect("a font for this test");
    let first = || read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let second = || read("/usr/share/fonts/opentype/unifont/unifont_jp.otf");
    let picture = |text: &str, fonts: Vec<Vec<u8>>, later: Option<Vec<u8>>| {
        let (root, _) = build_ui::<(), _>(Label::new(text));
        let mut host = MasonryHost::new(root, HostConfig::new(200, 50, fonts));
        if let Some(font) = later {
            host.register_font(font.into());
        }
        full_picture(&mut host, 200, 50)
    };
    for text in ["日本", "a 日本 b"] {
        let boxes = picture(text, vec![first()], None);
        let letters = picture(text, vec![first(), second()], None);
        assert!(boxes != letters, "{text}: the second font is not used");
        assert!(letters == picture(text, vec![first()], Some(second())));
    }
    // What the first one has stays as it was.
    let latin = picture("abc", vec![first()], None);
    assert!(latin == picture("abc", vec![first(), second()], None));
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

    // Initial materialize + first draw.
    list.sync_with_table(&live, Some(&snap_summary), &frame_state, &mut host);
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
    let touched = list.sync_with_table(&live, Some(&offscreen_sum), &frame_state, &mut host);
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

    // 2. Scroll to row 500 (key 1_500) + fractional offset 12 px, then insert 500 rows ABOVE
    // (keys 0..500): visible keys and their exact pixel offsets MUST NOT JUMP!
    list.scroll_to_px(500.0 * row_height + 12.0, &live, &frame_state, &mut host);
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
    list.sync_with_table(&live, Some(&insert_sum), &frame_state, &mut host);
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
    list.sync_with_table(&live, Some(&del_sum), &frame_state, &mut host);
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
        list.scroll_to_row(pos, &live, &frame_state, &mut host);
        let _ = host.redraw_if_needed();
        pos += 200;
    }
    list.scroll_to_row(
        live.len().saturating_sub(29),
        &live,
        &frame_state,
        &mut host,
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

    list.sync_with_table(&live, Some(&snap), &frame_state, &mut host);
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
    list.scroll_to_row(5_000, &live, &frame_state, &mut host);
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
    list.scroll_to_row(0, &live, &frame_state, &mut host);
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

// ---- Phase D: FrameDriver tests ----

#[derive(Debug)]
enum TaskCount {}

const COUNT_QUERY: LiveQueryId = LiveQueryId(2);

impl Row for TaskCount {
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

fn count_batch(total: i64) -> RecordBatch {
    let schema = Arc::new(Schema::new(vec![Field::new(
        "total",
        DataType::Int64.to_arrow_type(),
        false,
    )]));
    RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![total]))]).expect("count")
}

fn count_delta(version: u64, old_total: i64, new_total: i64) -> Bundle {
    let schema = Arc::new(Schema::new(vec![Field::new(
        "total",
        DataType::Int64.to_arrow_type(),
        false,
    )]));
    let batch = RecordBatch::try_new(
        schema,
        vec![Arc::new(Int64Array::from(vec![old_total, new_total]))],
    )
    .expect("count delta");
    let exec = ExecBatch::with_weights(batch, Int64Array::from(vec![-1, 1])).expect("weighted");
    Bundle::delta(Version(version), Batch::from(exec))
}

fn build_task_and_count_driver(
    width: u32,
    height: u32,
) -> (frt_ui::FrameDriver<TaskCmd>, masonry_core::core::WidgetId) {
    use frt_ui::{FrameDriver, KeyedList, KeyedListConfig, RawWidget};
    use masonry::widgets::Label as MasonryLabel;

    let count_binding = Binding::query::<TaskCount, _>(
        COUNT_QUERY,
        ColumnMask::of(0),
        Arc::<str>::from("0"),
        |table| Arc::from(table.at(0).unwrap_or(0).to_string()),
    );

    let row_height = 36.0;
    let list_height = f64::from(height) - 36.0;
    let (list, list_widget) = KeyedList::<Task, TaskCmd>::new(
        TASKS_QUERY,
        KeyedListConfig::new(row_height, f64::from(width), list_height).with_overscan_screens(1.0),
        |row| {
            row.checkbox(
                ColumnMask::of(COL_DONE),
                |t| t.done,
                Some(Box::new(|key, next| TaskCmd::Toggle(*key, next))),
            );
            row.label(ColumnMask::of(COL_TITLE), |t| Arc::from(t.title));
        },
    );

    let root = UiColumn::<TaskCmd>::new()
        .gap(0.0)
        .child(Label::new(count_binding))
        .child(RawWidget(list_widget));
    let (widget_tree, bindings) = build_ui(root);
    let host = MasonryHost::new(
        widget_tree,
        HostConfig::new(width, height, load_test_fonts()),
    );
    let count_label_id = host
        .get_widget(host.content_root_id())
        .expect("root")
        .children()[0]
        .id();
    assert!(
        host.get_widget(count_label_id)
            .unwrap()
            .downcast::<MasonryLabel>()
            .is_some()
    );

    let mut driver = FrameDriver::new(
        host,
        bindings,
        CpuLayerRenderer::new(Some(BACKGROUND_COLOR)),
    );
    driver.register_table::<TaskCount>(COUNT_QUERY);
    driver.register_list::<Task>(list);
    (driver, count_label_id)
}

#[test]
fn frame_driver_500_commit_burst_coalesces_to_one_take_and_one_frame() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart};

    let (mut driver, count_label_id) = build_task_and_count_driver(800, 400);
    let mut source = CoalescingFrameSource::new();

    // Initial snapshot with 20 tasks.
    let mut current: Vec<TaskRow<'static>> = make_task_rows(0..20);
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_batch(&current)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), count_batch(current.len() as i64)),
            },
        ],
    );
    driver.notify_changed();
    let frame1 = driver
        .on_frame(1, 16_000_000, &mut source)
        .expect("frame 1")
        .expect("initial commit");
    assert_eq!(frame1.version, Some(Version(1)));

    // Inject 500 commits between two on_frame calls!
    let s0 = driver.stats();
    let h0 = driver.host().stats();
    for i in 0..500u64 {
        let ver = 2 + i;
        let old_count = current.len() as i64;
        let new_row = TaskRow {
            id: 20 + i as i64,
            done: i % 2 == 0,
            title: "Burst task",
            due: 100,
            note: "",
        };
        current.push(new_row);
        let new_count = current.len() as i64;
        source.push_commit(
            Version(ver),
            vec![
                GroupBundlePart {
                    query_id: TASKS_QUERY,
                    bundle: delta_many(ver, &[(None, Some(new_row))]),
                },
                GroupBundlePart {
                    query_id: COUNT_QUERY,
                    bundle: count_delta(ver, old_count, new_count),
                },
            ],
        );
        // Even if store notified once (or many times), nothing runs until on_frame.
        if i == 0 {
            driver.notify_changed();
        }
    }

    // Before on_frame: 0 takes, 0 layouts, 0 redraws.
    assert_eq!(driver.stats().delta_since(s0).take_calls, 0);
    assert_eq!(driver.host().stats().delta_since(h0).redraw_calls, 0);
    assert_eq!(driver.displayed_version(), Some(Version(1)));

    // Exactly ONE on_frame -> 1 Take, 1 bundle apply, 1 frame commit showing Version(501).
    let frame2 = driver
        .on_frame(2, 32_000_000, &mut source)
        .expect("frame 2")
        .expect("coalesced burst commit");
    let sd = driver.stats().delta_since(s0);
    assert_eq!(sd.take_calls, 1, "500 commits must coalesce into 1 Take");
    assert_eq!(sd.bundles_applied, 1, "500 commits must apply as 1 bundle");
    assert_eq!(sd.frames_committed, 1, "500 commits must commit <= 1 frame");
    assert_eq!(frame2.version, Some(Version(501)));

    // Verify list and count label agree on 520!
    assert_eq!(driver.table::<Task>(TASKS_QUERY).unwrap().len(), 520);
    let label_text = driver
        .host()
        .get_widget(count_label_id)
        .unwrap()
        .downcast::<masonry::widgets::Label>()
        .unwrap()
        .text()
        .to_string();
    assert_eq!(label_text, "520");
}

#[test]
fn frame_driver_list_and_counter_agree_across_1000_random_mutations_and_reject_mismatched_version()
{
    use std::collections::BTreeMap;

    use frt_ui::{CoalescingFrameSource, FrameError, GroupBundle, GroupBundlePart};

    let (mut driver, count_label_id) = build_task_and_count_driver(800, 400);
    let mut source = CoalescingFrameSource::new();
    let mut model: BTreeMap<i64, TaskRow<'static>> = BTreeMap::new();
    for r in make_task_rows(0..40) {
        model.insert(r.id, r);
    }

    let snap_rows: Vec<_> = model.values().copied().collect();
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_batch(&snap_rows)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), count_batch(model.len() as i64)),
            },
        ],
    );
    driver.notify_changed();
    let _ = driver.on_frame(1, 0, &mut source).expect("snap");

    // Deterministic SplitMix64 PRNG.
    let mut rng = 0xfeed_face_cafe_beefu64;
    let mut next_rand = || {
        rng = rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };

    let mut next_id = 40i64;
    let mut version = 1u64;
    for frame in 2..=1_001u64 {
        let mut ops = Vec::new();
        let old_count = model.len() as i64;
        let choice = next_rand() % 3;
        match choice {
            0 => {
                // Insert
                let row = TaskRow {
                    id: next_id,
                    done: next_rand() % 2 == 0,
                    title: "Inserted",
                    due: 100,
                    note: "",
                };
                next_id += 1;
                model.insert(row.id, row);
                ops.push((None, Some(row)));
            }
            1 if !model.is_empty() => {
                // Delete
                let pick_idx = (next_rand() as usize) % model.len();
                let key = *model.keys().nth(pick_idx).unwrap();
                let old = model.remove(&key).unwrap();
                ops.push((Some(old), None));
            }
            _ if !model.is_empty() => {
                // Update
                let pick_idx = (next_rand() as usize) % model.len();
                let key = *model.keys().nth(pick_idx).unwrap();
                let old = model[&key];
                let new = TaskRow {
                    done: !old.done,
                    ..old
                };
                model.insert(key, new);
                ops.push((Some(old), Some(new)));
            }
            _ => {}
        }
        if ops.is_empty() {
            continue;
        }
        version += 1;
        let new_count = model.len() as i64;
        let mut parts = vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: delta_many(version, &ops),
        }];
        if new_count != old_count {
            parts.push(GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: count_delta(version, old_count, new_count),
            });
        }
        source.push_commit(Version(version), parts);
        driver.notify_changed();
        let _ = driver
            .on_frame(frame, frame * 16_000_000, &mut source)
            .expect("frame");

        // On EVERY single frame, list length and displayed count label MUST agree!
        let list_len = driver.table::<Task>(TASKS_QUERY).unwrap().len();
        let count_val = driver
            .table::<TaskCount>(COUNT_QUERY)
            .unwrap()
            .at(0)
            .unwrap();
        let label_text = driver
            .host()
            .get_widget(count_label_id)
            .unwrap()
            .downcast::<masonry::widgets::Label>()
            .unwrap()
            .text()
            .to_string();
        assert_eq!(list_len, model.len());
        assert_eq!(count_val as usize, list_len);
        assert_eq!(label_text, list_len.to_string());
    }

    // Mismatched versions inside one GroupBundle MUST be rejected (rule 1: 1 version/frame).
    struct BadSource(Option<GroupBundle>);
    impl frt_ui::FrameSource for BadSource {
        fn ask(&mut self, _released: &[frt_app::BatchId]) -> bool {
            self.0.is_some()
        }

        fn take(
            &mut self,
            _released: &[frt_app::BatchId],
            _deadline: std::time::Duration,
        ) -> frt_ui::TakeOutcome {
            match self.0.take() {
                Some(b) => frt_ui::TakeOutcome::Ready(b),
                None => frt_ui::TakeOutcome::NoChanges,
            }
        }
    }
    let old_count = model.len() as i64;
    let mut bad = BadSource(Some(GroupBundle {
        version: Version(version + 1),
        parts: vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: delta_many(version + 1, &[]),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: count_delta(version + 2, old_count, old_count + 1),
            },
        ],
    }));
    driver.notify_changed();
    let err = driver
        .on_frame(2_000, 0, &mut bad)
        .expect_err("mixed-version bundle must be refused");
    assert!(matches!(err, FrameError::MismatchedVersion { .. }));
}

#[test]
fn frame_driver_2ms_budget_lets_input_proceed_and_applies_bundle_next_frame() {
    use std::time::Duration;

    use frt_ui::{CoalescingFrameSource, GroupBundlePart};

    let (mut driver, _) = build_task_and_count_driver(800, 400);
    let mut source = CoalescingFrameSource::new();

    let rows = make_task_rows(0..10);
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_batch(&rows)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), count_batch(10)),
            },
        ],
    );
    driver.notify_changed();
    let _ = driver.on_frame(1, 0, &mut source).expect("initial");

    // Simulate a slow store (> 2 ms budget).
    source.set_simulated_delay(Duration::from_millis(5));
    let new_row = TaskRow {
        id: 10,
        done: false,
        title: "Delayed task",
        due: 100,
        note: "",
    };
    source.push_commit(
        Version(2),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: delta_many(2, &[(None, Some(new_row))]),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: count_delta(2, 10, 11),
            },
        ],
    );
    driver.notify_changed();

    // User input (clicking row 0's checkbox) still runs immediately on frame 2 without waiting!
    let cb_id = driver
        .list::<Task>(TASKS_QUERY)
        .unwrap()
        .row_focusables(&0)
        .unwrap()[0];
    let cb_rect = driver.host().widget_window_rect(cb_id).unwrap();
    let cx = (cb_rect.x0 + cb_rect.x1) * 0.5;
    let cy = (cb_rect.y0 + cb_rect.y1) * 0.5;
    let mut outbox = CommandOutbox::new();
    let info = primary_pointer();
    driver.on_pointer_event(
        1,
        PointerEvent::Move(PointerUpdate {
            pointer: info,
            current: pointer_state(cx, cy, false),
            coalesced: Vec::new(),
            predicted: Vec::new(),
        }),
        None,
        &mut outbox,
    );
    driver.on_pointer_event(
        1,
        PointerEvent::Down(PointerButtonEvent {
            button: Some(PointerButton::Primary),
            pointer: info,
            state: pointer_state(cx, cy, true),
        }),
        None,
        &mut outbox,
    );
    driver.on_pointer_event(
        1,
        PointerEvent::Up(PointerButtonEvent {
            button: Some(PointerButton::Primary),
            pointer: info,
            state: pointer_state(cx, cy, false),
        }),
        None,
        &mut outbox,
    );
    assert_eq!(outbox.take_all(), vec![TaskCmd::Toggle(0, false)]);

    // Frame 2 hits the 2 ms budget: skips data, still keeps Version(1).
    let _ = driver
        .on_frame(2, 16_000_000, &mut source)
        .expect("frame 2");
    assert_eq!(driver.stats().bundle_timeouts, 1);
    assert_eq!(driver.displayed_version(), Some(Version(1)));
    assert!(source.has_pending());

    // Store catches up before frame 3: bundle delivers cleanly on frame 3!
    source.set_simulated_delay(Duration::ZERO);
    let f3 = driver
        .on_frame(3, 32_000_000, &mut source)
        .expect("frame 3")
        .expect("delivered on frame 3");
    assert_eq!(f3.version, Some(Version(2)));
    assert_eq!(driver.table::<Task>(TASKS_QUERY).unwrap().len(), 11);
}

#[test]
fn frame_driver_click_tagged_with_displayed_frame_hits_original_row_after_shift() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart, RowKeyId};

    let (mut driver, _) = build_task_and_count_driver(800, 400);
    let mut source = CoalescingFrameSource::new();

    // Frame 1 shows rows 10, 11, 12, ...
    let initial = make_task_rows(10..25);
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_batch(&initial)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), count_batch(initial.len() as i64)),
            },
        ],
    );
    driver.notify_changed();
    let _ = driver.on_frame(1, 0, &mut source).expect("frame 1");

    // Capture the exact checkbox center of row key 10 as displayed on Frame 1!
    let cb10_id = driver
        .list::<Task>(TASKS_QUERY)
        .unwrap()
        .row_focusables(&10)
        .unwrap()[0];
    let cb10_rect_f1 = driver.host().widget_window_rect(cb10_id).unwrap();
    let click_x = (cb10_rect_f1.x0 + cb10_rect_f1.x1) * 0.5;
    let click_y = (cb10_rect_f1.y0 + cb10_rect_f1.y1) * 0.5;

    // Frame 2 inserts 3 new rows (keys 1, 2, 3) at the top while scrolled at y=0, then scrolls to 0
    // so row 1 now occupies row 10's old Frame-1 pixel position while row 10 moved down by 3 rows!
    let inserted = make_task_rows(1..4);
    let ops: Vec<_> = inserted.into_iter().map(|r| (None, Some(r))).collect();
    source.push_commit(
        Version(2),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: delta_many(2, &ops),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: count_delta(2, 15, 18),
            },
        ],
    );
    driver.notify_changed();
    let _ = driver
        .on_frame(2, 16_000_000, &mut source)
        .expect("frame 2");
    // Explicitly scroll to row 0 so row 1 is now physically at row 10's Frame-1 coordinates.
    driver.scroll_list_to_row::<Task>(TASKS_QUERY, 0);
    let _ = driver
        .on_frame(3, 32_000_000, &mut source)
        .expect("frame 3");

    // Sanity check: on Frame 3, (click_x, click_y) is physically over row key 1, NOT row 10!
    let hit_f3 = driver
        .resolve_row_hit(3, masonry_core::kurbo::Point::new(click_x, click_y), None)
        .expect("row at f3");
    assert_eq!(hit_f3.1, RowKeyId::I64(1));

    // Now deliver a click tagged with `displayed_frame = 1` at (click_x, click_y):
    // it MUST remap and toggle row key 10, NOT row key 1!
    let mut outbox = CommandOutbox::new();
    let info = primary_pointer();
    let resolved = driver.on_pointer_event(
        1,
        PointerEvent::Down(PointerButtonEvent {
            button: Some(PointerButton::Primary),
            pointer: info,
            state: pointer_state(click_x, click_y, true),
        }),
        None,
        &mut outbox,
    );
    assert_eq!(resolved, Some((TASKS_QUERY, RowKeyId::I64(10))));
    driver.on_pointer_event(
        1,
        PointerEvent::Up(PointerButtonEvent {
            button: Some(PointerButton::Primary),
            pointer: info,
            state: pointer_state(click_x, click_y, false),
        }),
        None,
        &mut outbox,
    );

    assert_eq!(driver.stats().clicks_remapped, 1);
    let expected_next = !driver
        .table::<Task>(TASKS_QUERY)
        .unwrap()
        .get(&10)
        .unwrap()
        .done;
    assert_eq!(
        outbox.take_all(),
        vec![TaskCmd::Toggle(10, expected_next)],
        "click tagged with Frame 1 must target row 10 even after row 1 moved into its coordinates"
    );
}

#[test]
fn frame_driver_cancelling_changes_and_offscreen_edits_emit_no_frame() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart};

    let (mut driver, _) = build_task_and_count_driver(800, 400);
    let mut source = CoalescingFrameSource::new();

    let rows = make_task_rows(0..500);
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_batch(&rows)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), count_batch(500)),
            },
        ],
    );
    driver.notify_changed();
    let _ = driver.on_frame(1, 0, &mut source).expect("frame 1");

    reserve(&mut driver, &mut source);

    // 1. Two opposite commits that cancel out (toggle done false -> true -> false on row 0).
    let r0 = rows[0];
    let r0_flip = TaskRow {
        done: !r0.done,
        ..r0
    };
    source.push_commit(
        Version(2),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: delta_many(2, &[(Some(r0), Some(r0_flip))]),
        }],
    );
    source.push_commit(
        Version(3),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: delta_many(3, &[(Some(r0_flip), Some(r0))]),
        }],
    );
    driver.notify_changed();

    let h0 = driver.host().stats();
    let out = driver
        .on_frame(2, 16_000_000, &mut source)
        .expect("frame 2");
    assert!(out.is_none(), "cancelling changes must emit no frame");
    let hd = driver.host().stats().delta_since(h0);
    assert_eq!(hd.layout_passes, 0);
    assert_eq!(hd.redraw_calls, 0);
    assert_eq!(hd.rasterized_pixels, 0);

    // 2. Off-screen row edit (row 400) emits no frame.
    let r400 = rows[400];
    let r400_new = TaskRow {
        done: !r400.done,
        ..r400
    };
    source.push_commit(
        Version(4),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: delta_many(4, &[(Some(r400), Some(r400_new))]),
        }],
    );
    driver.notify_changed();
    let h0 = driver.host().stats();
    let out = driver
        .on_frame(3, 32_000_000, &mut source)
        .expect("frame 3");
    assert!(out.is_none(), "off-screen row change must emit no frame");
    let hd = driver.host().stats().delta_since(h0);
    assert_eq!(hd.layout_passes, 0);
    assert_eq!(hd.redraw_calls, 0);
    assert_eq!(hd.rasterized_pixels, 0);
}

#[test]
fn frame_driver_background_prepared_update_commits_atomically() {
    use frt_app::Worker;
    use frt_ui::{CoalescingFrameSource, GroupBundlePart};

    let (driver, count_label_id) = build_task_and_count_driver(800, 400);
    let mut driver = driver.with_worker(Worker::new().expect("worker"));
    let mut source = CoalescingFrameSource::new();

    // Initial snapshot (10 rows).
    let initial = make_task_rows(0..10);
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_batch(&initial)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), count_batch(10)),
            },
        ],
    );
    driver.notify_changed();
    let _ = driver.on_frame(1, 0, &mut source).expect("v1");

    // Large delta (> 1,000 rows -> is_large() == true -> offloaded to Worker!).
    let large_rows = make_task_rows(10..1_210);
    let ops: Vec<_> = large_rows.into_iter().map(|r| (None, Some(r))).collect();
    let large_bundle = delta_many(2, &ops);
    assert!(large_bundle.is_large());
    source.push_commit(
        Version(2),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: large_bundle,
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: count_delta(2, 10, 1_210),
            },
        ],
    );
    driver.notify_changed();

    // Poll frames until the background Worker finishes; on EVERY intermediate frame both tables
    // must still agree on Version(1), and once finished both advance atomically to Version(2)!
    let mut committed_v2 = false;
    for frame in 2..=200u64 {
        let out = driver
            .on_frame(frame, frame * 16_000_000, &mut source)
            .expect("frame");
        let list_len = driver.table::<Task>(TASKS_QUERY).unwrap().len();
        let count_val = driver
            .table::<TaskCount>(COUNT_QUERY)
            .unwrap()
            .at(0)
            .unwrap() as usize;
        let label_text = driver
            .host()
            .get_widget(count_label_id)
            .unwrap()
            .downcast::<masonry::widgets::Label>()
            .unwrap()
            .text()
            .to_string();
        assert_eq!(
            list_len, count_val,
            "list and counter must agree during background prep"
        );
        assert_eq!(label_text, list_len.to_string());
        if out.as_ref().and_then(|o| o.version) == Some(Version(2)) {
            assert_eq!(list_len, 1_210);
            committed_v2 = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        committed_v2,
        "background preparation should commit Version(2)"
    );
    assert_eq!(driver.stats().background_preparations, 1);
}

// ---- Phase E: LayerCommit tests ----

/// The rows that a list draws before anybody sees them come with the frames after the first one.
fn reserve<C: 'static>(
    driver: &mut frt_ui::FrameDriver<C>,
    source: &mut frt_ui::CoalescingFrameSource,
) -> Vec<frt_ui::Layer> {
    let mut layers = Vec::new();
    let mut frames = 0;
    while driver.frame_requested() {
        let frame_no = driver.last_frame_no().unwrap_or(0);
        let more = driver.on_frame(frame_no, 0, source).expect("reserve");
        layers.extend(more.into_iter().flat_map(|it| it.commit.changed));
        frames += 1;
        assert!(frames < 20, "it never ends");
    }
    layers
}

fn rects_overlap(a: masonry_core::kurbo::Rect, b: masonry_core::kurbo::Rect) -> bool {
    let ix0 = a.x0.max(b.x0);
    let iy0 = a.y0.max(b.y0);
    let ix1 = a.x1.min(b.x1);
    let iy1 = a.y1.min(b.y1);
    (ix1 - ix0) > 0.5 && (iy1 - iy0) > 0.5
}

#[test]
fn layer_commit_header_10k_list_external3d_dirty_row_resize_and_a11y() {
    use frt_ui::{
        CoalescingFrameSource, FrameDriver, GroupBundlePart, KeyedList, KeyedListConfig,
        LayerContent, LayerId, RawWidget,
    };
    use masonry_core::core::WindowEvent;

    let (width, height) = (1920u32, 1080u32);
    let row_height = 36.0;

    let count_binding = Binding::query::<TaskCount, _>(
        COUNT_QUERY,
        ColumnMask::of(0),
        Arc::<str>::from("Tasks: 0"),
        |t| Arc::from(format!("Tasks: {}", t.at(0).unwrap_or(0))),
    );

    let (list, list_widget) = KeyedList::<Task, TaskCmd>::new(
        TASKS_QUERY,
        KeyedListConfig::new(row_height, 1200.0, 1044.0).with_overscan_screens(1.0),
        |row| {
            row.checkbox(
                ColumnMask::of(COL_DONE),
                |t| t.done,
                Some(Box::new(|key, next| TaskCmd::Toggle(*key, next))),
            );
            row.label(ColumnMask::of(COL_TITLE), |t| Arc::from(t.title));
        },
    );

    let body = UiRow::<TaskCmd>::new()
        .gap(0.0)
        .cross_axis_alignment(masonry::properties::types::CrossAxisAlignment::Stretch)
        .flex_child(RawWidget(list_widget), 2.0)
        .flex_child(External3D::new(77, 720.0, 1044.0), 1.0);

    let root = UiColumn::<TaskCmd>::new()
        .gap(0.0)
        .cross_axis_alignment(masonry::properties::types::CrossAxisAlignment::Stretch)
        .child(Label::new(count_binding))
        .flex_child(body, 1.0);

    let (widget_tree, bindings) = build_ui(root);
    let host = MasonryHost::new(
        widget_tree,
        HostConfig::new(width, height, load_test_fonts()),
    );
    let mut driver = FrameDriver::new(
        host,
        bindings,
        CpuLayerRenderer::new(Some(BACKGROUND_COLOR)),
    );
    driver.register_table::<TaskCount>(COUNT_QUERY);
    driver.register_list::<Task>(list);

    // Load 10,000 rows + companion count.
    let rows = make_task_rows(0..10_000);
    let mut source = CoalescingFrameSource::new();
    source.push_commit(
        Version(1),
        vec![
            GroupBundlePart {
                query_id: TASKS_QUERY,
                bundle: Bundle::snapshot(Version(1), make_batch(&rows)),
            },
            GroupBundlePart {
                query_id: COUNT_QUERY,
                bundle: Bundle::snapshot(Version(1), count_batch(10_000)),
            },
        ],
    );
    driver.notify_changed();

    // Frame 1: emits chrome header + 10k scrollable list layer + External3D Image layer.
    let f1 = driver
        .on_frame(1, 0, &mut source)
        .expect("f1")
        .expect("initial LayerCommit");
    assert!(
        f1.commit.a11y.is_none(),
        "AccessKit must remain None when screen reader is inactive"
    );
    assert_eq!(driver.host().stats().accessibility_passes, 0);
    let of_pane = f1.commit.changed.iter().filter(|it| it.parent.is_none());
    assert_eq!(
        of_pane.count(),
        3,
        "expected chrome, a list and External3D, got {:?}",
        f1.commit.changed
    );

    let chrome = f1
        .commit
        .changed
        .iter()
        .find(|l| l.id == LayerId::CHROME)
        .expect("chrome layer");
    let list_layer = f1
        .commit
        .changed
        .iter()
        .find(|l| l.scroll.is_some())
        .expect("scrollable list layer");
    let ext_layer = f1
        .commit
        .changed
        .iter()
        .find(|l| matches!(l.content, LayerContent::Image { external_id: 77 }))
        .expect("External3D layer");

    // Verify exact pairwise non-overlapping window coordinates!
    assert!(!rects_overlap(chrome.position, list_layer.position));
    assert!(!rects_overlap(chrome.position, ext_layer.position));
    assert!(!rects_overlap(list_layer.position, ext_layer.position));

    // The list is one layer that the user moves, with its rows in pages within it.
    let scroll = list_layer.scroll.expect("scroll");
    assert_eq!((scroll.length, scroll.offset), (10_000.0 * row_height, 0.0));
    let list_id = list_layer.id;
    let mut end = 0.0;
    for page in f1
        .commit
        .changed
        .iter()
        .filter(|layer| layer.parent == Some(list_id))
    {
        assert!(page.position.y0 <= end, "a gap at {end}");
        end = page.position.y1;
    }
    assert!(
        end >= list_layer.position.height(),
        "rows are missing after {end}"
    );
    // The reserve comes later, and then nothing more.
    for page in reserve(&mut driver, &mut source) {
        end = end.max(page.position.y1);
    }
    assert!(end >= 2.0 * list_layer.position.height(), "{end}");

    let ext_rect_1080p = ext_layer.position;

    // Frame 2: toggle ONE visible checkbox (row 5). Must emit LayerCommit with ONLY the list
    // layer and a single row-sized changed_area rect!
    let r5_old = rows[5];
    let r5_new = TaskRow {
        done: !r5_old.done,
        ..r5_old
    };
    source.push_commit(
        Version(2),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: delta_many(2, &[(Some(r5_old), Some(r5_new))]),
        }],
    );
    driver.notify_changed();

    let h0 = driver.host().stats();
    let ls0 = driver.list::<Task>(TASKS_QUERY).unwrap().stats();
    let f2 = driver
        .on_frame(2, 16_000_000, &mut source)
        .expect("f2")
        .expect("single-row commit");
    let lsd = driver
        .list::<Task>(TASKS_QUERY)
        .unwrap()
        .stats()
        .delta_since(ls0);
    assert_eq!(
        lsd.bindings.bindings_evaluated, 1,
        "toggling done on one visible row must evaluate ONLY the done binding (not title)"
    );
    assert_eq!(driver.host().stats().delta_since(h0).layout_passes, 0);
    assert!(f2.commit.a11y.is_none());
    assert_eq!(
        f2.commit.changed.len(),
        1,
        "toggling one visible checkbox must emit ONLY the list layer, got {:?}",
        f2.commit.changed
    );
    assert_eq!(f2.commit.changed[0].parent, Some(list_id));
    let LayerContent::Pixels { changed_areas, .. } = &f2.commit.changed[0].content else {
        panic!("expected Pixels list layer");
    };
    assert_eq!(
        changed_areas.len(),
        1,
        "expected a single row-sized changed_area, got {changed_areas:?}"
    );
    assert!(
        changed_areas[0].height() <= row_height + 4.0,
        "changed_area height should be 1 row (~{row_height} px), got {:?}",
        changed_areas[0]
    );

    // Frame 3: resize pane from 1920×1080 to 1280×720 -> External3D rect updates automatically!
    driver.on_window_event(WindowEvent::Resize(PhysicalSize::new(1280, 720)));
    let f3 = driver
        .on_frame(3, 32_000_000, &mut source)
        .expect("f3")
        .expect("resize commit");
    let ext_after_resize = f3
        .commit
        .changed
        .iter()
        .find(|l| matches!(l.content, LayerContent::Image { external_id: 77 }))
        .expect("External3D layer must update on resize");
    assert_ne!(ext_after_resize.position, ext_rect_1080p);
    assert!(ext_after_resize.position.x1 <= 1280.5);
    assert!(ext_after_resize.position.y1 <= 720.5);

    // Frame 4: enable screen-reader mode -> `a11y` becomes Some(TreeUpdate) reflecting every
    // visible row's label and checkbox state!
    driver.host_mut().set_screen_reader_active(true);
    let f4 = driver
        .on_frame(4, 48_000_000, &mut source)
        .expect("f4")
        .expect("a11y commit");
    let tree = f4
        .commit
        .a11y
        .expect("AccessKit tree must be emitted when screen reader is active");
    let visible_count = driver
        .list::<Task>(TASKS_QUERY)
        .unwrap()
        .visible_rows_in_viewport()
        .len();
    let checkbox_nodes: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == Role::CheckBox)
        .collect();
    let label_nodes: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == Role::Label)
        .collect();
    assert!(
        checkbox_nodes.len() >= visible_count,
        "expected >= {visible_count} checkbox a11y nodes, got {}",
        checkbox_nodes.len()
    );
    assert!(
        label_nodes.len() >= visible_count,
        "expected >= {visible_count} label a11y nodes, got {}",
        label_nodes.len()
    );
    assert!(
        checkbox_nodes
            .iter()
            .all(|(_, n)| matches!(n.toggled(), Some(Toggled::True | Toggled::False)))
    );

    // Frame 5: disable screen-reader mode -> a11y goes back to None!
    driver.host_mut().set_screen_reader_active(false);
    let r6_old = rows[6];
    let r6_new = TaskRow {
        done: !r6_old.done,
        ..r6_old
    };
    source.push_commit(
        Version(3),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: delta_many(3, &[(Some(r6_old), Some(r6_new))]),
        }],
    );
    driver.notify_changed();
    let f5 = driver
        .on_frame(5, 64_000_000, &mut source)
        .expect("f5")
        .expect("row 6 commit");
    assert!(f5.commit.a11y.is_none());
}

#[test]
fn layer_commit_overlay_subwindows_appear_in_order_and_report_removal() {
    use frt_ui::{CoalescingFrameSource, LayerContent};
    use masonry::widgets::Label as MasonryLabel;
    use masonry_core::core::{NewWidget, SubwindowId};
    use masonry_core::kurbo::Point;

    let (mut driver, _) = build_task_and_count_driver(640, 400);
    let mut source = CoalescingFrameSource::new();
    let f1 = driver
        .on_frame(1, 0, &mut source)
        .expect("f1")
        .expect("init");
    assert!(f1.commit.removed.is_empty());

    // Add a popup/tooltip overlay subwindow.
    let sub_id = SubwindowId::next();
    driver.host_mut().add_subwindow(
        sub_id,
        NewWidget::new(MasonryLabel::new("Tooltip overlay")),
        Point::new(80.0, 60.0),
    );
    let f2 = driver
        .on_frame(2, 16_000_000, &mut source)
        .expect("f2")
        .expect("overlay added");
    let overlay = f2
        .commit
        .changed
        .iter()
        .find(|l| l.order >= 100)
        .expect("overlay Pixels layer");
    assert!(matches!(overlay.content, LayerContent::Pixels { .. }));
    let overlay_layer_id = overlay.id;

    // Remove the overlay subwindow -> its LayerId must appear in `removed`!
    driver.host_mut().close_overlay(sub_id);
    let f3 = driver
        .on_frame(3, 32_000_000, &mut source)
        .expect("f3")
        .expect("overlay removed");
    assert!(
        f3.commit.removed.contains(&overlay_layer_id),
        "removed overlay layer {:?} must appear in LayerCommit.removed ({:?})",
        overlay_layer_id,
        f3.commit.removed
    );
}

#[test]
fn a_click_on_a_menu_never_reaches_the_row_behind_it() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart};
    use masonry::widgets::Label as MasonryLabel;
    use masonry_core::core::{NewWidget, SubwindowId};
    use masonry_core::kurbo::Point;

    let (mut driver, _) = build_task_and_count_driver(640, 400);
    let mut source = CoalescingFrameSource::new();
    let snapshot = Bundle::snapshot(Version(1), make_batch(&make_task_rows(0..8)));
    source.push_commit(
        Version(1),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: snapshot,
        }],
    );
    driver.notify_changed();
    driver.on_frame(1, 0, &mut source).unwrap();
    let list = driver.list::<Task>(TASKS_QUERY).unwrap();
    let toggle = list.row_focusables(&0).unwrap()[0];
    let at = driver.host().widget_window_rect(toggle).unwrap().center();
    let mut outbox = CommandOutbox::new();
    let click = |driver: &mut frt_ui::FrameDriver<TaskCmd>, outbox: &mut _| {
        let button = |buttons| PointerButtonEvent {
            button: Some(PointerButton::Primary),
            pointer: primary_pointer(),
            state: pointer_state(at.x, at.y, buttons),
        };
        let events = [
            PointerEvent::Down(button(true)),
            PointerEvent::Up(button(false)),
        ];
        events.map(|event| driver.on_pointer_event(1, event, None, outbox).is_some())
    };

    let menu = SubwindowId::next();
    let root = NewWidget::new(MasonryLabel::new("A line of a menu"));
    let corner = Point::new(at.x - 5.0, at.y - 5.0);
    driver.host_mut().add_subwindow(menu, root, corner);
    assert_eq!(click(&mut driver, &mut outbox), [false, false]);
    assert_eq!(outbox.take_all(), vec![]);

    driver.host_mut().close_overlay(menu);
    assert_eq!(click(&mut driver, &mut outbox), [true, true]);
    assert_eq!(outbox.take_all().len(), 1);
}

/// A driver without data, and with one frame drawn.
fn driver_of<C: 'static>(root: impl Element<C>, width: u32, height: u32) -> frt_ui::FrameDriver<C> {
    let (tree, bindings) = build_ui(root);
    let host = MasonryHost::new(tree, HostConfig::new(width, height, load_test_fonts()));
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = frt_ui::FrameDriver::new(host, bindings, renderer);
    next_frame(&mut driver, 1);
    driver
}

fn next_frame<C: 'static>(driver: &mut frt_ui::FrameDriver<C>, number: u64) {
    let mut source = frt_ui::CoalescingFrameSource::new();
    driver.on_frame(number, 0, &mut source).expect("a frame");
}

/// What the frames have drawn so far is the same as everything drawn at once.
#[track_caller]
fn expect_full_picture<C: 'static>(driver: &mut frt_ui::FrameDriver<C>, what: &str) {
    let so_far = driver.buffer().pixels().to_vec();
    let (width, height) = (driver.buffer().width(), driver.buffer().height());
    let (plan, _) = driver.host_mut().redraw();
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut buffer = LayerBuffer::new(width, height);
    rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut buffer).expect("a picture");
    let differs = |(at, (a, b)): (usize, (&[u8], &[u8]))| (a != b).then_some(at);
    let pixels = so_far.chunks(4).zip(buffer.pixels().chunks(4));
    let wrong: Vec<_> = pixels.enumerate().filter_map(differs).collect();
    let first = wrong
        .first()
        .map(|at| (at % width as usize, at / width as usize));
    assert!(
        wrong.is_empty(),
        "{what}: {} wrong, first {first:?}",
        wrong.len()
    );
}

#[test]
fn elements_that_a_value_pushes_away_are_drawn_again() {
    let (text, seen) = (FrameStateId(1), FrameStateId(2));
    let title = Binding::frame_state(text, Arc::<str>::from("ab"), move |state| {
        Arc::from(state.get_str(text).unwrap_or("ab"))
    });
    let is_there = Binding::frame_state(seen, true, move |state| state.get_bool(seen));
    let row = UiRow::<()>::new()
        .child(When::new(is_there, || Badge::new("first")))
        .child(Label::new(title))
        .child(Badge::new("right"));
    let root = UiColumn::new().child(row).child(Badge::new("below"));
    let mut driver = driver_of(root, 400, 100);
    let mut number = 1;
    let mut set = |id, value: FrameValue, what: &str| {
        number += 1;
        driver.set_frame_state(id, value);
        next_frame(&mut driver, number);
        expect_full_picture(&mut driver, what);
    };
    set(
        text,
        FrameValue::Text("a much longer title".into()),
        "longer",
    );
    set(text, FrameValue::Text("a".into()), "shorter");
    set(seen, FrameValue::Bool(false), "gone");
    set(seen, FrameValue::Bool(true), "back");
}

#[test]
fn the_old_focus_and_the_old_hover_disappear() {
    let root = UiColumn::<()>::new()
        .child(TextInput::new("one"))
        .child(TextInput::new("two"))
        .child(Checkbox::new(false).with_label("three"))
        .child(Checkbox::new(false).with_label("four"))
        .child(Button::new("five"));
    let mut driver = driver_of(root, 300, 260);
    let mut outbox = CommandOutbox::new();
    let tab = || {
        let key = Key::Named(NamedKey::Tab);
        TextEvent::Keyboard(KeyboardEvent {
            key,
            code: Code::Tab,
            ..KeyboardEvent::default()
        })
    };
    for number in 2..12 {
        driver.on_text_event(tab(), &mut outbox);
        next_frame(&mut driver, number);
        expect_full_picture(&mut driver, &format!("tab {number}"));
    }
    for (number, y) in (12..).zip((0..260).step_by(13)) {
        let current = pointer_state(12.0, f64::from(y), false);
        let to = PointerUpdate {
            pointer: primary_pointer(),
            current,
            coalesced: Vec::new(),
            predicted: Vec::new(),
        };
        driver.on_pointer_event(number - 1, PointerEvent::Move(to), None, &mut outbox);
        next_frame(&mut driver, number);
        expect_full_picture(&mut driver, &format!("pointer at {y}"));
    }
}

struct NewBuffers(u64);

impl frt_ui::BufferSource for NewBuffers {
    fn add(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(frt_ui::RgbaBufferId, LayerBuffer), frt_ui::RenderError> {
        self.0 += 1;
        let buffer = LayerBuffer::new(width, height);
        Ok((frt_ui::RgbaBufferId(self.0), buffer))
    }

    fn remove(&mut self, _: frt_ui::RgbaBufferId) {}
}

#[test]
fn the_old_focus_in_a_row_disappears() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart};

    // All pictures of the window after the focus went over a few rows.
    let pictures = |all_at_once: bool| {
        let (mut driver, _) = build_task_and_count_driver(400, 216);
        let mut source = CoalescingFrameSource::new();
        let bundle = Bundle::snapshot(Version(1), make_batch(&make_task_rows(0..5)));
        let query_id = TASKS_QUERY;
        source.push_commit(Version(1), vec![GroupBundlePart { query_id, bundle }]);
        driver.notify_changed();
        let mut frame = 0;
        let mut draw = |driver: &mut frt_ui::FrameDriver<TaskCmd>| {
            loop {
                frame += 1;
                driver.on_frame(frame, 0, &mut source).expect("a frame");
                if !driver.frame_requested() {
                    break;
                }
            }
        };
        draw(&mut driver);
        for _ in 0..3 {
            let event = TextEvent::Keyboard(KeyboardEvent {
                key: Key::Named(NamedKey::Tab),
                code: Code::Tab,
                ..KeyboardEvent::default()
            });
            driver.on_text_event(event, &mut CommandOutbox::new());
            draw(&mut driver);
        }
        if all_at_once {
            driver.use_buffers(Box::new(NewBuffers(0)));
            draw(&mut driver);
        }
        let buffers = (1..20).map(frt_ui::RgbaBufferId);
        let pictures = buffers.filter_map(|id| driver.compositor().buffer_by_id(id));
        pictures.map(|it| it.pixels().to_vec()).collect::<Vec<_>>()
    };
    let (step_by_step, all_at_once) = (pictures(false), pictures(true));
    assert!(step_by_step.len() > 1);
    assert_eq!(step_by_step.len(), all_at_once.len());
    // The first one is behind the list, and nobody sees what is there.
    let both = step_by_step.iter().zip(&all_at_once);
    for (number, (a, b)) in both.enumerate().skip(1) {
        assert_eq!(a.len(), b.len(), "picture {number}");
        let differs = a.chunks(4).zip(b.chunks(4)).position(|(a, b)| a != b);
        let place = differs.map(|at| (at % 400, at / 400));
        assert_eq!(place, None, "picture {number}");
    }
}

/// The user clicks on a row that is partly outside of the list when the click arrives.
#[test]
fn a_click_on_the_hidden_part_of_a_row_hits_nothing_else() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart, KeyedList, KeyedListConfig, RawWidget};

    let config = KeyedListConfig::new(36.0, 400.0, 144.0).with_overscan_screens(1.0);
    let mut hits = 0;
    for scrolled in (-150..=150).step_by(5) {
        let (list, list_widget) = KeyedList::<Task, TaskCmd>::new(TASKS_QUERY, config, |row| {
            let toggle = Box::new(|key: &i64, next| TaskCmd::Toggle(*key, next));
            row.checkbox(ColumnMask::of(COL_DONE), |t| t.done, Some(toggle));
        });
        let button = |number: i64| {
            let command = move || TaskCmd::Toggle(number, true);
            Button::new("a button that is wide").on_click(command)
        };
        let root = UiColumn::new()
            .gap(0.0)
            .child(button(-1))
            .child(RawWidget(list_widget))
            .child(button(-2));
        let (tree, bindings) = build_ui(root);
        let host = MasonryHost::new(tree, HostConfig::new(400, 220, load_test_fonts()));
        let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
        let mut driver = frt_ui::FrameDriver::new(host, bindings, renderer);
        driver.register_list::<Task>(list);
        let mut source = CoalescingFrameSource::new();
        let bundle = Bundle::snapshot(Version(1), make_batch(&make_task_rows(0..40)));
        let query_id = TASKS_QUERY;
        source.push_commit(Version(1), vec![GroupBundlePart { query_id, bundle }]);
        driver.notify_changed();
        driver.on_frame(1, 0, &mut source).expect("a frame");
        driver.scroll_list_to_row::<Task>(TASKS_QUERY, 10);
        driver.on_frame(2, 0, &mut source).expect("a frame");

        let list = driver.list::<Task>(TASKS_QUERY).expect("the list");
        let checkbox = list.row_focusables(&12).expect("its row")[0];
        let seen = driver.host().widget_window_rect(checkbox).expect("a place");
        let (x, y) = (seen.center().x, seen.center().y);
        driver.scroll_list_by::<Task>(TASKS_QUERY, f64::from(scrolled));
        driver.on_frame(3, 0, &mut source).expect("a frame");

        let mut outbox = CommandOutbox::new();
        let event = |is_down| PointerButtonEvent {
            button: Some(PointerButton::Primary),
            pointer: primary_pointer(),
            state: pointer_state(x, y, is_down),
        };
        driver.on_pointer_event(2, PointerEvent::Down(event(true)), None, &mut outbox);
        driver.on_pointer_event(2, PointerEvent::Up(event(false)), None, &mut outbox);
        match outbox.take_all().as_slice() {
            [] => {}
            [TaskCmd::Toggle(12, _)] => hits += 1,
            others => panic!("scrolled by {scrolled}: {others:?}"),
        }
    }
    // For most of them, the checkbox is still visible.
    assert!((25..61).contains(&hits), "{hits}");
}

/// A page with buttons is where a list was. Rows that come, go and move there mean nothing to a click.
#[test]
fn clicks_do_not_reach_the_rows_of_a_hidden_list() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart, KeyedList, KeyedListConfig, RawWidget};

    let has_list = FrameStateId(1);
    let shown = move |wanted: bool| {
        Binding::frame_state(has_list, wanted, move |state| {
            (state.get(has_list).is_none() || state.get_bool(has_list)) == wanted
        })
    };
    let config = KeyedListConfig::new(36.0, 400.0, 216.0).with_overscan_screens(1.0);
    let (list, list_widget) = KeyedList::<Task, TaskCmd>::new(TASKS_QUERY, config, |row| {
        let toggle = Box::new(|key: &i64, next| TaskCmd::Toggle(*key, next));
        row.checkbox(ColumnMask::of(COL_DONE), |t| t.done, Some(toggle));
    });
    let button = |number: i64| {
        let command = move || TaskCmd::Toggle(number, true);
        Button::new("a button that is wide").on_click(command)
    };
    let buttons = || (-6..0).fold(UiColumn::new().gap(0.0), |page, it| page.child(button(it)));
    let root = UiColumn::new()
        .gap(0.0)
        .child(When::new(shown(true), || RawWidget(list_widget)))
        .child(When::new(shown(false), buttons));
    let (tree, bindings) = build_ui(root);
    let host = MasonryHost::new(tree, HostConfig::new(400, 260, load_test_fonts()));
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = frt_ui::FrameDriver::new(host, bindings, renderer);
    driver.register_list::<Task>(list);

    let rows = make_task_rows(0..8);
    let mut source = CoalescingFrameSource::new();
    let mut frame = 0;
    let mut show = |driver: &mut frt_ui::FrameDriver<TaskCmd>, bundle: Option<(u64, Bundle)>| {
        // A click changes how a button looks. Only without that, the rows alone make no new frame.
        while driver.frame_requested() {
            frame += 1;
            driver.on_frame(frame, 0, &mut source).expect("a frame");
        }
        frame += 1;
        if let Some((version, bundle)) = bundle {
            let query_id = TASKS_QUERY;
            source.push_commit(Version(version), vec![GroupBundlePart { query_id, bundle }]);
        }
        driver.notify_changed();
        driver.on_frame(frame, 0, &mut source).expect("a frame");
        frame
    };
    // Which button a click at each place reaches.
    let click = |driver: &mut frt_ui::FrameDriver<TaskCmd>, frame: u64| {
        let clicked = (0..260).step_by(4).filter_map(|y| {
            let mut outbox = CommandOutbox::new();
            let event = |is_down| PointerButtonEvent {
                button: Some(PointerButton::Primary),
                pointer: primary_pointer(),
                state: pointer_state(12.0, f64::from(y), is_down),
            };
            driver.on_pointer_event(frame, PointerEvent::Down(event(true)), None, &mut outbox);
            driver.on_pointer_event(frame, PointerEvent::Up(event(false)), None, &mut outbox);
            match outbox.take_all().as_slice() {
                [] => None,
                [TaskCmd::Toggle(number, _)] => Some((y, *number)),
                others => panic!("at {y}: {others:?}"),
            }
        });
        clicked.collect::<Vec<_>>()
    };

    let all = Bundle::snapshot(Version(1), make_batch(&rows));
    show(&mut driver, Some((1, all)));
    driver.set_frame_state(has_list, FrameValue::Bool(false));
    let frame = show(&mut driver, None);
    let before = click(&mut driver, frame);
    let reached: std::collections::BTreeSet<_> = before.iter().map(|(_, number)| *number).collect();
    assert_eq!(reached, (-6..0).collect());

    let gone = |row: usize| (Some(rows[row]), None);
    for (version, changes) in [
        (2, vec![gone(1)]),
        (3, vec![gone(0), gone(4)]),
        (4, vec![(None, Some(rows[0]))]),
        (5, [0, 2, 3, 5, 6, 7].map(gone).to_vec()),
        (6, rows.iter().map(|row| (None, Some(*row))).collect()),
    ] {
        let frame = show(&mut driver, Some((version, delta_many(version, &changes))));
        assert_eq!(click(&mut driver, frame), before, "version {version}");
    }
}

fn text_of(host: &MasonryHost, area: masonry_core::core::WidgetId) -> String {
    let area = host.get_widget(area).expect("a field");
    let area = area.downcast::<masonry::widgets::TextArea<true>>();
    area.expect("a text").text().to_string()
}

fn press(key: Key) -> TextEvent {
    TextEvent::Keyboard(KeyboardEvent {
        key,
        ..KeyboardEvent::default()
    })
}

/// The text that the app knows comes back later than the user writes.
#[test]
fn a_field_keeps_what_the_user_writes_and_shows_what_the_app_wants() {
    let draft = FrameStateId(1);
    let text = Binding::frame_state(draft, Arc::<str>::from("hello"), move |state| {
        Arc::from(state.get_str(draft).unwrap_or("hello"))
    });
    let mut driver = driver_of(UiColumn::<()>::new().child(TextInput::new(text)), 300, 60);
    let root = driver.host().get_widget(driver.host().content_root_id());
    let input = root.expect("the column").children()[0].id();
    let input = driver.host().get_widget(input).expect("the field");
    let area = input.children()[0].id();
    assert!(driver.host_mut().focus_on(Some(area)));

    let mut frame = 1;
    let mut step = |keys: &[Key], from_app: Option<&str>| {
        for key in keys {
            driver.on_text_event(press(key.clone()), &mut CommandOutbox::new());
        }
        if let Some(text) = from_app {
            driver.set_frame_state(draft, FrameValue::Text(text.into()));
        }
        frame += 1;
        next_frame(&mut driver, frame);
        expect_full_picture(&mut driver, &format!("frame {frame}"));
        text_of(driver.host(), area)
    };
    let letter = |it: &str| Key::Character(it.into());
    let named = Key::Named;

    let to_the_middle = [NamedKey::Home, NamedKey::ArrowRight, NamedKey::ArrowRight];
    step(&to_the_middle.map(named), None);
    assert_eq!(step(&[letter("X")], None), "heXllo");
    // An echo changes neither the text nor the place of the caret.
    assert_eq!(step(&[letter("Y")], Some("heXllo")), "heXYllo");
    assert_eq!(step(&[letter("Z")], Some("heXYllo")), "heXYZllo");
    assert_eq!(step(&[letter("!")], Some("heXYZllo")), "heXYZ!llo");
    assert_eq!(step(&[], Some("heXYZ!llo")), "heXYZ!llo");
    // Something else is from somebody else, or the app does not want what the user has written.
    assert_eq!(step(&[], Some("other")), "other");
    assert_eq!(step(&[letter("1")], None), "other1");
    assert_eq!(step(&[], Some("other")), "other");
    // The app empties the field after Enter, although it has never heard of another text.
    assert_eq!(step(&[], Some("")), "");
    let back = named(NamedKey::Backspace);
    assert_eq!(step(&[letter("a"), back, letter("b")], None), "b");
    assert_eq!(step(&[named(NamedKey::Enter)], Some("")), "");
}

/// A list of rows that say whether they are done, with a field for a note, which is empty in all of them.
fn list_with_notes(
    table: &LiveTable<Task>,
    summary: &frt_app::ChangeSummary<i64>,
) -> (frt_ui::KeyedList<Task, TaskCmd>, MasonryHost) {
    use frt_ui::{KeyedList, KeyedListConfig, RawWidget};
    let config = KeyedListConfig::new(40.0, 400.0, 200.0).with_overscan_screens(0.0);
    let (mut list, list_widget) = KeyedList::new(TASKS_QUERY, config, |row| {
        let done = |t: &TaskRow<'_>| Arc::from(if t.done { "yes" } else { "no" });
        row.label(ColumnMask::of(COL_DONE), done);
        let note = |t: &TaskRow<'_>| Arc::from(t.note);
        row.text_input(ColumnMask::of(COL_NOTE), note, None, None, None);
    });
    let (tree, _) = build_ui(UiColumn::<TaskCmd>::new().child(RawWidget(list_widget)));
    let mut host = MasonryHost::new(tree, HostConfig::new(400, 200, load_test_fonts()));
    list.sync_with_table(table, Some(summary), &FrameStateStore::new(), &mut host);
    let _ = host.redraw_if_needed();
    (list, host)
}

fn rows_without_notes() -> Vec<TaskRow<'static>> {
    let mut rows = make_task_rows(0..200);
    rows.iter_mut().for_each(|row| row.note = "");
    rows
}

#[test]
fn text_that_was_not_saved_does_not_get_into_another_row() {
    let mut table = LiveTable::<Task>::new();
    let snapshot = Bundle::snapshot(Version(1), make_batch(&rows_without_notes()));
    let summary = table.apply_bundle(snapshot).expect("rows");
    let (mut list, mut host) = list_with_notes(&table, &summary);
    let state = FrameStateStore::new();

    let field = list.row_focusables(&1).expect("row 1")[0];
    assert!(host.focus_on(Some(field)));
    host.handle_text_event(press(Key::Character("call Bob".into())));
    assert_eq!(text_of(&host, field), "call Bob");
    host.focus_on(None);
    for first in [10, 20, 30, 0] {
        list.scroll_to_row(first, &table, &state, &mut host);
        for (row, _) in list.visible_rows_in_viewport() {
            let field = list.row_focusables(&row).expect("a row")[0];
            assert_eq!(text_of(&host, field), "", "row {row}");
        }
    }
}

#[test]
fn a_row_with_the_focus_hears_of_changes_while_nobody_sees_it() {
    let mut table = LiveTable::<Task>::new();
    let mut rows = rows_without_notes();
    let snapshot = Bundle::snapshot(Version(1), make_batch(&rows));
    let summary = table.apply_bundle(snapshot).expect("rows");
    let (mut list, mut host) = list_with_notes(&table, &summary);
    let state = FrameStateStore::new();
    let field = list.row_focusables(&1).expect("row 1")[0];
    assert!(host.focus_on(Some(field)));

    let mut new = make_task_rows(1000..1001);
    new[0].note = "";
    for (round, is_snapshot) in [false, true].into_iter().enumerate() {
        list.scroll_to_row(100, &table, &state, &mut host);
        let old = rows[1];
        rows[1].done = !old.done;
        let version = round as u64 + 2;
        let bundle = if is_snapshot {
            Bundle::snapshot(Version(version), make_batch(&rows))
        } else {
            // With the other row, the list has to look at everything again.
            delta_many(version, &[(Some(old), Some(rows[1])), (None, Some(new[0]))])
        };
        let summary = table.apply_bundle(bundle).expect("a change");
        list.sync_with_table(&table, Some(&summary), &state, &mut host);
        list.scroll_to_row(0, &table, &state, &mut host);
        assert_eq!(list.row_focusables(&1).expect("row 1"), [field]);
        let row = list.row_widget_id(&1).expect("row 1");
        let label = host.get_widget(row).expect("row 1").children()[0].id();
        let label = host.get_widget(label).expect("its label");
        let label = label.downcast::<masonry::widgets::Label>();
        let is_done = label.expect("a label").text().as_ref() == "yes";
        assert_eq!(is_done, rows[1].done, "snapshot: {is_snapshot}");
    }
}

#[test]
fn a_hidden_3d_view_goes_away_and_comes_back() {
    let shown = FrameStateId(1);
    let is_shown = Binding::frame_state(shown, true, move |state| {
        state.get(shown).is_none() || state.get_bool(shown)
    });
    let view = When::new(is_shown, || External3D::new(7, 200.0, 100.0));
    let root = UiColumn::<()>::new()
        .child(Label::new("above"))
        .child(view)
        .child(Label::new("below"));
    let mut driver = driver_of(root, 200, 200);
    let mut source = frt_ui::CoalescingFrameSource::new();
    // Drawn again, so that the first commit has everything in it.
    driver.use_buffers(Box::new(NewBuffers(0)));
    let mut layer = None;
    for (number, is_shown) in [(2, true), (3, false), (4, true), (5, false)] {
        driver.set_frame_state(shown, FrameValue::Bool(is_shown));
        let frame = driver.on_frame(number, 0, &mut source).expect("a frame");
        let commit = frame.expect("something has changed").commit;
        let view = commit
            .changed
            .iter()
            .find(|it| matches!(it.content, frt_ui::LayerContent::Image { external_id: 7 }));
        assert_eq!(view.is_some(), is_shown, "frame {number}");
        layer = view.map(|it| it.id).or(layer);
        let is_removed = commit.removed.contains(&layer.expect("a view"));
        assert_eq!(is_removed, !is_shown, "frame {number}");
        expect_full_picture(&mut driver, &format!("frame {number}"));
    }
}

/// Nobody has told the driver where something has changed.
#[test]
fn a_change_at_an_unknown_place_is_drawn() {
    let mut driver = driver_of(UiColumn::<()>::new().child(Label::new("abc")), 200, 50);
    let root = driver.host().get_widget(driver.host().content_root_id());
    let label = root.expect("the column").children()[0].id();
    driver.host_mut().edit_widget(label, |mut label| {
        let mut label = label.downcast::<masonry::widgets::Label>();
        masonry::widgets::Label::set_text(&mut label, "cba");
    });
    next_frame(&mut driver, 2);
    expect_full_picture(&mut driver, "another text");
}

/// Two thirds of 400 points are not a whole number.
#[test]
fn a_list_beside_something_else_shows_its_rows() {
    use frt_ui::{CoalescingFrameSource, GroupBundlePart, KeyedList, KeyedListConfig, RawWidget};

    let config = KeyedListConfig::new(36.0, 200.0, 144.0);
    let (list, list_widget) = KeyedList::<Task, TaskCmd>::new(TASKS_QUERY, config, |row| {
        row.label(ColumnMask::of(COL_TITLE), |t| Arc::from(t.title));
    });
    let root = UiRow::new()
        .gap(0.0)
        .flex_child(RawWidget(list_widget), 2.0)
        .flex_child(External3D::new(1, 100.0, 144.0), 1.0);
    let (tree, bindings) = build_ui(root);
    let host = MasonryHost::new(tree, HostConfig::new(400, 144, load_test_fonts()));
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = frt_ui::FrameDriver::new(host, bindings, renderer);
    driver.register_list::<Task>(list);
    let mut source = CoalescingFrameSource::new();
    let bundle = Bundle::snapshot(Version(1), make_batch(&make_task_rows(0..4)));
    let query_id = TASKS_QUERY;
    source.push_commit(Version(1), vec![GroupBundlePart { query_id, bundle }]);
    driver.notify_changed();
    let frame = driver.on_frame(1, 0, &mut source).expect("a frame");
    let layers = frame.expect("something to draw").commit.changed;
    let pages = layers.iter().filter(|it| it.parent.is_some());
    let mut count = 0;
    for page in pages {
        let frt_ui::LayerContent::Pixels { rgba_buffer_id, .. } = page.content else {
            panic!("a page without pixels");
        };
        let buffer = driver.compositor().buffer_by_id(rgba_buffer_id);
        let pixels = buffer.expect("its buffer").pixels().chunks(4);
        assert!(pixels.clone().any(|it| it[0] > 200), "an empty page");
        count += 1;
    }
    assert!(count > 0);
}
