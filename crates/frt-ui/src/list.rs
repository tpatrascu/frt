//! Virtualized `KeyedList` widget built directly on `masonry_core::core::Widget`:
//! row-key identity, bounded row-widget recycling, focused-row pinning, and key-anchored scroll.

use std::any::TypeId;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use frt_app::{ChangeSummary, ChangedRow, ColumnMask, LiveTable, Row};
use masonry::properties::Gap;
use masonry::properties::types::CrossAxisAlignment;
use masonry::widgets::{
    Badge as MasonryBadge, Button as MasonryButton, ButtonPress, Checkbox as MasonryCheckbox,
    CheckboxToggled, Flex, Label as MasonryLabel, TextAction, TextInput as MasonryTextInput,
};
use masonry_core::accesskit::{Node, NodeId, Role};
use masonry_core::core::{
    AccessCtx, ChildrenIds, ComposeCtx, LayoutCtx, MeasureCtx, NewWidget, NoAction, PaintCtx,
    PropertiesRef, RegisterCtx, UpdateCtx, Widget, WidgetId, WidgetMut, WidgetPod,
};
use masonry_core::imaging::Painter;
use masonry_core::kurbo::{Axis, Point, Rect, Size, Vec2};
use masonry_core::layout::{AsUnit, LenReq, Length};
use masonry_core::properties::Padding;

use crate::access::{RowNodes, Said};
use crate::binding::{
    BindingStats, BoundValue, CommandOutbox, FrameStateStore, LiveQueryId, PropertyTarget,
    apply_property_target,
};
use crate::elements::WhenSlot;
use crate::host::{HostSignal, MasonryHost};
use crate::layer::place_of;
use crate::pages::ListRows;

/// Where all rows of a list are in the window.
pub(crate) struct RowPlaces<K> {
    pub widget_id: WidgetId,
    pub list: Rect,
    pub placed_at: f64,
    pub rows: Vec<(K, Rect)>,
}

/// The list is somewhere else for a moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Visit {
    known: f64,
    from: f64,
    to: f64,
}

/// Far more than there are on their way at the same time.
const KNOWN_COMMITS: usize = 32;

/// Configuration for a [`KeyedList`].
#[derive(Debug, Clone, Copy)]
pub struct KeyedListConfig {
    /// Fixed height of each row in logical pixels.
    pub row_height: f64,
    /// Screens of overscan materialized above and below the visible viewport.
    ///
    /// Default is `1.0` (1 screen above + 1 visible + 1 below = 3 screens total, matching
    /// section 5.2 of `frt_ui.md`).
    pub overscan_screens: f64,
    /// Initial / fallback preferred size when Masonry measures unconstrained.
    pub preferred_size: Size,
}

impl KeyedListConfig {
    pub fn new(row_height: f64, width: f64, viewport_height: f64) -> Self {
        assert!(row_height > 0.0, "row_height must be positive");
        Self {
            row_height,
            overscan_screens: 1.0,
            preferred_size: Size::new(width, viewport_height),
        }
    }

    pub fn with_overscan_screens(mut self, overscan_screens: f64) -> Self {
        assert!(
            overscan_screens >= 0.0,
            "overscan_screens must be non-negative"
        );
        self.overscan_screens = overscan_screens;
        self
    }
}

/// Key-anchored scroll position so inserts/deletes above the viewport never jump what the user
/// is looking at.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollAnchor<K> {
    /// Key of the row anchored at the top of the viewport.
    pub key: Option<K>,
    /// Pixels scrolled past the top edge of `key` (`0.0 <= offset_px < row_height`).
    pub offset_px: f64,
    /// Fallback row index if `key` and all visible neighbors were deleted.
    pub fallback_index: usize,
}

impl<K> Default for ScrollAnchor<K> {
    fn default() -> Self {
        Self {
            key: None,
            offset_px: 0.0,
            fallback_index: 0,
        }
    }
}

/// Instrumentation counters for [`KeyedList`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KeyedListStats {
    /// Total row widget slots ever constructed (stays bounded by viewport + overscan + focus).
    pub slots_allocated: u64,
    /// Total times a stashed slot from the free list was rebound to a new row key.
    pub slots_recycled: u64,
    /// Total times a focused row slot was pinned instead of being recycled when scrolled away.
    pub pinned_focus_saves: u64,
    /// Updated rows ignored because their key was outside the materialized window.
    pub offscreen_updates_skipped: u64,
    /// Materialized rows updated in-place.
    pub materialized_row_updates: u64,
    /// Binding evaluations / skips / work classes across all row slots.
    pub bindings: BindingStats,
}

impl KeyedListStats {
    pub fn delta_since(self, earlier: Self) -> Self {
        Self {
            slots_allocated: self.slots_allocated.saturating_sub(earlier.slots_allocated),
            slots_recycled: self.slots_recycled.saturating_sub(earlier.slots_recycled),
            pinned_focus_saves: self
                .pinned_focus_saves
                .saturating_sub(earlier.pinned_focus_saves),
            offscreen_updates_skipped: self
                .offscreen_updates_skipped
                .saturating_sub(earlier.offscreen_updates_skipped),
            materialized_row_updates: self
                .materialized_row_updates
                .saturating_sub(earlier.materialized_row_updates),
            bindings: self.bindings.delta_since(earlier.bindings),
        }
    }
}

struct WidgetSlotEntry {
    pod: WidgetPod<dyn Widget>,
    y_px: f64,
    row_height: f64,
    stashed: bool,
}

/// Low-level Masonry [`Widget`] hosting the pooled row subtrees of a [`KeyedList`].
///
/// Active rows are laid out at `(0, 0)` and positioned via `ComposeCtx::set_child_scroll_translation`
/// so scrolling moves existing rows without relayout. Free-list slots are stashed (`0` layout,
/// `0` paint, `0` AccessKit). Pinned focused off-screen rows stay unstashed and clipped by the
/// viewport `clip_path` so Masonry preserves their focus, cursor, and IME session.
pub struct KeyedListWidget {
    slots: Vec<WidgetSlotEntry>,
    preferred_size: Size,
    viewport_size: Size,
    scroll_y: f64,
    total_content_height: f64,
    /// Only while there is a screen reader.
    described: Option<RowNodes>,
    said: Said,
}

impl KeyedListWidget {
    pub fn new(preferred_size: Size) -> Self {
        Self {
            slots: Vec::new(),
            preferred_size,
            viewport_size: preferred_size,
            scroll_y: 0.0,
            total_content_height: 0.0,
            described: None,
            said: Said::default(),
        }
    }

    pub fn viewport_size(&self) -> Size {
        self.viewport_size
    }

    pub fn scroll_y(&self) -> f64 {
        self.scroll_y
    }

    pub fn total_content_height(&self) -> f64 {
        self.total_content_height
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Append a newly built row widget slot and return its slot index.
    pub fn add_slot(
        this: &mut WidgetMut<'_, Self>,
        child: NewWidget<dyn Widget>,
        y_px: f64,
        row_height: f64,
    ) -> usize {
        let idx = this.widget.slots.len();
        this.widget.slots.push(WidgetSlotEntry {
            pod: child.to_pod(),
            y_px,
            row_height,
            stashed: false,
        });
        this.ctx.children_changed();
        this.ctx.request_compose();
        idx
    }

    /// Stash (free list) or unstash (rebind) a pooled row slot.
    pub fn set_slot_stashed(this: &mut WidgetMut<'_, Self>, slot_idx: usize, stashed: bool) {
        let entry = &mut this.widget.slots[slot_idx];
        if entry.stashed == stashed {
            return;
        }
        entry.stashed = stashed;
        this.ctx.set_stashed(&mut entry.pod, stashed);
        if !stashed {
            this.ctx.request_layout();
            this.ctx.request_compose();
        }
        this.ctx.request_render();
    }

    /// Move an active (or pinned off-screen) slot to a new viewport-relative `y_px` via compose.
    pub fn set_slot_y(this: &mut WidgetMut<'_, Self>, slot_idx: usize, y_px: f64) {
        let entry = &mut this.widget.slots[slot_idx];
        if (entry.y_px - y_px).abs() < 1e-6 {
            return;
        }
        entry.y_px = y_px;
        this.ctx.request_compose();
    }

    /// What a screen reader says about the rows. `is_new` if it knows nothing yet.
    pub(crate) fn describe(this: &mut WidgetMut<'_, Self>, rows: Option<RowNodes>, is_new: bool) {
        if is_new || rows.is_none() {
            this.widget.said.forget();
        }
        if is_new || this.widget.described != rows {
            this.widget.described = rows;
            this.ctx.request_accessibility_update();
        }
    }

    /// Update scroll metadata (does NOT trigger layout or paint on its own).
    pub fn set_scroll_metadata(
        this: &mut WidgetMut<'_, Self>,
        scroll_y: f64,
        total_content_height: f64,
    ) {
        this.widget.scroll_y = scroll_y;
        this.widget.total_content_height = total_content_height;
    }
}

impl Widget for KeyedListWidget {
    type Action = NoAction;

    fn register_children(&mut self, ctx: &mut RegisterCtx<'_>) {
        for slot in &mut self.slots {
            ctx.register_child(&mut slot.pod);
        }
    }

    fn property_changed(&mut self, _ctx: &mut UpdateCtx<'_>, _property_type: TypeId) {}

    fn measure(
        &mut self,
        _ctx: &mut MeasureCtx<'_>,
        _props: &PropertiesRef<'_>,
        axis: Axis,
        len_req: LenReq,
        _cross_length: Option<Length>,
    ) -> Length {
        let preferred = match axis {
            Axis::Horizontal => self.preferred_size.width,
            Axis::Vertical => self.preferred_size.height,
        };
        match len_req {
            LenReq::MinContent => Length::ZERO,
            LenReq::MaxContent => Length::px(preferred),
            LenReq::FitContent(space) => Length::px(preferred.min(space.get())),
        }
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, _props: &PropertiesRef<'_>, size: Size) {
        self.viewport_size = size;
        ctx.set_clip_path(size.to_rect());

        for slot in &mut self.slots {
            if slot.stashed {
                continue;
            }
            let row_size = Size::new(size.width, slot.row_height);
            ctx.run_layout(&mut slot.pod, row_size);
            ctx.place_child(&mut slot.pod, Point::ORIGIN);
        }
    }

    fn compose(&mut self, ctx: &mut ComposeCtx<'_>) {
        for slot in &mut self.slots {
            if slot.stashed {
                continue;
            }
            ctx.set_child_scroll_translation(&mut slot.pod, Vec2::new(0.0, slot.y_px));
        }
    }

    fn paint(
        &mut self,
        _ctx: &mut PaintCtx<'_>,
        _props: &PropertiesRef<'_>,
        _painter: &mut Painter<'_>,
    ) {
    }

    fn accessibility_role(&self) -> Role {
        Role::List
    }

    fn accessibility(
        &mut self,
        ctx: &mut AccessCtx<'_>,
        _props: &PropertiesRef<'_>,
        node: &mut Node,
    ) {
        if let Some(rows) = &self.described {
            self.said.say(rows, self.viewport_size, ctx, node);
        }
    }

    fn children_ids(&self) -> ChildrenIds {
        self.slots.iter().map(|s| s.pod.id()).collect()
    }
}

type SlotEvalFn<R> = Box<dyn Fn(&<R as Row>::Borrowed<'_>, &FrameStateStore) -> BoundValue>;

struct SlotBinding<R: Row> {
    columns: ColumnMask,
    target: PropertyTarget,
    last_value: BoundValue,
    eval: SlotEvalFn<R>,
}

/// Callback invoked when a row checkbox is toggled (`(&row_key, next_checked) -> Command`).
pub type RowToggleHandler<K, C> = Box<dyn Fn(&K, bool) -> C>;
/// Callback invoked when a row text input changes or submits (`(&row_key, text) -> Command`).
pub type RowTextHandler<K, C> = Box<dyn Fn(&K, String) -> C>;
/// Callback invoked for keyless row actions (`(&row_key) -> Command`).
pub type RowKeyHandler<K, C> = Box<dyn Fn(&K) -> C>;

enum SlotHandler<K, C> {
    CheckboxToggle(RowToggleHandler<K, C>),
    ButtonClick(RowKeyHandler<K, C>),
    TextChange(RowTextHandler<K, C>),
    TextEnter(RowTextHandler<K, C>),
    TextCancel(RowKeyHandler<K, C>),
}

/// Builder passed to a [`KeyedList`] row template closure once per pooled row slot.
pub struct RowSlotBuilder<R: Row, C> {
    children: Vec<NewWidget<dyn Widget>>,
    bindings: Vec<SlotBinding<R>>,
    handlers: Vec<(WidgetId, SlotHandler<R::Key, C>)>,
    focusables: Vec<WidgetId>,
    gap: f64,
    padding_h: f64,
    padding_v: f64,
}

impl<R: Row, C> Default for RowSlotBuilder<R, C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<R: Row, C> RowSlotBuilder<R, C> {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
            bindings: Vec::new(),
            handlers: Vec::new(),
            focusables: Vec::new(),
            gap: 8.0,
            padding_h: 8.0,
            padding_v: 4.0,
        }
    }

    pub fn gap(&mut self, gap: f64) -> &mut Self {
        self.gap = gap;
        self
    }

    pub fn padding(&mut self, horizontal: f64, vertical: f64) -> &mut Self {
        self.padding_h = horizontal;
        self.padding_v = vertical;
        self
    }

    /// Add a checkbox bound to `columns` (`WorkClass::PaintOnly` on `checked`).
    pub fn checkbox(
        &mut self,
        columns: ColumnMask,
        extract_checked: impl Fn(&R::Borrowed<'_>) -> bool + 'static,
        on_toggle: Option<RowToggleHandler<R::Key, C>>,
    ) -> WidgetId {
        let widget = MasonryCheckbox::new(false, "").prepare();
        let id = widget.id();
        self.bindings.push(SlotBinding {
            columns,
            target: PropertyTarget::CheckboxChecked(id),
            last_value: BoundValue::Bool(false),
            eval: Box::new(move |row, _fs| BoundValue::Bool(extract_checked(row))),
        });
        if let Some(handler) = on_toggle {
            self.handlers
                .push((id, SlotHandler::CheckboxToggle(handler)));
        }
        self.focusables.push(id);
        self.children.push(widget.erased());
        id
    }

    /// Add a text label bound to `columns` (`WorkClass::Layout`).
    pub fn label(
        &mut self,
        columns: ColumnMask,
        extract_text: impl Fn(&R::Borrowed<'_>) -> Arc<str> + 'static,
    ) -> WidgetId {
        let widget = MasonryLabel::new("").prepare();
        let id = widget.id();
        self.bindings.push(SlotBinding {
            columns,
            target: PropertyTarget::LabelText(id),
            last_value: BoundValue::Text(Arc::from("")),
            eval: Box::new(move |row, _fs| BoundValue::Text(extract_text(row))),
        });
        self.children.push(widget.erased());
        id
    }

    /// Add a conditional badge (`WhenSlot` + `Badge`, `WorkClass::Structure`).
    pub fn when_badge(
        &mut self,
        columns: ColumnMask,
        predicate: impl Fn(&R::Borrowed<'_>) -> bool + 'static,
        badge_text: impl Into<Arc<str>>,
    ) -> WidgetId {
        let badge = MasonryBadge::with_text(badge_text.into())
            .prepare()
            .erased();
        let slot = WhenSlot::new(false, badge).prepare();
        let id = slot.id();
        self.bindings.push(SlotBinding {
            columns,
            target: PropertyTarget::WhenVisible(id),
            last_value: BoundValue::Visible(false),
            eval: Box::new(move |row, _fs| BoundValue::Visible(predicate(row))),
        });
        self.children.push(slot.erased());
        id
    }

    /// Add a bound text badge (`Badge`, `WorkClass::Layout`).
    pub fn badge(
        &mut self,
        columns: ColumnMask,
        extract_text: impl Fn(&R::Borrowed<'_>) -> Arc<str> + 'static,
    ) -> WidgetId {
        let widget = MasonryBadge::with_text("").prepare();
        let id = widget.id();
        self.bindings.push(SlotBinding {
            columns,
            target: PropertyTarget::BadgeText(id),
            last_value: BoundValue::Text(Arc::from("")),
            eval: Box::new(move |row, _fs| BoundValue::Text(extract_text(row))),
        });
        self.children.push(widget.erased());
        id
    }

    /// Add a button inside the row.
    pub fn button(
        &mut self,
        label: impl Into<Arc<str>>,
        on_click: impl Fn(&R::Key) -> C + 'static,
    ) -> WidgetId {
        let widget = MasonryButton::with_text(label.into()).prepare();
        let id = widget.id();
        self.handlers
            .push((id, SlotHandler::ButtonClick(Box::new(on_click))));
        self.focusables.push(id);
        self.children.push(widget.erased());
        id
    }

    /// Add an editable `TextInput` inside the row (useful for inline edits & focus pinning tests).
    /// Returns `(text_input_id, text_area_id)` where `text_area_id` is the focus target.
    pub fn text_input(
        &mut self,
        columns: ColumnMask,
        extract_text: impl Fn(&R::Borrowed<'_>) -> Arc<str> + 'static,
        on_change: Option<RowTextHandler<R::Key, C>>,
        on_enter: Option<RowTextHandler<R::Key, C>>,
        on_cancel: Option<RowKeyHandler<R::Key, C>>,
    ) -> (WidgetId, WidgetId) {
        let inner = MasonryTextInput::new("");
        let area_id = inner.area_pod().id();
        let widget = inner.prepare();
        let input_id = widget.id();
        self.bindings.push(SlotBinding {
            columns,
            target: PropertyTarget::TextInputText(input_id),
            last_value: BoundValue::Text(Arc::from("")),
            eval: Box::new(move |row, _fs| BoundValue::Text(extract_text(row))),
        });
        if let Some(h) = on_change {
            self.handlers.push((area_id, SlotHandler::TextChange(h)));
        }
        if let Some(h) = on_enter {
            self.handlers.push((area_id, SlotHandler::TextEnter(h)));
        }
        if let Some(h) = on_cancel {
            self.handlers.push((area_id, SlotHandler::TextCancel(h)));
        }
        self.focusables.push(area_id);
        self.children.push(widget.erased());
        (input_id, area_id)
    }

    fn finish(self) -> BuiltRowSlot<R, C> {
        let mut flex = Flex::row().cross_axis_alignment(CrossAxisAlignment::Center);
        for child in self.children {
            flex = flex.with_fixed(child);
        }
        let prepared = flex
            .prepare()
            .with_props(Gap::new(self.gap.px()))
            .with_props(Padding::from_vh(self.padding_v.px(), self.padding_h.px()));
        let root_widget_id = prepared.id();
        BuiltRowSlot {
            root_widget: prepared.erased(),
            root_widget_id,
            bindings: self.bindings,
            handlers: self.handlers,
            focusables: self.focusables,
        }
    }
}

struct BuiltRowSlot<R: Row, C> {
    root_widget: NewWidget<dyn Widget>,
    root_widget_id: WidgetId,
    bindings: Vec<SlotBinding<R>>,
    handlers: Vec<(WidgetId, SlotHandler<R::Key, C>)>,
    focusables: Vec<WidgetId>,
}

struct PooledSlot<R: Row, C> {
    root_widget_id: WidgetId,
    bound_key: Option<R::Key>,
    row_index: usize,
    y_px: f64,
    stashed: bool,
    pinned_offscreen: bool,
    /// Another number whenever the row looks different, and never the same for two rows.
    look: u64,
    bindings: Vec<SlotBinding<R>>,
    handlers: Vec<(WidgetId, SlotHandler<R::Key, C>)>,
    focusables: Vec<WidgetId>,
}

type RowTemplate<R, C> = Box<dyn Fn(&mut RowSlotBuilder<R, C>)>;

/// Virtualized, key-anchored, row-recycling list controller paired with a [`KeyedListWidget`]
/// inside [`MasonryHost`].
pub struct KeyedList<R: Row, C> {
    query_id: LiveQueryId,
    widget_id: WidgetId,
    config: KeyedListConfig,
    viewport_height: f64,
    viewport_width: f64,
    scroll_y: f64,
    total_rows: usize,
    anchor: ScrollAnchor<R::Key>,
    /// Keys and viewport-relative top-y offsets of currently visible rows (for anchor fallback).
    visible_candidates: Vec<(R::Key, f64)>,
    template: RowTemplate<R, C>,
    slots: Vec<PooledSlot<R, C>>,
    free_slots: Vec<usize>,
    key_to_slot: HashMap<R::Key, usize>,
    handler_index: HashMap<WidgetId, Vec<(usize, usize)>>,
    last_look: u64,
    needs_draw: bool,
    /// Where the list is for whoever shows it, now and before the last frame.
    known_offset: f64,
    /// How far each of the last frames has moved it.
    commits: VecDeque<(u64, f64)>,
    known_before: f64,
    /// By how many rows everything visible is further down since the last frame, because of rows that
    /// were added above.
    shifted: i64,
    stats: KeyedListStats,
    described: Option<Described<R::Key>>,
}

/// What a screen reader has to know about the rows.
struct Described<K> {
    /// A row keeps its node for as long as it exists, wherever it is.
    nodes: HashMap<K, NodeId>,
    rows: RowNodes,
}

impl<R: Row, C> KeyedList<R, C> {
    /// Construct a new [`KeyedList`] and its companion [`KeyedListWidget`] to mount into the
    /// Masonry widget tree.
    pub fn new(
        query_id: LiveQueryId,
        config: KeyedListConfig,
        template: impl Fn(&mut RowSlotBuilder<R, C>) + 'static,
    ) -> (Self, NewWidget<dyn Widget>) {
        let widget = KeyedListWidget::new(config.preferred_size).prepare();
        let widget_id = widget.id();
        let list = Self {
            query_id,
            widget_id,
            config,
            viewport_height: config.preferred_size.height,
            viewport_width: config.preferred_size.width,
            scroll_y: 0.0,
            total_rows: 0,
            anchor: ScrollAnchor::default(),
            visible_candidates: Vec::new(),
            template: Box::new(template),
            slots: Vec::new(),
            free_slots: Vec::new(),
            key_to_slot: HashMap::new(),
            handler_index: HashMap::new(),
            last_look: 0,
            needs_draw: true,
            known_offset: 0.0,
            commits: VecDeque::new(),
            known_before: 0.0,
            shifted: 0,
            stats: KeyedListStats::default(),
            described: None,
        };
        (list, widget.erased())
    }

    pub fn query_id(&self) -> LiveQueryId {
        self.query_id
    }

    pub fn widget_id(&self) -> WidgetId {
        self.widget_id
    }

    pub fn row_height(&self) -> f64 {
        self.config.row_height
    }

    pub fn overscan_screens(&self) -> f64 {
        self.config.overscan_screens
    }

    pub fn scroll_y(&self) -> f64 {
        self.scroll_y
    }

    pub fn viewport_height(&self) -> f64 {
        self.viewport_height
    }

    pub fn total_rows(&self) -> usize {
        self.total_rows
    }

    pub fn anchor(&self) -> &ScrollAnchor<R::Key> {
        &self.anchor
    }

    pub fn stats(&self) -> KeyedListStats {
        self.stats
    }

    /// Total number of row widget slots ever created in the pool.
    pub fn allocated_slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Number of currently materialized (non-stashed) row slots.
    pub fn materialized_count(&self) -> usize {
        self.slots.iter().filter(|s| !s.stashed).count()
    }

    /// Number of currently materialized keys (includes any pinned off-screen focused row).
    pub fn bound_key_count(&self) -> usize {
        self.key_to_slot.len()
    }

    /// True if `key` currently has a materialized row slot.
    pub fn is_materialized(&self, key: &R::Key) -> bool {
        self.key_to_slot.contains_key(key)
    }

    /// Return the row root `WidgetId` for a currently materialized key.
    pub fn row_widget_id(&self, key: &R::Key) -> Option<WidgetId> {
        let &idx = self.key_to_slot.get(key)?;
        Some(self.slots[idx].root_widget_id)
    }

    /// Return all focusable widget IDs inside the materialized row for `key`.
    pub fn row_focusables(&self, key: &R::Key) -> Option<&[WidgetId]> {
        let &idx = self.key_to_slot.get(key)?;
        Some(&self.slots[idx].focusables)
    }

    /// Return `(key, y_px_in_viewport)` for every row intersecting the visible viewport,
    /// sorted from top to bottom.
    pub fn visible_rows_in_viewport(&self) -> Vec<(R::Key, f64)> {
        let mut out: Vec<(usize, R::Key, f64)> = self
            .slots
            .iter()
            .filter_map(|s| {
                if s.stashed || s.pinned_offscreen {
                    return None;
                }
                let key = s.bound_key.as_ref()?;
                let y0 = s.y_px;
                let y1 = y0 + self.config.row_height;
                if y1 > 0.0 && y0 < self.viewport_height {
                    Some((s.row_index, key.clone(), y0))
                } else {
                    None
                }
            })
            .collect();
        out.sort_by_key(|(idx, _, _)| *idx);
        out.into_iter().map(|(_, k, y)| (k, y)).collect()
    }

    /// Return `(key, window_space_rect)` for every visible row (used by `FrameDriver` for
    /// click-to-displayed-frame hit mapping in Phase D).
    pub fn visible_row_window_rects(&self, host: &MasonryHost) -> Vec<(R::Key, Rect)> {
        let list_rect = host
            .widget_window_rect(self.widget_id)
            .unwrap_or_else(|| Rect::new(0.0, 0.0, self.viewport_width, self.viewport_height));
        self.visible_rows_in_viewport()
            .into_iter()
            .map(|(key, y_px)| {
                let y0 = (list_rect.y0 + y_px).max(list_rect.y0);
                let y1 = (list_rect.y0 + y_px + self.config.row_height).min(list_rect.y1);
                (key, Rect::new(list_rect.x0, y0, list_rect.x1, y1))
            })
            .filter(|(_, r)| r.height() > 0.0 && r.width() > 0.0)
            .collect()
    }

    /// Scroll by `delta_y` pixels (positive scrolls down) and immediately re-materialize.
    pub fn scroll_by(
        &mut self,
        delta_y: f64,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) {
        self.scroll_to_px(self.scroll_y + delta_y, table, frame_state, host);
    }

    /// Scroll to an absolute pixel offset, updating the key anchor, and re-materialize.
    pub fn scroll_to_px(
        &mut self,
        target_y: f64,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) {
        self.sync_viewport_from_host(host);
        let max_scroll = self.max_scroll_for(table.len());
        self.scroll_y = target_y.clamp(0.0, max_scroll);
        self.capture_anchor_from_scroll_y(table);
        self.reconcile_window(table, None, frame_state, host);
    }

    /// Scroll so that `row_index` is at the top of the viewport.
    pub fn scroll_to_row(
        &mut self,
        row_index: usize,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) {
        self.scroll_to_px(
            row_index as f64 * self.config.row_height,
            table,
            frame_state,
            host,
        );
    }

    /// Scroll so that `key` is anchored at `offset_px` past the top of the viewport.
    pub fn scroll_to_key(
        &mut self,
        key: &R::Key,
        offset_px: f64,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> bool {
        let Some(pos) = table.position_of(key) else {
            return false;
        };
        let target = pos as f64 * self.config.row_height + offset_px;
        self.scroll_to_px(target, table, frame_state, host);
        true
    }

    /// Synchronize the list with `table` after a bundle (or initial snapshot / resize).
    ///
    /// - Off-screen row updates cause **0 widget edits, 0 layouts, 0 paints, 0 redraws**.
    /// - In-place materialized row updates run ONLY bindings intersecting `changed_columns`.
    /// - Inserts/deletes above the viewport preserve the exact visible keys and pixel offsets
    ///   via [`ScrollAnchor`].
    pub fn sync_with_table(
        &mut self,
        table: &LiveTable<R>,
        summary: Option<&ChangeSummary<R::Key>>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> usize {
        let viewport_changed = self.sync_viewport_from_host(host);

        // Fast path: non-empty existing materialization, unchanged viewport, and a pure-update
        // delta with no inserts/removes/replacements.
        if !viewport_changed
            && self.total_rows == table.len()
            && (!self.slots.is_empty() || table.is_empty())
            && let Some(sum) = summary
            && !sum.replaced
        {
            if sum.rows.is_empty() {
                return 0;
            }
            let all_updates = sum
                .rows
                .iter()
                .all(|r| matches!(r, ChangedRow::Updated { .. }));
            if all_updates {
                let mut moved_any = false;
                for row in &sum.rows {
                    let ChangedRow::Updated { key, .. } = row else {
                        unreachable!();
                    };
                    if let Some(&slot_idx) = self.key_to_slot.get(key)
                        && table.position_of(key) != Some(self.slots[slot_idx].row_index)
                    {
                        moved_any = true;
                        break;
                    }
                    // Also check if an off-screen row moved INTO the materialized window.
                    if !self.key_to_slot.contains_key(key)
                        && let Some(pos) = table.position_of(key)
                    {
                        let (mat_start, mat_end) = self.materialized_range(table.len());
                        if pos >= mat_start && pos < mat_end {
                            moved_any = true;
                            break;
                        }
                    }
                }
                if !moved_any {
                    let mut touched = 0usize;
                    for row in &sum.rows {
                        let ChangedRow::Updated { key, columns } = row else {
                            unreachable!();
                        };
                        let Some(&slot_idx) = self.key_to_slot.get(key) else {
                            self.stats.offscreen_updates_skipped += 1;
                            continue;
                        };
                        let Some(borrowed) = table.get(key) else {
                            continue;
                        };
                        let applied = self.apply_slot_bindings(
                            slot_idx,
                            &borrowed,
                            Some(*columns),
                            frame_state,
                            host,
                        );
                        if applied > 0 {
                            self.stats.materialized_row_updates += 1;
                            touched += applied;
                        }
                    }
                    return touched;
                }
            }
        }

        // General path: reconcile key anchor (preserving visible rows across inserts/deletes
        // above), evict/pin out-of-window slots, recycle/bind entering slots, and update changed
        // rows.
        self.reconcile_anchor(table);
        self.reconcile_window(table, summary, frame_state, host)
    }

    /// Dispatch widget signals emitted by any row slot into `outbox`, resolving each slot's
    /// currently bound row key.
    pub fn dispatch_signals(&self, signals: &[HostSignal], outbox: &mut CommandOutbox<C>) {
        for signal in signals {
            let HostSignal::Action { widget_id, action } = signal else {
                continue;
            };
            let Some(entries) = self.handler_index.get(widget_id) else {
                continue;
            };
            for &(slot_idx, handler_idx) in entries {
                let slot = &self.slots[slot_idx];
                let Some(key) = slot.bound_key.as_ref() else {
                    continue;
                };
                match &slot.handlers[handler_idx].1 {
                    SlotHandler::CheckboxToggle(f) => {
                        if let Some(CheckboxToggled(next)) =
                            action.downcast_ref::<CheckboxToggled>()
                        {
                            outbox.push(f(key, *next));
                        }
                    }
                    SlotHandler::ButtonClick(f) => {
                        if action.downcast_ref::<ButtonPress>().is_some() {
                            outbox.push(f(key));
                        }
                    }
                    SlotHandler::TextChange(f) => {
                        if let Some(TextAction::Changed(text)) = action.downcast_ref::<TextAction>()
                        {
                            outbox.push(f(key, text.clone()));
                        }
                    }
                    SlotHandler::TextEnter(f) => {
                        if let Some(TextAction::Entered(text)) = action.downcast_ref::<TextAction>()
                        {
                            outbox.push(f(key, text.clone()));
                        }
                    }
                    SlotHandler::TextCancel(f) => {
                        if matches!(
                            action.downcast_ref::<TextAction>(),
                            Some(TextAction::Cancelled)
                        ) {
                            outbox.push(f(key));
                        }
                    }
                }
            }
        }
    }

    fn sync_viewport_from_host(&mut self, host: &MasonryHost) -> bool {
        let Some(rect) = host.widget_window_rect(self.widget_id) else {
            return false;
        };
        let new_h = rect.height();
        let new_w = rect.width();
        if new_h <= 0.0 {
            return false;
        }
        let changed =
            (self.viewport_height - new_h).abs() > 0.5 || (self.viewport_width - new_w).abs() > 0.5;
        if changed {
            self.viewport_height = new_h;
            self.viewport_width = new_w;
        }
        changed
    }

    fn max_scroll_for(&self, total_rows: usize) -> f64 {
        (total_rows as f64 * self.config.row_height - self.viewport_height).max(0.0)
    }

    fn materialized_range(&self, total_rows: usize) -> (usize, usize) {
        if total_rows == 0 {
            return (0, 0);
        }
        let rh = self.config.row_height;
        let first_visible = (self.scroll_y / rh).floor().max(0.0) as usize;
        let visible_count = (self.viewport_height / rh).ceil().max(1.0) as usize + 1;
        let overscan_rows = ((self.viewport_height * self.config.overscan_screens) / rh)
            .ceil()
            .max(0.0) as usize;
        let start = first_visible.saturating_sub(overscan_rows);
        let end = (first_visible + visible_count + overscan_rows).min(total_rows);
        (start, end)
    }

    /// For which offset the rows have their places in the window. Masonry rounds to whole points, and each
    /// row would be drawn a little beside its place if this did not do it before.
    fn placed_at(&self) -> f64 {
        self.scroll_y.round()
    }

    fn capture_anchor_from_scroll_y(&mut self, table: &LiveTable<R>) {
        if table.is_empty() {
            self.anchor = ScrollAnchor::default();
            self.visible_candidates.clear();
            return;
        }
        let rh = self.config.row_height;
        let pos = ((self.scroll_y / rh).floor().max(0.0) as usize).min(table.len() - 1);
        let key = table.key_at(pos).cloned();
        let offset_px = (self.scroll_y - pos as f64 * rh).clamp(0.0, rh);
        self.anchor = ScrollAnchor {
            key,
            offset_px,
            fallback_index: pos,
        };
    }

    fn reconcile_anchor(&mut self, table: &LiveTable<R>) {
        if table.is_empty() {
            self.scroll_y = 0.0;
            self.anchor = ScrollAnchor::default();
            self.visible_candidates.clear();
            return;
        }
        let rh = self.config.row_height;
        let max_scroll = self.max_scroll_for(table.len());

        if let Some(anchor_key) = self.anchor.key.as_ref() {
            if let Some(new_pos) = table.position_of(anchor_key) {
                self.scroll_y =
                    (new_pos as f64 * rh + self.anchor.offset_px).clamp(0.0, max_scroll);
                self.shifted += new_pos as i64 - self.anchor.fallback_index as i64;
                self.anchor.fallback_index = new_pos;
                return;
            }
            // Anchor key was deleted: fall back to the nearest surviving previously visible row!
            for (candidate_key, prev_screen_y) in &self.visible_candidates {
                if let Some(new_pos) = table.position_of(candidate_key) {
                    let target_scroll = new_pos as f64 * rh - *prev_screen_y;
                    self.scroll_y = target_scroll.clamp(0.0, max_scroll);
                    self.capture_anchor_from_scroll_y(table);
                    return;
                }
            }
            // All previously visible rows vanished: clamp fallback index cleanly.
            let pos = self.anchor.fallback_index.min(table.len() - 1);
            self.scroll_y = (pos as f64 * rh).clamp(0.0, max_scroll);
            self.capture_anchor_from_scroll_y(table);
        } else {
            self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
            self.capture_anchor_from_scroll_y(table);
        }
    }

    fn focused_slot_index(&self, host: &MasonryHost) -> Option<usize> {
        let focused = host.focused_widget()?;
        for (idx, slot) in self.slots.iter().enumerate() {
            if slot.stashed {
                continue;
            }
            if slot.focusables.contains(&focused)
                || host
                    .get_widget(slot.root_widget_id)
                    .is_some_and(|w| w.ctx().has_focus_target())
            {
                return Some(idx);
            }
        }
        None
    }

    fn reconcile_window(
        &mut self,
        table: &LiveTable<R>,
        summary: Option<&ChangeSummary<R::Key>>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> usize {
        if self.total_rows != table.len() {
            self.total_rows = table.len();
            self.needs_draw = true;
        }
        let (mat_start, mat_end) = self.materialized_range(table.len());

        let target_rows: Vec<(usize, R::Key)> = table
            .rows(mat_start..mat_end)
            .enumerate()
            .map(|(offset, (k, _))| (mat_start + offset, k.clone()))
            .collect();
        let target_set: HashSet<R::Key> = target_rows.iter().map(|(_, k)| k.clone()).collect();

        // Map of updated columns for keys changed in this delta (for already-bound slots).
        let mut updated_cols: HashMap<R::Key, ColumnMask> = HashMap::new();
        let replaced = summary.is_some_and(|s| s.replaced);
        if let Some(sum) = summary
            && !sum.replaced
        {
            for changed in &sum.rows {
                if let ChangedRow::Updated { key, columns } = changed {
                    if !target_set.contains(key) && !self.key_to_slot.contains_key(key) {
                        self.stats.offscreen_updates_skipped += 1;
                    } else {
                        updated_cols.insert(key.clone(), *columns);
                    }
                }
            }
        }

        // Which columns of a row have to be read again, where no columns are all of them.
        let changed = |updated: &HashMap<R::Key, ColumnMask>, key: &R::Key| {
            let columns = updated.get(key).copied().map(Some);
            if replaced { Some(None) } else { columns }
        };

        let focused_slot = self.focused_slot_index(host);
        let list_widget_id = self.widget_id;
        let row_height = self.config.row_height;
        let scroll_y = self.placed_at();
        let total_content_height = self.total_rows as f64 * row_height;

        // 1. Evict or pin slots whose bound key left the materialized window.
        let existing_keys: Vec<(R::Key, usize)> = self
            .key_to_slot
            .iter()
            .map(|(k, &idx)| (k.clone(), idx))
            .collect();
        let mut visual_changes = 0usize;

        for (key, slot_idx) in existing_keys {
            if target_set.contains(&key) {
                continue;
            }
            let is_focused_and_alive = focused_slot == Some(slot_idx) && table.contains(&key);
            if is_focused_and_alive {
                // Pin focused row: keep unstashed & bound, move off-screen (clipped by viewport).
                let new_pos = table
                    .position_of(&key)
                    .unwrap_or(self.slots[slot_idx].row_index);
                let new_y = new_pos as f64 * row_height - scroll_y;
                // Keep coordinates safely outside the viewport clip box.
                let clipped_y = if new_y >= 0.0 && new_y < self.viewport_height {
                    -(row_height * 4.0)
                } else {
                    new_y
                };
                let slot = &mut self.slots[slot_idx];
                slot.row_index = new_pos;
                slot.pinned_offscreen = true;
                if (slot.y_px - clipped_y).abs() >= 1e-6 {
                    slot.y_px = clipped_y;
                    host.edit_widget(list_widget_id, |mut w| {
                        let mut list = w.downcast::<KeyedListWidget>();
                        KeyedListWidget::set_slot_y(&mut list, slot_idx, clipped_y);
                    });
                    visual_changes += 1;
                }
                self.stats.pinned_focus_saves += 1;
                // Nobody sees it, but the user may come back to it.
                if let Some(columns) = changed(&updated_cols, &key)
                    && let Some(row) = table.get(&key)
                {
                    let (row, host) = (&row, &mut *host);
                    self.apply_slot_bindings(slot_idx, row, columns, frame_state, host);
                }
            } else {
                // Recycle slot back into free list (stashed).
                self.key_to_slot.remove(&key);
                let old_visible = {
                    let slot = &mut self.slots[slot_idx];
                    let old_y = slot.y_px;
                    let old_visible = !slot.stashed
                        && !slot.pinned_offscreen
                        && old_y + row_height > 0.0
                        && old_y < self.viewport_height;
                    slot.bound_key = None;
                    slot.pinned_offscreen = false;
                    slot.stashed = true;
                    old_visible
                };
                if old_visible {
                    visual_changes += 1;
                }
                host.edit_widget(list_widget_id, |mut w| {
                    let mut list = w.downcast::<KeyedListWidget>();
                    KeyedListWidget::set_slot_stashed(&mut list, slot_idx, true);
                });
                self.free_slots.push(slot_idx);
            }
        }

        // 2. Position, rebind, or allocate slots for every row in `target_rows`.
        for (row_index, key) in target_rows {
            let new_y = row_index as f64 * row_height - scroll_y;
            let is_visible = new_y + row_height > 0.0 && new_y < self.viewport_height;

            if let Some(&slot_idx) = self.key_to_slot.get(&key) {
                let slot = &mut self.slots[slot_idx];
                let old_y = slot.y_px;
                let moved = (old_y - new_y).abs() >= 1e-6;
                self.needs_draw |= slot.row_index != row_index || slot.pinned_offscreen;
                slot.row_index = row_index;
                slot.pinned_offscreen = false;
                if moved {
                    slot.y_px = new_y;
                    host.edit_widget(list_widget_id, |mut w| {
                        let mut list = w.downcast::<KeyedListWidget>();
                        KeyedListWidget::set_slot_y(&mut list, slot_idx, new_y);
                    });
                    if is_visible || (old_y + row_height > 0.0 && old_y < self.viewport_height) {
                        visual_changes += 1;
                    }
                }

                // Update bindings if this row's columns changed or table was replaced.
                if let Some(mask) = changed(&updated_cols, &key)
                    && let Some(borrowed) = table.get(&key)
                {
                    let applied =
                        self.apply_slot_bindings(slot_idx, &borrowed, mask, frame_state, host);
                    if applied > 0 {
                        self.stats.materialized_row_updates += 1;
                        visual_changes += applied;
                    }
                }
            } else {
                // Acquire a recycled slot from `free_slots`, or allocate a fresh one.
                let slot_idx = if let Some(recycled_idx) = self.free_slots.pop() {
                    self.stats.slots_recycled += 1;
                    let slot = &mut self.slots[recycled_idx];
                    slot.bound_key = Some(key.clone());
                    slot.row_index = row_index;
                    slot.y_px = new_y;
                    slot.stashed = false;
                    slot.pinned_offscreen = false;
                    host.edit_widget(list_widget_id, |mut w| {
                        let mut list = w.downcast::<KeyedListWidget>();
                        KeyedListWidget::set_slot_y(&mut list, recycled_idx, new_y);
                        KeyedListWidget::set_slot_stashed(&mut list, recycled_idx, false);
                    });
                    recycled_idx
                } else {
                    let mut builder = RowSlotBuilder::new();
                    (self.template)(&mut builder);
                    let built = builder.finish();
                    let new_idx = host.edit_widget(list_widget_id, |mut w| {
                        let mut list = w.downcast::<KeyedListWidget>();
                        KeyedListWidget::add_slot(&mut list, built.root_widget, new_y, row_height)
                    });
                    debug_assert_eq!(new_idx, self.slots.len());
                    for (h_idx, (wid, _)) in built.handlers.iter().enumerate() {
                        self.handler_index
                            .entry(*wid)
                            .or_default()
                            .push((new_idx, h_idx));
                    }
                    self.slots.push(PooledSlot {
                        root_widget_id: built.root_widget_id,
                        bound_key: Some(key.clone()),
                        row_index,
                        y_px: new_y,
                        stashed: false,
                        pinned_offscreen: false,
                        look: 0,
                        bindings: built.bindings,
                        handlers: built.handlers,
                        focusables: built.focusables,
                    });
                    self.stats.slots_allocated += 1;
                    new_idx
                };

                self.key_to_slot.insert(key.clone(), slot_idx);
                // Whatever the user has left in a field belongs to another row.
                for binding in &mut self.slots[slot_idx].bindings {
                    if let PropertyTarget::TextInputText(field) = binding.target {
                        host.show_text(field, "", true);
                        binding.last_value = BoundValue::Text(Arc::from(""));
                    }
                }
                if let Some(borrowed) = table.get(&key) {
                    let _ = self.apply_slot_bindings(slot_idx, &borrowed, None, frame_state, host);
                }
                self.renew(slot_idx);
                if is_visible {
                    visual_changes += 1;
                }
            }
        }

        // Update scroll metadata on KeyedListWidget only if it changed.
        let metadata_changed = host
            .get_widget(list_widget_id)
            .and_then(|w| w.downcast::<KeyedListWidget>())
            .is_some_and(|w| {
                (w.scroll_y() - scroll_y).abs() >= 1e-6
                    || (w.total_content_height() - total_content_height).abs() >= 1e-6
            });
        if metadata_changed {
            host.edit_widget(list_widget_id, |mut w| {
                let mut list = w.downcast::<KeyedListWidget>();
                KeyedListWidget::set_scroll_metadata(&mut list, scroll_y, total_content_height);
            });
        }

        // Snapshot visible rows for key-anchored neighbor fallback on future deletions.
        self.visible_candidates = self.visible_rows_in_viewport();
        if self.anchor.key.is_none() && !table.is_empty() {
            self.capture_anchor_from_scroll_y(table);
        }

        visual_changes
    }

    fn apply_slot_bindings(
        &mut self,
        slot_idx: usize,
        row: &R::Borrowed<'_>,
        changed_columns: Option<ColumnMask>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> usize {
        let mut applied = 0usize;
        for binding in &mut self.slots[slot_idx].bindings {
            if let Some(mask) = changed_columns
                && !binding.columns.is_empty()
                && !binding.columns.intersects(mask)
            {
                continue;
            }
            self.stats.bindings.bindings_evaluated += 1;
            let new_val = (binding.eval)(row, frame_state);
            if binding.last_value == new_val {
                self.stats.bindings.bindings_skipped_equal += 1;
                continue;
            }
            let target = binding.target;
            apply_property_target(host, target, &new_val, None);
            binding.last_value = new_val;
            self.stats.bindings.record_applied(target.work_class());
            applied += 1;
        }
        if applied > 0 {
            self.renew(slot_idx);
        }
        applied
    }

    // --- For screen readers

    /// Tell the widget about up to `most` rows, those that are not drawn as well. `is_new` if nobody knows
    /// anything yet, and `has_changed` if the rows may have.
    pub(crate) fn describe(
        &mut self,
        table: &LiveTable<R>,
        most: usize,
        (is_new, has_changed): (bool, bool),
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) {
        let total = table.len();
        let old = self.described.take().filter(|_| !is_new);
        // In steps, so that a little scrolling in a very long list does not change all of them.
        let step = (most / 4).max(1);
        let visible = (self.scroll_y / self.config.row_height) as usize;
        let first = visible.saturating_sub(most / 2) / step * step;
        let first = first.min(total.saturating_sub(most));
        let count = most.min(total);
        let mut drawn: Vec<_> = (self.slots.iter())
            .filter(|slot| !slot.stashed && slot.bound_key.is_some())
            .map(|slot| (slot.row_index, slot.root_widget_id))
            .filter(|(row, _)| (first..first + count).contains(row))
            .collect();
        drawn.sort_unstable_by_key(|(row, _)| *row);
        let (content, mut nodes, old) = match old {
            Some(old) => (old.rows.content, old.nodes, Some(old.rows)),
            None => (AccessCtx::next_node_id(), HashMap::new(), None),
        };
        let same = old.filter(|old| {
            !has_changed && (old.first, old.total, old.rows.len()) == (first, total, count)
        });
        let rows = match same {
            Some(same) => same.rows,
            None => {
                let mut kept = HashMap::with_capacity(count);
                let rows = (first..first + count).filter_map(|at| {
                    let (key, row) = (table.key_at(at)?, table.at(at)?);
                    let id = nodes.remove(key).unwrap_or_else(AccessCtx::next_node_id);
                    kept.insert(key.clone(), id);
                    Some((id, self.text_of(&row, frame_state)))
                });
                let rows = Arc::new(rows.collect());
                nodes = kept;
                rows
            }
        };
        let rows = RowNodes {
            content,
            rows,
            first,
            total,
            row_height: self.config.row_height,
            placed_at: self.placed_at(),
            drawn,
        };
        self.described = Some(Described {
            nodes,
            rows: rows.clone(),
        });
        self.tell(Some(rows), is_new, host);
    }

    pub(crate) fn describe_no_more(&mut self, host: &mut MasonryHost) {
        if self.described.take().is_some() {
            self.tell(None, false, host);
        }
    }

    fn tell(&self, rows: Option<RowNodes>, is_new: bool, host: &mut MasonryHost) {
        host.edit_widget(self.widget_id, |mut widget| {
            let mut list = widget.downcast::<KeyedListWidget>();
            KeyedListWidget::describe(&mut list, rows, is_new);
        });
    }

    /// All texts of a row, from left to right.
    fn text_of(&self, row: &R::Borrowed<'_>, frame_state: &FrameStateStore) -> Arc<str> {
        let bindings = self.slots.first().map_or(&[][..], |slot| &slot.bindings);
        let mut text = String::new();
        for binding in bindings {
            if let BoundValue::Text(part) = (binding.eval)(row, frame_state)
                && !part.is_empty()
            {
                if !text.is_empty() {
                    text.push_str(", ");
                }
                text.push_str(&part);
            }
        }
        text.into()
    }

    /// Bring the row with this node to where the user can see it. Returns false if it is none of ours.
    pub(crate) fn show_node(
        &mut self,
        node: NodeId,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> bool {
        let described = self.described.as_ref();
        let Some(rows) = described.map(|it| &it.rows) else {
            return false;
        };
        let Some(at) = rows.rows.iter().position(|(id, _)| *id == node) else {
            return false;
        };
        let height = self.config.row_height;
        let top = (rows.first + at) as f64 * height;
        let end = top + height - self.viewport_height;
        if top < self.scroll_y {
            self.scroll_to_px(top, table, frame_state, host);
        } else if end > self.scroll_y {
            self.scroll_to_px(end, table, frame_state, host);
        }
        true
    }

    // --- What the layers need to know

    /// The row looks different from now on.
    fn renew(&mut self, slot_idx: usize) {
        self.last_look += 1;
        self.slots[slot_idx].look = self.last_look;
        self.needs_draw = true;
    }

    /// Something in this part of the window looks different, for example because the pointer is there.
    pub(crate) fn touch(&mut self, area: Rect, host: &MasonryHost) {
        let Some(list) = host.widget_window_rect(self.widget_id) else {
            return;
        };
        if area.x1 <= list.x0 || area.x0 >= list.x1 {
            return;
        }
        for slot_idx in 0..self.slots.len() {
            let slot = &self.slots[slot_idx];
            let top = list.y0 + slot.y_px;
            if !slot.stashed && top < area.y1 && top + self.config.row_height > area.y0 {
                self.renew(slot_idx);
            }
        }
    }

    /// The user has moved the list, and whoever shows it has done that already.
    ///
    /// `offset` counts for the content as it was in `frame`. Rows that were added above since then have
    /// moved it on, even if they are not in any frame yet.
    pub(crate) fn follow(
        &mut self,
        frame: u64,
        offset: f64,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) {
        let waiting = self.moved();
        let later = self.commits.iter().filter(|(number, _)| *number > frame);
        self.known_offset = offset + later.map(|(_, moved)| moved).sum::<f64>();
        self.scroll_to_px(self.known_offset + waiting, table, frame_state, host);
    }

    /// Every row that can be drawn, with its place in the window. Many of them are outside of the list.
    /// A hidden list has none: something else is at its place.
    pub(crate) fn row_places(&self, host: &MasonryHost) -> Option<RowPlaces<R::Key>> {
        let list = place_of(host, self.widget_id)?;
        let bound = self.slots.iter().filter(|it| !it.stashed);
        let place = |y: f64| {
            let y = list.y0 + y;
            Rect::new(list.x0, y, list.x1, y + self.config.row_height)
        };
        let rows = bound.filter_map(|slot| Some((slot.bound_key.clone()?, place(slot.y_px))));
        Some(RowPlaces {
            widget_id: self.widget_id,
            list,
            placed_at: self.placed_at(),
            rows: rows.collect(),
        })
    }

    /// Go for a moment to where the user has seen the list, and return the way back.
    pub(crate) fn visit(
        &mut self,
        frame: u64,
        offset: f64,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> Visit {
        let (known, from) = (self.known_offset, self.scroll_y);
        self.follow(frame, offset, table, frame_state, host);
        Visit {
            known,
            from,
            to: self.scroll_y,
        }
    }

    pub(crate) fn leave(
        &mut self,
        visit: Visit,
        table: &LiveTable<R>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) {
        self.known_offset = visit.known;
        // Whoever was clicked may have moved the list on purpose.
        let way = self.scroll_y - visit.to;
        self.scroll_to_px(visit.from + way, table, frame_state, host);
    }

    /// Whether the next frame may look different.
    pub(crate) fn needs_draw(&self) -> bool {
        self.needs_draw || self.moved() != 0.0
    }

    fn moved(&self) -> f64 {
        self.scroll_y - self.known_offset
    }

    pub(crate) fn rows_to_draw(&self) -> ListRows {
        let bound = self
            .slots
            .iter()
            .filter(|slot| !slot.stashed && !slot.pinned_offscreen);
        ListRows {
            widget_id: self.widget_id,
            offset: self.scroll_y,
            placed_at: self.placed_at(),
            moved: self.moved(),
            shifted: self.shifted,
            row_height: self.config.row_height,
            total: self.total_rows,
            looks: bound
                .map(|slot| (slot.row_index as i64, slot.look))
                .collect(),
        }
    }

    /// The frame has everything in it that [`rows_to_draw`](Self::rows_to_draw) has said.
    pub(crate) fn drawn(&mut self, frame: u64) {
        self.known_before = self.known_offset;
        if self.commits.len() == KNOWN_COMMITS {
            self.commits.pop_front();
        }
        self.commits.push_back((frame, self.moved()));
        self.known_offset = self.scroll_y;
        self.shifted = 0;
        self.needs_draw = false;
    }

    /// The last frame has not arrived.
    pub(crate) fn not_shown(&mut self) {
        self.known_offset = self.known_before;
        self.commits.pop_back();
        self.needs_draw = true;
    }

    /// Somebody else shows it now, and counts frames from the beginning.
    pub(crate) fn starts_again(&mut self) {
        self.commits.clear();
        self.needs_draw = true;
    }
}
