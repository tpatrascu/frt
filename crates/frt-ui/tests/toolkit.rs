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
