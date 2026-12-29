//! Pull-on-frame staging driver (`FrameDriver`): coalesced `Take` within a 2 ms frame budget,
//! single-version updates across all `LiveTable`s in a group, background `PreparedUpdate` swaps,
//! and click-to-displayed-frame hit mapping.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use frt_app::{
    BatchId, Bundle, BundleError, ChangeSummary, LiveTable, Preparation, Row, Version, Worker,
};
use masonry_core::accesskit::TreeUpdate;
use masonry_core::app::VisualLayerPlan;
use masonry_core::core::{Handled, PointerEvent, TextEvent, WindowEvent};
use masonry_core::dpi::PhysicalPosition;
use masonry_core::kurbo::{Point, Rect};
use masonry_core::ui_events::pointer::{PointerButtonEvent, PointerUpdate};

use crate::binding::{
    BindingTable, CommandOutbox, FrameStateId, FrameStateStore, FrameValue, LiveQueryId, RowKeyId,
    TableLookup, ToRowKeyId,
};
use crate::host::{HostSignal, MasonryHost};
use crate::layer::{BufferSource, LayerCommit, LayerCompositor, ListLayerDescriptor, ScrollRange};
use crate::list::KeyedList;
use crate::render::{CpuLayerRenderer, DirtyRectTracker, LayerBuffer, PixelRect, RasterResult};

/// Default time budget for `FrameSource::take` at the start of a frame (spec 4.3, rule 3).
pub const DEFAULT_BUNDLE_BUDGET: Duration = Duration::from_millis(2);

/// Number of recent displayed frames retained for click-to-displayed-frame hit resolution.
pub const CLICK_FRAME_HISTORY: usize = 8;

/// One live query's part inside a merged [`GroupBundle`].
#[derive(Debug, Clone)]
pub struct GroupBundlePart {
    pub query_id: LiveQueryId,
    pub bundle: Bundle,
}

/// Merged bundle covering all live queries of a group at one consistent [`Version`].
#[derive(Debug, Clone)]
pub struct GroupBundle {
    pub version: Version,
    pub parts: Vec<GroupBundlePart>,
}

/// Result of pulling changes from a [`FrameSource`] at the start of a frame.
#[derive(Debug)]
pub enum TakeOutcome {
    /// A merged bundle at a single consistent version arrived within the frame budget.
    Ready(GroupBundle),
    /// No new changes since the previous `Take`.
    NoChanges,
    /// The bundle did not arrive within the 2 ms deadline; skip data this frame so input and
    /// animations proceed without blocking, and apply on the next frame.
    TimedOut,
}

/// Headless data source driving a [`FrameDriver`] (matches `LiveGroup::Take` in `frt_ui.md#42`).
pub trait FrameSource {
    fn take(&mut self, released: &[BatchId], deadline: Duration) -> TakeOutcome;
}

/// Errors encountered while applying a [`GroupBundle`].
#[derive(Debug)]
pub enum FrameError {
    /// Parts inside one [`GroupBundle`] carried different versions (violates 1-version/frame).
    MismatchedVersion {
        expected: Version,
        query_id: LiveQueryId,
        got: Version,
    },
    /// A part referenced a [`LiveQueryId`] not registered with the driver.
    UnknownQuery(LiveQueryId),
    /// Underlying [`LiveTable`] bundle error.
    Bundle {
        query_id: LiveQueryId,
        error: BundleError,
    },
    /// CPU rasterization failed.
    Render(crate::render::RenderError),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MismatchedVersion {
                expected,
                query_id,
                got,
            } => write!(
                f,
                "bundle part for query {:?} has version {} (expected {})",
                query_id, got.0, expected.0
            ),
            Self::UnknownQuery(id) => write!(f, "unknown live query {:?}", id),
            Self::Bundle { query_id, error } => {
                write!(f, "bundle error on query {:?}: {error}", query_id)
            }
            Self::Render(err) => write!(f, "render error: {err}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Counters tracked by [`FrameDriver`] for tests and benchmarks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FrameDriverStats {
    /// Number of `notify_changed()` notifications received.
    pub change_notifications: u64,
    /// Number of `FrameSource::take()` calls issued (at most 1 per frame).
    pub take_calls: u64,
    /// Number of `GroupBundle`s applied.
    pub bundles_applied: u64,
    /// Number of `take()` calls that hit the 2 ms budget and skipped data for that frame.
    pub bundle_timeouts: u64,
    /// Number of large bundles prepared asynchronously on a worker thread.
    pub background_preparations: u64,
    /// Number of `on_frame()` calls that returned `Some(_)` (committed a frame).
    pub frames_committed: u64,
    /// Number of `on_frame()` calls that returned `None` (no visible change).
    pub frames_skipped_clean: u64,
    /// Number of pointer events remapped via the displayed-frame hit map.
    pub clicks_remapped: u64,
}

impl FrameDriverStats {
    pub fn delta_since(self, earlier: Self) -> Self {
        Self {
            change_notifications: self
                .change_notifications
                .saturating_sub(earlier.change_notifications),
            take_calls: self.take_calls.saturating_sub(earlier.take_calls),
            bundles_applied: self.bundles_applied.saturating_sub(earlier.bundles_applied),
            bundle_timeouts: self.bundle_timeouts.saturating_sub(earlier.bundle_timeouts),
            background_preparations: self
                .background_preparations
                .saturating_sub(earlier.background_preparations),
            frames_committed: self
                .frames_committed
                .saturating_sub(earlier.frames_committed),
            frames_skipped_clean: self
                .frames_skipped_clean
                .saturating_sub(earlier.frames_skipped_clean),
            clicks_remapped: self.clicks_remapped.saturating_sub(earlier.clicks_remapped),
        }
    }
}

/// Per-stage wall-clock timing breakdown recorded by [`FrameDriver::on_frame`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FrameTimings {
    /// `FrameSource::take` + `LiveTable::apply_bundle` (or prepared commit).
    pub data_apply: Duration,
    /// `BindingTable` + `KeyedList` row sync and frame-state binding application.
    pub bindings_sync: Duration,
    /// `MasonryHost::redraw()` (layout, compose, paint -> `VisualLayerPlan`, optional AccessKit).
    pub masonry_redraw: Duration,
    /// `LayerCompositor::compose_frame` (`vello_cpu` dirty-rect rasterization + `LayerCommit`).
    pub raster_and_commit: Duration,
    /// Total `FrameDriver::on_frame` wall-clock duration.
    pub total: Duration,
}

/// Output produced by [`FrameDriver::on_frame`] whenever visible UI changed.
#[derive(Debug)]
pub struct FrameOutput {
    /// Monotonic frame number supplied to `on_frame`.
    pub frame_no: u64,
    /// Display timestamp in nanoseconds supplied to `on_frame`.
    pub display_time_ns: u64,
    /// Consistent database version displayed on this frame (if any bundle has been applied).
    pub version: Option<Version>,
    /// Masonry visual layer plan produced by `redraw()`.
    pub visual_plan: VisualLayerPlan,
    /// Result of dirty-rect CPU rasterization across all changed pixel layers.
    pub raster: RasterResult,
    /// Optional AccessKit update (always `None` when `access_tree_active == false`).
    pub a11y: Option<TreeUpdate>,
    /// Incremental layer commit (`Pixels`, scrollable list layer, `External3D`, overlays, `a11y`).
    pub commit: LayerCommit,
    /// Per-stage timing breakdown for this frame.
    pub timings: FrameTimings,
}

/// Recorded window-space row rectangle for one displayed frame.
#[derive(Debug, Clone)]
pub struct FrameHitRow {
    pub query_id: LiveQueryId,
    pub row_key: RowKeyId,
    pub rect: Rect,
}

#[derive(Debug, Clone)]
struct FrameHitSnapshot {
    frame_no: u64,
    rows: Vec<FrameHitRow>,
}

/// Typed live table + optional [`KeyedList`] registered with a [`FrameDriver`].
pub struct RegisteredTable<R: Row, C> {
    query_id: LiveQueryId,
    table: LiveTable<R>,
    list: Option<KeyedList<R, C>>,
    pending_summary: Option<ChangeSummary<R::Key>>,
    preparation: Option<(Version, Preparation<R>)>,
    ready_update: Option<(Version, frt_app::PreparedUpdate<R>)>,
}

impl<R: Row, C> RegisteredTable<R, C> {
    pub fn new(query_id: LiveQueryId) -> Self {
        Self {
            query_id,
            table: LiveTable::new(),
            list: None,
            pending_summary: None,
            preparation: None,
            ready_update: None,
        }
    }

    pub fn with_list(query_id: LiveQueryId, list: KeyedList<R, C>) -> Self {
        Self {
            query_id,
            table: LiveTable::new(),
            list: Some(list),
            pending_summary: None,
            preparation: None,
            ready_update: None,
        }
    }

    pub fn table(&self) -> &LiveTable<R> {
        &self.table
    }

    pub fn list(&self) -> Option<&KeyedList<R, C>> {
        self.list.as_ref()
    }

    pub fn list_mut(&mut self) -> Option<&mut KeyedList<R, C>> {
        self.list.as_mut()
    }
}

/// Internal object-safe interface allowing [`FrameDriver`] to step heterogeneous `LiveTable<R>`s
/// together at one version per frame.
trait ManagedTable<C> {
    fn query_id(&self) -> LiveQueryId;
    fn version(&self) -> Option<Version>;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;

    fn take_released(&mut self) -> Vec<BatchId>;

    fn apply_bundle(
        &mut self,
        bundle: Bundle,
        prepare_on: Option<&Worker>,
    ) -> Result<bool, BundleError>;

    fn has_preparation(&self) -> bool;

    /// Poll a pending preparation without committing yet; returns `true` when ready (or none).
    fn poll_prepared_ready(&mut self) -> bool;

    /// Commit an already-ready preparation and return its version.
    fn commit_ready_prepared(&mut self) -> Result<Option<Version>, BundleError>;

    fn sync_ui(
        &mut self,
        bindings: &mut BindingTable<C>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
        chrome_dirty: &mut DirtyRectTracker,
        list_dirty: &mut HashMap<masonry_core::core::WidgetId, DirtyRectTracker>,
        pane_size: (u32, u32),
    ) -> usize;

    fn sync_viewport(
        &mut self,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
        list_dirty: &mut HashMap<masonry_core::core::WidgetId, DirtyRectTracker>,
        pane_size: (u32, u32),
    );

    fn list_layer_descriptor(&self) -> Option<ListLayerDescriptor>;

    fn insert_into_lookup<'a>(&'a self, lookup: &mut TableLookup<'a>);

    fn snapshot_visible_hits(&self, host: &MasonryHost, out: &mut Vec<FrameHitRow>);

    fn current_row_rect(&self, key: &RowKeyId, host: &MasonryHost) -> Option<Rect>;

    fn dispatch_list_signals(&self, signals: &[HostSignal], outbox: &mut CommandOutbox<C>);
}

impl<R, C> ManagedTable<C> for RegisteredTable<R, C>
where
    R: Row,
    R::Key: ToRowKeyId,
    C: 'static,
{
    fn query_id(&self) -> LiveQueryId {
        self.query_id
    }

    fn version(&self) -> Option<Version> {
        self.table.version()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn take_released(&mut self) -> Vec<BatchId> {
        self.table.take_released()
    }

    fn apply_bundle(
        &mut self,
        bundle: Bundle,
        prepare_on: Option<&Worker>,
    ) -> Result<bool, BundleError> {
        if let Some(worker) = prepare_on {
            let version = bundle.version;
            let prep = self.table.prepare_update(bundle, worker, || {})?;
            self.preparation = Some((version, prep));
            return Ok(true);
        }
        let summary = self.table.apply_bundle(bundle)?;
        self.pending_summary = Some(summary);
        Ok(false)
    }

    fn has_preparation(&self) -> bool {
        self.preparation.is_some() || self.ready_update.is_some()
    }

    fn poll_prepared_ready(&mut self) -> bool {
        if self.ready_update.is_some() {
            return true;
        }
        let Some((version, prep)) = self.preparation.take() else {
            return true;
        };
        match prep.try_finish() {
            Ok(update) => {
                self.ready_update = Some((version, update));
                true
            }
            Err(still_running) => {
                self.preparation = Some((version, still_running));
                false
            }
        }
    }

    fn commit_ready_prepared(&mut self) -> Result<Option<Version>, BundleError> {
        let Some((version, update)) = self.ready_update.take() else {
            return Ok(None);
        };
        let summary = self.table.commit_prepared(update)?;
        self.pending_summary = Some(summary);
        Ok(Some(version))
    }

    fn sync_ui(
        &mut self,
        bindings: &mut BindingTable<C>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
        chrome_dirty: &mut DirtyRectTracker,
        list_dirty: &mut HashMap<masonry_core::core::WidgetId, DirtyRectTracker>,
        (pane_w, pane_h): (u32, u32),
    ) -> usize {
        let Some(summary) = self.pending_summary.take() else {
            return 0;
        };
        let mut touched = bindings.apply_table_changes(
            self.query_id,
            &self.table,
            &summary,
            frame_state,
            host,
            Some((chrome_dirty, pane_w, pane_h)),
        );
        if let Some(list) = self.list.as_mut() {
            let mut pane_list_dirty = DirtyRectTracker::new();
            touched += list.sync_with_table(
                &self.table,
                Some(&summary),
                frame_state,
                host,
                Some((&mut pane_list_dirty, pane_w, pane_h)),
            );
            route_list_dirty_rects(
                list.widget_id(),
                host,
                &mut pane_list_dirty,
                list_dirty,
                pane_w,
                pane_h,
            );
        }
        touched
    }

    fn sync_viewport(
        &mut self,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
        list_dirty: &mut HashMap<masonry_core::core::WidgetId, DirtyRectTracker>,
        (pane_w, pane_h): (u32, u32),
    ) {
        if let Some(list) = self.list.as_mut() {
            let mut pane_list_dirty = DirtyRectTracker::new();
            let _ = list.sync_with_table(
                &self.table,
                None,
                frame_state,
                host,
                Some((&mut pane_list_dirty, pane_w, pane_h)),
            );
            route_list_dirty_rects(
                list.widget_id(),
                host,
                &mut pane_list_dirty,
                list_dirty,
                pane_w,
                pane_h,
            );
        }
    }

    fn list_layer_descriptor(&self) -> Option<ListLayerDescriptor> {
        let list = self.list.as_ref()?;
        let (min_y, max_y) = list.materialized_scroll_range();
        Some(ListLayerDescriptor {
            query_id: self.query_id,
            widget_id: list.widget_id(),
            overscan_screens: list.overscan_screens(),
            scroll_range: ScrollRange {
                min_y,
                max_y,
                current_y: list.scroll_y(),
            },
        })
    }

    fn insert_into_lookup<'a>(&'a self, lookup: &mut TableLookup<'a>) {
        lookup.insert(self.query_id, &self.table);
    }

    fn snapshot_visible_hits(&self, host: &MasonryHost, out: &mut Vec<FrameHitRow>) {
        let Some(list) = self.list.as_ref() else {
            return;
        };
        for (key, rect) in list.visible_row_window_rects(host) {
            out.push(FrameHitRow {
                query_id: self.query_id,
                row_key: key.to_row_key_id(),
                rect,
            });
        }
    }

    fn current_row_rect(&self, target_key: &RowKeyId, host: &MasonryHost) -> Option<Rect> {
        let list = self.list.as_ref()?;
        for (key, rect) in list.visible_row_window_rects(host) {
            if &key.to_row_key_id() == target_key {
                return Some(rect);
            }
        }
        None
    }

    fn dispatch_list_signals(&self, signals: &[HostSignal], outbox: &mut CommandOutbox<C>) {
        if let Some(list) = self.list.as_ref() {
            list.dispatch_signals(signals, outbox);
        }
    }
}

/// Pull-on-frame driver orchestrating [`MasonryHost`], [`BindingTable`], [`KeyedList`]s,
/// [`DirtyRectTracker`], [`CpuLayerRenderer`], and displayed-frame click mapping.
pub struct FrameDriver<C: 'static> {
    host: MasonryHost,
    bindings: BindingTable<C>,
    frame_state: FrameStateStore,
    tables: Vec<Box<dyn ManagedTable<C>>>,
    table_indices: HashMap<LiveQueryId, usize>,
    dirty: DirtyRectTracker,
    list_dirty: HashMap<masonry_core::core::WidgetId, DirtyRectTracker>,
    compositor: LayerCompositor,
    viewport_resized: bool,
    worker: Option<Worker>,
    bundle_budget: Duration,
    pending_data: bool,
    pending_frame_states: Vec<FrameStateId>,
    displayed_version: Option<Version>,
    last_frame_no: Option<u64>,
    hit_history: VecDeque<FrameHitSnapshot>,
    /// Tracks active pointer remap between Down -> Move -> Up for a click started on frame N.
    active_pointer_remap: Option<(f64, f64)>,
    stats: FrameDriverStats,
}

impl<C: 'static> FrameDriver<C> {
    /// Construct a new [`FrameDriver`] around `host`, `bindings`, and `renderer`.
    pub fn new(host: MasonryHost, bindings: BindingTable<C>, renderer: CpuLayerRenderer) -> Self {
        let size = host.size();
        let clear_color = renderer.clear_color();
        let mut dirty = DirtyRectTracker::new();
        dirty.mark_full();
        Self {
            host,
            bindings,
            frame_state: FrameStateStore::new(),
            tables: Vec::new(),
            table_indices: HashMap::new(),
            dirty,
            list_dirty: HashMap::new(),
            compositor: LayerCompositor::new(size.width, size.height, clear_color),
            viewport_resized: false,
            worker: None,
            bundle_budget: DEFAULT_BUNDLE_BUDGET,
            pending_data: false,
            pending_frame_states: Vec::new(),
            displayed_version: None,
            last_frame_no: None,
            hit_history: VecDeque::with_capacity(CLICK_FRAME_HISTORY),
            active_pointer_remap: None,
            stats: FrameDriverStats::default(),
        }
    }

    /// Enable background worker preparation for large bundles (`Bundle::is_large()`).
    pub fn with_worker(mut self, worker: Worker) -> Self {
        self.worker = Some(worker);
        self
    }

    /// Override the bundle pull budget (defaults to [`DEFAULT_BUNDLE_BUDGET`] = 2 ms).
    pub fn with_bundle_budget(mut self, budget: Duration) -> Self {
        self.bundle_budget = budget;
        self
    }

    /// Register a [`LiveTable<R>`] without an attached list (e.g. a `COUNT(*)` query or detail row).
    pub fn register_table<R>(&mut self, query_id: LiveQueryId)
    where
        R: Row,
        R::Key: ToRowKeyId,
    {
        let idx = self.tables.len();
        self.tables
            .push(Box::new(RegisteredTable::<R, C>::new(query_id)));
        self.table_indices.insert(query_id, idx);
    }

    /// Register a [`LiveTable<R>`] paired with a [`KeyedList<R, C>`].
    pub fn register_list<R>(&mut self, list: KeyedList<R, C>)
    where
        R: Row,
        R::Key: ToRowKeyId,
    {
        let query_id = list.query_id();
        let idx = self.tables.len();
        self.tables
            .push(Box::new(RegisteredTable::<R, C>::with_list(query_id, list)));
        self.table_indices.insert(query_id, idx);
    }

    /// Borrow a registered [`LiveTable<R>`] by `query_id`.
    pub fn table<R>(&self, query_id: LiveQueryId) -> Option<&LiveTable<R>>
    where
        R: Row,
        R::Key: ToRowKeyId,
    {
        let &idx = self.table_indices.get(&query_id)?;
        let reg = self.tables[idx]
            .as_any()
            .downcast_ref::<RegisteredTable<R, C>>()?;
        Some(reg.table())
    }

    /// Borrow a registered [`KeyedList<R, C>`] by `query_id`.
    pub fn list<R>(&self, query_id: LiveQueryId) -> Option<&KeyedList<R, C>>
    where
        R: Row,
        R::Key: ToRowKeyId,
    {
        let &idx = self.table_indices.get(&query_id)?;
        let reg = self.tables[idx]
            .as_any()
            .downcast_ref::<RegisteredTable<R, C>>()?;
        reg.list()
    }

    /// Scroll a registered [`KeyedList<R, C>`] by `delta_y` pixels.
    pub fn scroll_list_by<R>(&mut self, query_id: LiveQueryId, delta_y: f64)
    where
        R: Row,
        R::Key: ToRowKeyId,
    {
        let Some(&idx) = self.table_indices.get(&query_id) else {
            return;
        };
        let size = self.host.size();
        let (w, h) = (size.width, size.height);
        if let Some(reg) = self.tables[idx]
            .as_any_mut()
            .downcast_mut::<RegisteredTable<R, C>>()
            && let Some(list) = reg.list.as_mut()
        {
            let mut pane_list_dirty = DirtyRectTracker::new();
            list.scroll_by(
                delta_y,
                &reg.table,
                &self.frame_state,
                &mut self.host,
                Some((&mut pane_list_dirty, w, h)),
            );
            route_list_dirty_rects(
                list.widget_id(),
                &self.host,
                &mut pane_list_dirty,
                &mut self.list_dirty,
                w,
                h,
            );
        }
    }

    /// Scroll a registered [`KeyedList<R, C>`] to `row_index`.
    pub fn scroll_list_to_row<R>(&mut self, query_id: LiveQueryId, row_index: usize)
    where
        R: Row,
        R::Key: ToRowKeyId,
    {
        let Some(&idx) = self.table_indices.get(&query_id) else {
            return;
        };
        let size = self.host.size();
        let (w, h) = (size.width, size.height);
        if let Some(reg) = self.tables[idx]
            .as_any_mut()
            .downcast_mut::<RegisteredTable<R, C>>()
            && let Some(list) = reg.list.as_mut()
        {
            let mut pane_list_dirty = DirtyRectTracker::new();
            list.scroll_to_row(
                row_index,
                &reg.table,
                &self.frame_state,
                &mut self.host,
                Some((&mut pane_list_dirty, w, h)),
            );
            route_list_dirty_rects(
                list.widget_id(),
                &self.host,
                &mut pane_list_dirty,
                &mut self.list_dirty,
                w,
                h,
            );
        }
    }

    /// Signal from the store (`Viewer::Changed`) that changes are waiting.
    ///
    /// Does NOT touch any `LiveTable` or Masonry widget; sets `pending_data = true` so the next
    /// [`on_frame`](Self::on_frame) pulls one merged bundle.
    pub fn notify_changed(&mut self) {
        self.pending_data = true;
        self.stats.change_notifications += 1;
    }

    /// True if data changes or visual redraws are waiting for the next frame.
    pub fn frame_requested(&self) -> bool {
        self.pending_data
            || !self.pending_frame_states.is_empty()
            || self.host.needs_redraw()
            || !self.dirty.is_empty()
            || self.list_dirty.values().any(|t| !t.is_empty())
            || self.viewport_resized
            || self.tables.iter().any(|t| t.has_preparation())
    }

    /// Update a frame-state value; affected bindings run on the next frame without touching
    /// any `LiveTable`.
    pub fn set_frame_state(&mut self, id: FrameStateId, value: FrameValue) -> bool {
        if self.frame_state.set(id, value) {
            if !self.pending_frame_states.contains(&id) {
                self.pending_frame_states.push(id);
            }
            true
        } else {
            false
        }
    }

    pub fn host(&self) -> &MasonryHost {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut MasonryHost {
        &mut self.host
    }

    pub fn bindings(&self) -> &BindingTable<C> {
        &self.bindings
    }

    pub fn buffer(&self) -> &LayerBuffer {
        self.compositor.chrome_buffer()
    }

    pub fn compositor(&self) -> &LayerCompositor {
        &self.compositor
    }

    /// Draw into other buffers from now on. The next frame has everything in it.
    pub fn use_buffers(&mut self, source: Box<dyn BufferSource>) {
        self.compositor.use_buffers(source);
        self.draw_again();
    }

    /// The last frame did not arrive, so the next one has everything in it.
    pub fn draw_again(&mut self) {
        self.dirty.mark_full();
        self.compositor.on_resize();
        self.viewport_resized = true;
    }

    /// Total memory in bytes held by all persistent CPU RGBA8 layer buffers.
    pub fn total_pixel_buffer_bytes(&self) -> usize {
        self.compositor.total_pixel_buffer_bytes()
    }

    pub fn displayed_version(&self) -> Option<Version> {
        self.displayed_version
    }

    /// Return the current version of every registered live table in this group.
    pub fn table_versions(&self) -> Vec<(LiveQueryId, Option<Version>)> {
        self.tables
            .iter()
            .map(|t| (t.query_id(), t.version()))
            .collect()
    }

    pub fn last_frame_no(&self) -> Option<u64> {
        self.last_frame_no
    }

    pub fn stats(&self) -> FrameDriverStats {
        self.stats
    }

    /// Handle a window event (resize, rescale, AccessKit toggle, animation frame).
    pub fn on_window_event(&mut self, event: WindowEvent) -> Handled {
        if matches!(event, WindowEvent::Resize(_) | WindowEvent::Rescale(_)) {
            self.dirty.mark_full();
            self.compositor.on_resize();
            self.viewport_resized = true;
        }
        self.host.handle_window_event(event)
    }

    /// Handle a text or IME event and dispatch resulting commands into `outbox`.
    pub fn on_text_event(&mut self, event: TextEvent, outbox: &mut CommandOutbox<C>) -> Handled {
        let handled = self.host.handle_text_event(event);
        self.drain_commands_and_dirty_focused(outbox);
        handled
    }

    /// Resolve which list row was at `logical_point` on `displayed_frame` (using the 8-frame
    /// history ring buffer, falling back to the most recent frame if older than 8 frames).
    pub fn resolve_row_hit(
        &self,
        displayed_frame: u64,
        logical_point: Point,
    ) -> Option<(LiveQueryId, RowKeyId, Rect)> {
        let snapshot = self
            .hit_history
            .iter()
            .rev()
            .find(|s| s.frame_no == displayed_frame)
            .or_else(|| self.hit_history.back())?;
        snapshot
            .rows
            .iter()
            .find(|r| r.rect.contains(logical_point))
            .map(|r| (r.query_id, r.row_key.clone(), r.rect))
    }

    /// Deliver a pointer event tagged with the `displayed_frame` that the user saw (spec 4.3,
    /// rule 4).
    ///
    /// If the pointer hit a list row on `displayed_frame` and that row has since shifted to a new
    /// screen position, the pointer event coordinates are remapped onto the row's current position
    /// so the user hits the exact row they saw — never an unrelated row that moved underneath.
    ///
    /// Returns the resolved `(LiveQueryId, RowKeyId)` if the pointer targeted a list row.
    pub fn on_pointer_event(
        &mut self,
        displayed_frame: u64,
        event: PointerEvent,
        outbox: &mut CommandOutbox<C>,
    ) -> Option<(LiveQueryId, RowKeyId)> {
        let scale = self.host.scale_factor();
        let phys_pos = pointer_position(&event);

        let mut resolved_hit = None;
        let mapped_event = match (&event, phys_pos) {
            (PointerEvent::Down(_), Some(pos)) => {
                let logical = Point::new(pos.x / scale, pos.y / scale);
                if let Some((qid, row_key, old_rect)) =
                    self.resolve_row_hit(displayed_frame, logical)
                {
                    resolved_hit = Some((qid, row_key.clone()));
                    let idx = self.table_indices[&qid];
                    if let Some(curr_rect) = self.tables[idx].current_row_rect(&row_key, &self.host)
                    {
                        let dx = (curr_rect.x0 - old_rect.x0) * scale;
                        let dy = (curr_rect.y0 - old_rect.y0) * scale;
                        if dx.abs() > 0.5 || dy.abs() > 0.5 {
                            self.stats.clicks_remapped += 1;
                            self.active_pointer_remap = Some((dx, dy));
                            // Ensure Masonry's hover target is updated to the remapped row first.
                            let move_ev = synthetic_move_from_button(&event, dx, dy);
                            self.host.handle_pointer_event(move_ev);
                            Some(translate_pointer_event(event, dx, dy))
                        } else {
                            self.active_pointer_remap = None;
                            Some(event)
                        }
                    } else {
                        // The row the user saw is no longer visible (removed or scrolled off):
                        // do NOT accidentally click whichever different row now occupies (x, y).
                        self.active_pointer_remap = None;
                        None
                    }
                } else {
                    self.active_pointer_remap = None;
                    Some(event)
                }
            }
            (PointerEvent::Up(_), _) => {
                let remap = self.active_pointer_remap.take();
                if let Some(pos) = phys_pos {
                    let logical = Point::new(pos.x / scale, pos.y / scale);
                    if let Some((qid, row_key, _)) = self.resolve_row_hit(displayed_frame, logical)
                    {
                        resolved_hit = Some((qid, row_key));
                    }
                }
                match remap {
                    Some((dx, dy)) => Some(translate_pointer_event(event, dx, dy)),
                    None => Some(event),
                }
            }
            (PointerEvent::Move(_), _) => match self.active_pointer_remap {
                Some((dx, dy)) => Some(translate_pointer_event(event, dx, dy)),
                None => Some(event),
            },
            _ => Some(event),
        };

        if let Some(ev) = mapped_event {
            let was_dirty = self.host.needs_redraw();
            self.host.handle_pointer_event(ev);
            self.drain_commands_and_dirty_focused(outbox);
            if !was_dirty && self.host.needs_redraw() {
                let size = self.host.size();
                if let Some((qid, ref row_key)) = resolved_hit {
                    if let Some(&idx) = self.table_indices.get(&qid)
                        && let Some(desc) = self.tables[idx].list_layer_descriptor()
                        && let Some(rect) = self.tables[idx].current_row_rect(row_key, &self.host)
                    {
                        let mut tmp = DirtyRectTracker::new();
                        tmp.mark_logical_rect(rect, scale, size.width, size.height);
                        route_list_dirty_rects(
                            desc.widget_id,
                            &self.host,
                            &mut tmp,
                            &mut self.list_dirty,
                            size.width,
                            size.height,
                        );
                    }
                } else if let Some(pos) = phys_pos {
                    let hover_rect = Rect::new(
                        (pos.x / scale) - 32.0,
                        (pos.y / scale) - 32.0,
                        (pos.x / scale) + 32.0,
                        (pos.y / scale) + 32.0,
                    );
                    self.dirty
                        .mark_logical_rect(hover_rect, scale, size.width, size.height);
                }
            }
        }
        resolved_hit
    }

    /// Execute one frame tick:
    /// 1. Check finished background `PreparedUpdate`s or pull one merged [`GroupBundle`] within
    ///    the 2 ms budget (if `pending_data`).
    /// 2. Apply all parts at one consistent [`Version`] before running any binding or list sync.
    /// 3. Run only bindings whose visible row key + `ColumnMask` changed (plus changed frame state).
    /// 4. If nothing visible changed, return `Ok(None)` (0 redraws, 0 pixels, 0 committed frames).
    /// 5. Otherwise redraw, rasterize ONLY dirty rects via `vello_cpu`, record displayed-frame
    ///    hit geometry into the 8-frame ring buffer, and return `Ok(Some(FrameOutput))`.
    pub fn on_frame(
        &mut self,
        frame_no: u64,
        display_time_ns: u64,
        source: &mut impl FrameSource,
    ) -> Result<Option<FrameOutput>, FrameError> {
        let t_start = Instant::now();
        let size = self.host.size();
        let (w, h) = (size.width, size.height);
        let mut applied_any_data = false;

        // 1a. Check if a background preparation group is in progress; commit ONLY once EVERY
        // table in the group has finished so 1-version/frame always holds across all tables.
        let any_preparing = self.tables.iter().any(|t| t.has_preparation());
        if any_preparing {
            let mut all_ready = true;
            for table in &mut self.tables {
                if !table.poll_prepared_ready() {
                    all_ready = false;
                }
            }
            if all_ready {
                let mut committed_version = None;
                for table in &mut self.tables {
                    if let Some(ver) =
                        table
                            .commit_ready_prepared()
                            .map_err(|error| FrameError::Bundle {
                                query_id: table.query_id(),
                                error,
                            })?
                    {
                        committed_version = Some(ver);
                        applied_any_data = true;
                    }
                }
                if let Some(ver) = committed_version {
                    self.displayed_version = Some(ver);
                    self.stats.bundles_applied += 1;
                }
            }
        } else if self.pending_data {
            // 1b. Pull at most ONE merged bundle within the 2 ms budget.
            let mut released = Vec::new();
            for table in &mut self.tables {
                released.extend(table.take_released());
            }
            self.stats.take_calls += 1;
            match source.take(&released, self.bundle_budget) {
                TakeOutcome::Ready(group_bundle) => {
                    self.pending_data = false;
                    // Validate single-version invariant across every part BEFORE touching any table.
                    for part in &group_bundle.parts {
                        if part.bundle.version != group_bundle.version {
                            return Err(FrameError::MismatchedVersion {
                                expected: group_bundle.version,
                                query_id: part.query_id,
                                got: part.bundle.version,
                            });
                        }
                        if !self.table_indices.contains_key(&part.query_id) {
                            return Err(FrameError::UnknownQuery(part.query_id));
                        }
                    }

                    // If ANY part is large and we have a worker, prepare ALL parts on the worker
                    // so the entire group commits atomically at one version.
                    let use_worker = if group_bundle.parts.iter().any(|p| p.bundle.is_large()) {
                        self.worker.as_ref()
                    } else {
                        None
                    };

                    let mut started_background = false;
                    for part in group_bundle.parts {
                        let idx = self.table_indices[&part.query_id];
                        let preparing = self.tables[idx]
                            .apply_bundle(part.bundle, use_worker)
                            .map_err(|error| FrameError::Bundle {
                                query_id: part.query_id,
                                error,
                            })?;
                        if preparing {
                            started_background = true;
                        }
                    }

                    if started_background {
                        self.stats.background_preparations += 1;
                    } else {
                        self.displayed_version = Some(group_bundle.version);
                        self.stats.bundles_applied += 1;
                        applied_any_data = true;
                    }
                }
                TakeOutcome::NoChanges => {
                    self.pending_data = false;
                }
                TakeOutcome::TimedOut => {
                    // Leave `pending_data = true` so the next frame retries, while input and
                    // animations in THIS frame proceed immediately without blocking.
                    self.stats.bundle_timeouts += 1;
                }
            }
        }

        let t_after_data = Instant::now();

        // 2. Sync all tables' bindings & virtualized lists now that EVERY table is at the same Version.
        if applied_any_data {
            for table in &mut self.tables {
                let _ = table.sync_ui(
                    &mut self.bindings,
                    &self.frame_state,
                    &mut self.host,
                    &mut self.dirty,
                    &mut self.list_dirty,
                    (w, h),
                );
            }
        } else if self.viewport_resized {
            for table in &mut self.tables {
                table.sync_viewport(
                    &self.frame_state,
                    &mut self.host,
                    &mut self.list_dirty,
                    (w, h),
                );
            }
        }
        self.viewport_resized = false;

        // 3. Apply any pending frame-state bindings without mutating LiveTables.
        if !self.pending_frame_states.is_empty() {
            let changed_ids = std::mem::take(&mut self.pending_frame_states);
            let mut lookup = TableLookup::new();
            for table in &self.tables {
                table.insert_into_lookup(&mut lookup);
            }
            let _ = self.bindings.apply_frame_state_changes(
                &changed_ids,
                &lookup,
                &self.frame_state,
                &mut self.host,
                Some((&mut self.dirty, w, h)),
            );
        }
        let t_after_bindings = Instant::now();

        // 4. Rule 6: No change, no frame (0 redraws, 0 pixels, 0 LayerCommits).
        let any_list_dirty = self.list_dirty.values().any(|t| !t.is_empty());
        let needs_visual = !self.compositor.is_initialized()
            || self.host.needs_redraw()
            || !self.dirty.is_empty()
            || any_list_dirty;
        if !needs_visual {
            self.stats.frames_skipped_clean += 1;
            return Ok(None);
        }

        // 5. Redraw Masonry and compose incremental `LayerCommit` (chrome + list layers + External3D
        // + overlay subwindows + gated AccessKit).
        let (visual_plan, a11y_raw) = self.host.redraw();
        let t_after_redraw = Instant::now();
        let list_descriptors: Vec<ListLayerDescriptor> = self
            .tables
            .iter()
            .filter_map(|t| t.list_layer_descriptor())
            .collect();
        let external_3d = self.bindings.external_3d_widgets();

        let (commit, raster) = self
            .compositor
            .compose_frame(
                frame_no,
                &self.host,
                &visual_plan,
                a11y_raw,
                &mut self.dirty,
                &mut self.list_dirty,
                &list_descriptors,
                external_3d,
            )
            .map_err(FrameError::Render)?;
        let t_after_raster = Instant::now();

        let committed_anything =
            !commit.changed.is_empty() || !commit.removed.is_empty() || commit.a11y.is_some();
        if !committed_anything {
            self.stats.frames_skipped_clean += 1;
            return Ok(None);
        }

        self.host.record_raster_stats(
            raster.rasterized_pixels,
            raster.changed_areas.len() as u64,
            true,
        );

        // Record displayed-frame row geometry into the 8-frame ring buffer.
        let mut hit_rows = Vec::new();
        for table in &self.tables {
            table.snapshot_visible_hits(&self.host, &mut hit_rows);
        }
        if self.hit_history.len() == CLICK_FRAME_HISTORY {
            self.hit_history.pop_front();
        }
        self.hit_history.push_back(FrameHitSnapshot {
            frame_no,
            rows: hit_rows,
        });

        self.last_frame_no = Some(frame_no);
        self.stats.frames_committed += 1;

        let t_end = Instant::now();
        let timings = FrameTimings {
            data_apply: t_after_data.saturating_duration_since(t_start),
            bindings_sync: t_after_bindings.saturating_duration_since(t_after_data),
            masonry_redraw: t_after_redraw.saturating_duration_since(t_after_bindings),
            raster_and_commit: t_after_raster.saturating_duration_since(t_after_redraw),
            total: t_end.saturating_duration_since(t_start),
        };

        let a11y_present = commit.a11y.clone();
        Ok(Some(FrameOutput {
            frame_no,
            display_time_ns,
            version: self.displayed_version,
            visual_plan,
            raster,
            a11y: a11y_present,
            commit,
            timings,
        }))
    }

    fn drain_commands_and_dirty_focused(&mut self, outbox: &mut CommandOutbox<C>) {
        let signals = self.host.take_signals();
        self.bindings.dispatch_signals(&signals, outbox);
        for table in &self.tables {
            table.dispatch_list_signals(&signals, outbox);
        }
        if self.host.needs_redraw()
            && let Some(focused) = self.host.focused_widget()
            && let Some(rect) = self.host.widget_bounding_box(focused)
        {
            let size = self.host.size();
            let scale = self.host.scale_factor();
            let mut routed = false;
            for table in &self.tables {
                if let Some(desc) = table.list_layer_descriptor()
                    && let Some(list_rect) = self.host.widget_window_rect(desc.widget_id)
                    && list_rect.contains(rect.center())
                {
                    let mut pane_tmp = DirtyRectTracker::new();
                    pane_tmp.mark_logical_rect(rect, scale, size.width, size.height);
                    route_list_dirty_rects(
                        desc.widget_id,
                        &self.host,
                        &mut pane_tmp,
                        &mut self.list_dirty,
                        size.width,
                        size.height,
                    );
                    routed = true;
                    break;
                }
            }
            if !routed {
                self.dirty
                    .mark_logical_rect(rect, scale, size.width, size.height);
            }
        }
    }
}

fn route_list_dirty_rects(
    list_widget_id: masonry_core::core::WidgetId,
    host: &MasonryHost,
    pane_dirty: &mut DirtyRectTracker,
    list_dirty: &mut HashMap<masonry_core::core::WidgetId, DirtyRectTracker>,
    pane_w: u32,
    pane_h: u32,
) {
    if pane_dirty.is_empty() {
        return;
    }
    let scale = host.scale_factor();
    let list_rect = host.widget_window_rect(list_widget_id).unwrap_or_else(|| {
        Rect::new(
            0.0,
            0.0,
            f64::from(pane_w) / scale,
            f64::from(pane_h) / scale,
        )
    });
    let lx0 = (list_rect.x0 * scale).floor().max(0.0) as u32;
    let ly0 = (list_rect.y0 * scale).floor().max(0.0) as u32;
    let lw = (list_rect.width() * scale).round().max(1.0) as u32;
    let lh = (list_rect.height() * scale).round().max(1.0) as u32;

    let tracker = list_dirty.entry(list_widget_id).or_default();
    for px in pane_dirty.take(pane_w, pane_h) {
        let ix0 = px.x0.max(lx0);
        let iy0 = px.y0.max(ly0);
        let ix1 = px.x1.min(lx0 + lw);
        let iy1 = px.y1.min(ly0 + lh);
        if ix1 > ix0 && iy1 > iy0 {
            tracker.mark_exact_pixel_rect(
                PixelRect {
                    x0: ix0 - lx0,
                    y0: iy0 - ly0,
                    x1: ix1 - lx0,
                    y1: iy1 - ly0,
                },
                lw,
                lh,
            );
        }
    }
}

fn pointer_position(event: &PointerEvent) -> Option<PhysicalPosition<f64>> {
    match event {
        PointerEvent::Down(PointerButtonEvent { state, .. })
        | PointerEvent::Up(PointerButtonEvent { state, .. })
        | PointerEvent::Move(PointerUpdate { current: state, .. }) => Some(state.position),
        _ => None,
    }
}

fn translate_pointer_event(mut event: PointerEvent, dx: f64, dy: f64) -> PointerEvent {
    match &mut event {
        PointerEvent::Down(ev) | PointerEvent::Up(ev) => {
            ev.state.position.x += dx;
            ev.state.position.y += dy;
        }
        PointerEvent::Move(ev) => {
            ev.current.position.x += dx;
            ev.current.position.y += dy;
            for p in &mut ev.coalesced {
                p.position.x += dx;
                p.position.y += dy;
            }
            for p in &mut ev.predicted {
                p.position.x += dx;
                p.position.y += dy;
            }
        }
        _ => {}
    }
    event
}

fn synthetic_move_from_button(event: &PointerEvent, dx: f64, dy: f64) -> PointerEvent {
    match event {
        PointerEvent::Down(ev) | PointerEvent::Up(ev) => {
            let mut state = ev.state.clone();
            state.position.x += dx;
            state.position.y += dy;
            PointerEvent::Move(PointerUpdate {
                pointer: ev.pointer,
                current: state,
                coalesced: Vec::new(),
                predicted: Vec::new(),
            })
        }
        other => other.clone(),
    }
}

/// In-memory coalescing [`FrameSource`] useful for headless tests, simulations, and benchmarks.
///
/// Multiple commits pushed between two frames are merged into a single [`GroupBundle`] delivered
/// on the next `take()`, and an optional simulated latency triggers [`TakeOutcome::TimedOut`]
/// whenever it exceeds the frame's `deadline`.
#[derive(Debug, Default)]
pub struct CoalescingFrameSource {
    pending: Option<GroupBundle>,
    simulated_delay: Duration,
    released_log: Vec<BatchId>,
    take_count: u64,
}

impl CoalescingFrameSource {
    pub fn new() -> Self {
        Self::default()
    }

    /// Configure a simulated delivery latency (if `> deadline`, `take()` returns `TimedOut`
    /// without blocking and retains the pending bundle for the next frame).
    pub fn set_simulated_delay(&mut self, delay: Duration) {
        self.simulated_delay = delay;
    }

    /// Push a bundle part into the pending group bundle, merging multiple deltas for the same
    /// `query_id` into one bundle at the newest `Version` (models store-side commit coalescing).
    pub fn push_commit(&mut self, version: Version, parts: Vec<GroupBundlePart>) {
        match &mut self.pending {
            None => {
                self.pending = Some(GroupBundle { version, parts });
            }
            Some(existing) => {
                existing.version = version;
                for incoming in parts {
                    if let Some(prev) = existing
                        .parts
                        .iter_mut()
                        .find(|p| p.query_id == incoming.query_id)
                    {
                        merge_bundles(&mut prev.bundle, incoming.bundle);
                    } else {
                        existing.parts.push(incoming);
                    }
                }
                // Stamp every part with the merged group's consistent latest version.
                for part in &mut existing.parts {
                    part.bundle.version = version;
                }
            }
        }
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn take_count(&self) -> u64 {
        self.take_count
    }

    pub fn released_batches(&self) -> &[BatchId] {
        &self.released_log
    }
}

impl FrameSource for CoalescingFrameSource {
    fn take(&mut self, released: &[BatchId], deadline: Duration) -> TakeOutcome {
        self.take_count += 1;
        self.released_log.extend_from_slice(released);
        if self.pending.is_none() {
            return TakeOutcome::NoChanges;
        }
        if self.simulated_delay > deadline {
            return TakeOutcome::TimedOut;
        }
        match self.pending.take() {
            Some(bundle) => TakeOutcome::Ready(bundle),
            None => TakeOutcome::NoChanges,
        }
    }
}

fn merge_bundles(dest: &mut Bundle, incoming: Bundle) {
    use frt_app::Change;
    dest.version = incoming.version;
    match (&mut dest.change, incoming.change) {
        (Change::Delta(a), Change::Delta(mut b)) => {
            a.append(&mut b);
        }
        // Snapshot or Reset supersedes earlier deltas/snapshots; Delta after Snapshot stays
        // consistent if we simply append to snapshot or replace. For Snapshot + Delta we convert
        // snapshot batches + delta weights into one Snapshot (LiveTable::from_snapshot sums weights!).
        (Change::Snapshot(a), Change::Delta(mut b)) => {
            a.append(&mut b);
        }
        (_, replacement) => {
            dest.change = replacement;
        }
    }
}
