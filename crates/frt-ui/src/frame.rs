//! Pull-on-frame staging driver (`FrameDriver`): coalesced `Take` within a 2 ms frame budget,
//! single-version updates across all `LiveTable`s in a group, background `PreparedUpdate` swaps,
//! and click-to-displayed-frame hit mapping.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use frt_app::{
    BatchId, Bundle, BundleError, ChangeSummary, LiveTable, Preparation, Row, Version, Worker,
};
use masonry_core::accesskit::{ActionRequest, NodeId, TreeUpdate};
use masonry_core::app::VisualLayerPlan;
use masonry_core::core::{Handled, PointerEvent, SubwindowId, TextEvent, WidgetId, WindowEvent};
use masonry_core::dpi::PhysicalPosition;
use masonry_core::kurbo::{Point, Rect, Vec2};
use masonry_core::ui_events::pointer::{PointerButtonEvent, PointerUpdate};

use crate::access::{MAX_ROWS, MAX_ROWS_OF_LIST};
use crate::binding::{
    BindingTable, CommandOutbox, FrameStateId, FrameStateStore, FrameValue, LiveQueryId, RowKeyId,
    TableLookup, ToRowKeyId,
};
use crate::host::{HostSignal, MasonryHost};
use crate::layer::{BufferSource, LayerCommit, LayerCompositor, LayerId};
use crate::list::{KeyedList, Visit};
use crate::looks::Looks;
use crate::pages::ListRows;
use crate::render::{CpuLayerRenderer, DirtyRectTracker, LayerBuffer, RasterResult};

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
    /// Ask for everything that has changed, without waiting, so that it is there when the frame begins.
    /// Returns whether the next `take` may find something. Asking again before that does nothing.
    fn ask(&mut self, released: &[BatchId]) -> bool;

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
    lists: Vec<FrameHitList>,
}

/// Where the rows of a list were. Those outside of it count as well: the user may have moved them into
/// it without the app.
#[derive(Debug, Clone)]
struct FrameHitList {
    widget_id: WidgetId,
    area: Rect,
    /// The offset at which the rows have these places.
    placed_at: f64,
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
        pane_size: (u32, u32),
    ) -> usize;

    fn sync_viewport(&mut self, frame_state: &FrameStateStore, host: &mut MasonryHost);

    fn list_rows(&self) -> Option<ListRows>;

    fn list_needs_draw(&self) -> bool;

    fn list_drawn(&mut self, frame: u64);

    fn list_not_shown(&mut self);

    fn list_starts_again(&mut self);

    /// Something of the list looks different in this part of the window.
    fn touch_list(&mut self, area: Rect, host: &MasonryHost);

    /// See [`KeyedList::describe`].
    fn describe_list(
        &mut self,
        most: usize,
        news: (bool, bool),
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    );

    fn describe_no_more(&mut self, host: &mut MasonryHost);

    fn show_node(
        &mut self,
        node: NodeId,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> bool;

    /// Whoever shows the list has moved it. Returns false if it is another one.
    fn follow_list(
        &mut self,
        widget: WidgetId,
        frame: u64,
        offset: f64,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> bool;

    fn insert_into_lookup<'a>(&'a self, lookup: &mut TableLookup<'a>);

    fn hits(&self, host: &MasonryHost) -> Option<FrameHitList>;

    fn visit(
        &mut self,
        widget: WidgetId,
        frame: u64,
        offset: f64,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> Option<Visit>;

    fn leave(&mut self, visit: Visit, frame_state: &FrameStateStore, host: &mut MasonryHost);

    /// Where the row is now, and the list that shows it. None if nobody can see the row.
    fn current_row_rect(&self, key: &RowKeyId, host: &MasonryHost) -> Option<(Rect, Rect)>;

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
            touched += list.sync_with_table(&self.table, Some(&summary), frame_state, host);
        }
        touched
    }

    fn sync_viewport(&mut self, frame_state: &FrameStateStore, host: &mut MasonryHost) {
        if let Some(list) = self.list.as_mut() {
            let _ = list.sync_with_table(&self.table, None, frame_state, host);
        }
    }

    fn list_rows(&self) -> Option<ListRows> {
        self.list.as_ref().map(KeyedList::rows_to_draw)
    }

    fn list_needs_draw(&self) -> bool {
        self.list.as_ref().is_some_and(KeyedList::needs_draw)
    }

    fn list_drawn(&mut self, frame: u64) {
        if let Some(list) = &mut self.list {
            list.drawn(frame);
        }
    }

    fn list_not_shown(&mut self) {
        if let Some(list) = &mut self.list {
            list.not_shown();
        }
    }

    fn list_starts_again(&mut self) {
        if let Some(list) = &mut self.list {
            list.starts_again();
        }
    }

    fn touch_list(&mut self, area: Rect, host: &MasonryHost) {
        if let Some(list) = &mut self.list {
            list.touch(area, host);
        }
    }

    fn follow_list(
        &mut self,
        widget: WidgetId,
        frame: u64,
        offset: f64,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> bool {
        let list = self.list.as_mut();
        let Some(list) = list.filter(|list| list.widget_id() == widget) else {
            return false;
        };
        list.follow(frame, offset, &self.table, frame_state, host);
        true
    }

    fn describe_list(
        &mut self,
        most: usize,
        news: (bool, bool),
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) {
        if let Some(list) = &mut self.list {
            list.describe(&self.table, most, news, frame_state, host);
        }
    }

    fn describe_no_more(&mut self, host: &mut MasonryHost) {
        if let Some(list) = &mut self.list {
            list.describe_no_more(host);
        }
    }

    fn show_node(
        &mut self,
        node: NodeId,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> bool {
        let list = self.list.as_mut();
        list.is_some_and(|list| list.show_node(node, &self.table, frame_state, host))
    }

    fn insert_into_lookup<'a>(&'a self, lookup: &mut TableLookup<'a>) {
        lookup.insert(self.query_id, &self.table);
    }

    fn hits(&self, host: &MasonryHost) -> Option<FrameHitList> {
        let places = self.list.as_ref()?.row_places(host)?;
        let rows = places.rows.into_iter().map(|(key, rect)| FrameHitRow {
            query_id: self.query_id,
            row_key: key.to_row_key_id(),
            rect,
        });
        Some(FrameHitList {
            widget_id: places.widget_id,
            area: places.list,
            placed_at: places.placed_at,
            rows: rows.collect(),
        })
    }

    fn visit(
        &mut self,
        widget: WidgetId,
        frame: u64,
        offset: f64,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
    ) -> Option<Visit> {
        let list = self.list.as_mut().filter(|it| it.widget_id() == widget)?;
        Some(list.visit(frame, offset, &self.table, frame_state, host))
    }

    fn leave(&mut self, visit: Visit, frame_state: &FrameStateStore, host: &mut MasonryHost) {
        if let Some(list) = &mut self.list {
            list.leave(visit, &self.table, frame_state, host);
        }
    }

    fn current_row_rect(&self, target_key: &RowKeyId, host: &MasonryHost) -> Option<(Rect, Rect)> {
        let places = self.list.as_ref()?.row_places(host)?;
        let mut rows = places.rows.into_iter();
        let (_, rect) = rows.find(|(key, _)| &key.to_row_key_id() == target_key)?;
        // Outside of the list, nobody can see it.
        let is_seen = rect.y0 < places.list.y1 && rect.y1 > places.list.y0;
        is_seen.then_some((rect, places.list))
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
    compositor: LayerCompositor,
    viewport_resized: bool,
    worker: Option<Worker>,
    bundle_budget: Duration,
    pending_data: bool,
    pending_frame_states: Vec<FrameStateId>,
    displayed_version: Option<Version>,
    last_frame_no: Option<u64>,
    /// How all elements were in the last frame.
    looks: Looks,
    hit_history: VecDeque<FrameHitSnapshot>,
    /// A screen reader has just appeared, and knows nothing yet.
    is_described_first: bool,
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
            compositor: LayerCompositor::new(size.width, size.height, clear_color),
            viewport_resized: false,
            worker: None,
            bundle_budget: DEFAULT_BUNDLE_BUDGET,
            pending_data: false,
            pending_frame_states: Vec::new(),
            displayed_version: None,
            last_frame_no: None,
            looks: Looks::default(),
            hit_history: VecDeque::with_capacity(CLICK_FRAME_HISTORY),
            is_described_first: false,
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
        if let Some(reg) = self.tables[idx]
            .as_any_mut()
            .downcast_mut::<RegisteredTable<R, C>>()
            && let Some(list) = reg.list.as_mut()
        {
            list.scroll_by(delta_y, &reg.table, &self.frame_state, &mut self.host);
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
        if let Some(reg) = self.tables[idx]
            .as_any_mut()
            .downcast_mut::<RegisteredTable<R, C>>()
            && let Some(list) = reg.list.as_mut()
        {
            list.scroll_to_row(row_index, &reg.table, &self.frame_state, &mut self.host);
        }
    }

    /// The user has moved a list, which is there already. Its rows around this place come with the next
    /// frame. The offset counts for the rows as they were in `frame`.
    pub fn follow(&mut self, frame: u64, layer: LayerId, offset: f64) {
        let Some(widget) = self.compositor.list_of(layer) else {
            return;
        };
        let mut tables = self.tables.iter_mut();
        tables.any(|t| t.follow_list(widget, frame, offset, &self.frame_state, &mut self.host));
    }

    /// Signal from the store (`Viewer::Changed`) that changes are waiting.
    ///
    /// Does NOT touch any `LiveTable` or Masonry widget; sets `pending_data = true` so the next
    /// [`on_frame`](Self::on_frame) pulls one merged bundle.
    pub fn notify_changed(&mut self) {
        self.pending_data = true;
        self.stats.change_notifications += 1;
    }

    /// Ask the store for what has changed, before the frame begins that shows it. Then the frame does not
    /// wait for the answer. Call it whenever the app wakes up, and after each frame: the store may have
    /// told of a change that came too late for it.
    pub fn ask(&mut self, source: &mut impl FrameSource) {
        // Nothing is taken before these rows are visible. Asking later brings newer ones.
        if self.tables.iter().any(|table| table.has_preparation()) {
            return;
        }
        let mut released = Vec::new();
        for table in &mut self.tables {
            released.extend(table.take_released());
        }
        self.pending_data |= source.ask(&released);
    }

    /// True if data changes or visual redraws are waiting for the next frame.
    pub fn frame_requested(&self) -> bool {
        self.pending_data
            || !self.pending_frame_states.is_empty()
            || self.host.needs_redraw()
            || !self.dirty.is_empty()
            || self.compositor.has_more()
            || self.tables.iter().any(|t| t.list_needs_draw())
            || self.viewport_resized
            || self.tables.iter().any(|t| t.has_preparation())
    }

    /// Update a frame-state value; affected bindings run on the next frame without touching
    /// any `LiveTable`.
    ///
    /// A text field shows a text that is set again, for example an empty one after Enter, because the user
    /// may have written something else into the field.
    pub fn set_frame_state(&mut self, id: FrameStateId, value: FrameValue) -> bool {
        let is_text = matches!(value, FrameValue::Text(_));
        let has_changed = self.frame_state.set(id, value);
        if (has_changed || is_text) && !self.pending_frame_states.contains(&id) {
            self.pending_frame_states.push(id);
        }
        has_changed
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
        self.tables.iter_mut().for_each(|t| t.list_starts_again());
        self.draw_again();
    }

    /// The last frame was refused, so the next one has everything in it.
    pub fn not_shown(&mut self) {
        self.tables.iter_mut().for_each(|t| t.list_not_shown());
        self.draw_again();
    }

    /// The buffers are empty, so the next frame has everything in it.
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

    /// Which list row was at `point` on `displayed_frame`, and its place then. Uses the last 8 frames,
    /// and the newest one if the frame is older.
    ///
    /// `within` is how far the user had moved the list below the pointer. Without it, the list was
    /// where the app has drawn it.
    pub fn resolve_row_hit(
        &self,
        displayed_frame: u64,
        point: Point,
        within: Option<(LayerId, f64)>,
    ) -> Option<(LiveQueryId, RowKeyId, Rect)> {
        let mut frames = self.hit_history.iter().rev();
        let snapshot = frames
            .find(|it| it.frame_no == displayed_frame)
            .or_else(|| self.hit_history.back())?;
        let list = snapshot.lists.iter().find(|it| it.area.contains(point))?;
        let moved =
            within.filter(|(layer, _)| self.compositor.list_of(*layer) == Some(list.widget_id));
        let by = Vec2::new(
            0.0,
            moved.map_or(0.0, |(_, offset)| offset - list.placed_at),
        );
        let row = list.rows.iter().find(|row| row.rect.contains(point + by))?;
        Some((row.query_id, row.row_key.clone(), row.rect - by))
    }

    /// Deliver a pointer event with the frame that the user saw ([4.3](specs/frt_ui.md), rule 4).
    ///
    /// If it was over a list row, and this row is somewhere else now, the event moves with it. So the
    /// user hits what they saw, and never a row that has come to this place since then. For `within`,
    /// see [`resolve_row_hit`](Self::resolve_row_hit).
    ///
    /// Returns the row, if the pointer was over one.
    pub fn on_pointer_event(
        &mut self,
        displayed_frame: u64,
        event: PointerEvent,
        within: Option<(LayerId, f64)>,
        outbox: &mut CommandOutbox<C>,
    ) -> Option<(LiveQueryId, RowKeyId)> {
        let scale = self.host.scale_factor();
        let at = pointer_position(&event).map(|pos| Point::new(pos.x / scale, pos.y / scale));
        // Whatever is behind a menu does not matter.
        if at.is_some_and(|at| self.host.overlay_at(at).is_some()) {
            self.on_overlay_event(event, outbox);
            return None;
        }
        let seen = at.and_then(|at| self.resolve_row_hit(displayed_frame, at, within));
        let is_button = matches!(event, PointerEvent::Down(_) | PointerEvent::Up(_));

        // The app may not have heard yet that the list was moved, or may have heard of more already. A
        // click only works on what is visible, so the list goes there for a moment.
        let mut visit = None;
        if is_button
            && seen.is_some()
            && let Some((layer, offset)) = within
            && let Some(widget) = self.compositor.list_of(layer)
        {
            for (at, table) in self.tables.iter_mut().enumerate() {
                let (state, host) = (&self.frame_state, &mut self.host);
                if let Some(there) = table.visit(widget, displayed_frame, offset, state, host) {
                    visit = Some((at, there));
                }
            }
        }

        let now = seen.as_ref().and_then(|(query, row, old)| {
            let table = &self.tables[self.table_indices[query]];
            let (now, list) = table.current_row_rect(row, &self.host)?;
            // A part of the row may be outside of the list, and something else is there.
            let at = at? + (now.origin() - old.origin());
            list.contains(at).then_some(now)
        });
        let event = match (&seen, now) {
            (Some((_, _, old)), Some(now)) => {
                let way = (now.origin() - old.origin()) * scale;
                if way.hypot() > 0.5 {
                    if is_button {
                        self.stats.clicks_remapped +=
                            u64::from(matches!(event, PointerEvent::Down(_)));
                        // The row has to be below the pointer before it can be clicked.
                        let first = synthetic_move_from_button(&event, way.x, way.y);
                        self.host.handle_pointer_event(first);
                    }
                    Some(translate_pointer_event(event, way.x, way.y))
                } else {
                    Some(event)
                }
            }
            // The row is gone, or this part of it. Whatever is there now is not what the user has clicked.
            // That a button is up again counts anyway.
            (Some(_), None) if !matches!(event, PointerEvent::Up(_)) => None,
            // There was no row yet when the user clicked.
            (None, _)
                if matches!(event, PointerEvent::Down(_))
                    && at.is_some_and(|at| self.is_row(at)) =>
            {
                None
            }
            _ => Some(event),
        };

        if let Some(event) = event {
            let was_dirty = self.host.needs_redraw();
            self.host.handle_pointer_event(event);
            self.drain_commands_and_dirty_focused(outbox);
            if !was_dirty && self.host.needs_redraw() {
                let near = at.map(|at| Rect::from_center_size(at, (64.0, 64.0)));
                if let Some(area) = now.or(near) {
                    self.touch(area);
                }
            }
        }
        if let Some((at, visit)) = visit {
            self.tables[at].leave(visit, &self.frame_state, &mut self.host);
        }
        seen.map(|(query, row, _)| (query, row))
    }

    /// There is a screen reader now, or none anymore. The next frame describes all elements, and those
    /// after it whatever has changed.
    pub fn describe(&mut self, wanted: bool) {
        self.host.set_screen_reader_active(false);
        self.host.set_screen_reader_active(wanted);
        self.is_described_first = wanted;
        if !wanted {
            for table in &mut self.tables {
                table.describe_no_more(&mut self.host);
            }
        }
    }

    /// The user has done something with an element or a row through the screen reader.
    pub fn on_access_event(&mut self, request: ActionRequest, outbox: &mut CommandOutbox<C>) {
        let (state, host) = (&self.frame_state, &mut self.host);
        let mut tables = self.tables.iter_mut();
        if !tables.any(|table| table.show_node(request.target_node, state, host)) {
            self.host.handle_access_event(request);
        }
        self.drain_commands_and_dirty_focused(outbox);
    }

    /// Deliver a pointer event that belongs to an overlay, and never to a row behind it.
    pub(crate) fn on_overlay_event(&mut self, event: PointerEvent, outbox: &mut CommandOutbox<C>) {
        let scale = self.host.scale_factor();
        let at = pointer_position(&event).map(|pos| Point::new(pos.x / scale, pos.y / scale));
        // Masonry looks behind whatever the pointer does nothing with, for example a text in a menu.
        let is_free = at.is_some_and(|at| !self.host.has_overlay_element(at));
        match event {
            PointerEvent::Down(_) | PointerEvent::Scroll(_) | PointerEvent::Gesture(_)
                if is_free => {}
            PointerEvent::Move(update) if is_free && update.current.buttons.is_empty() => {
                self.host
                    .handle_pointer_event(PointerEvent::Leave(update.pointer));
            }
            event => {
                self.host.handle_pointer_event(event);
            }
        }
        self.drain_commands_and_dirty_focused(outbox);
    }

    /// The user has closed an overlay.
    pub(crate) fn close_overlay(&mut self, id: SubwindowId, outbox: &mut CommandOutbox<C>) {
        self.host.close_overlay(id);
        self.drain_commands_and_dirty_focused(outbox);
    }

    pub(crate) fn compositor_mut(&mut self) -> &mut LayerCompositor {
        &mut self.compositor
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
                    (w, h),
                );
            }
        } else if self.viewport_resized {
            for table in &mut self.tables {
                table.sync_viewport(&self.frame_state, &mut self.host);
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
        // What a screen reader has to hear asks for a frame as well, but not for other pixels.
        let wants_redraw = self.host.needs_redraw();
        if self.host.access_tree_active() {
            let is_new = std::mem::take(&mut self.is_described_first);
            let lists = self.tables.iter().filter(|it| it.list_rows().is_some());
            let most = (MAX_ROWS / lists.count().max(1)).min(MAX_ROWS_OF_LIST);
            let news = (is_new, is_new || applied_any_data);
            for table in &mut self.tables {
                table.describe_list(most, news, &self.frame_state, &mut self.host);
            }
        }
        let t_after_bindings = Instant::now();

        // 4. Rule 6: No change, no frame (0 redraws, 0 pixels, 0 LayerCommits).
        let any_list_dirty =
            self.compositor.has_more() || self.tables.iter().any(|t| t.list_needs_draw());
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
        // Values have marked their own elements. This is for all others that look different now.
        let changes = self.looks.update(&self.host);
        let scale = self.host.scale_factor();
        for area in changes.outside_of_lists {
            self.dirty.mark_logical_rect(area, scale, w, h);
        }
        for area in changes.in_rows {
            for table in &mut self.tables {
                table.touch_list(area, &self.host);
            }
        }
        // Masonry has something new, and nobody knows where.
        if wants_redraw && self.dirty.is_empty() && !self.tables.iter().any(|t| t.list_needs_draw())
        {
            self.dirty.mark_full();
        }
        let t_after_redraw = Instant::now();
        let lists: Vec<ListRows> = self.tables.iter().filter_map(|t| t.list_rows()).collect();
        let external_3d = self.bindings.external_3d_widgets();

        let (commit, raster) = self
            .compositor
            .compose_frame(
                frame_no,
                &self.host,
                &visual_plan,
                a11y_raw,
                &mut self.dirty,
                &lists,
                external_3d,
            )
            .map_err(FrameError::Render)?;
        self.tables.iter_mut().for_each(|t| t.list_drawn(frame_no));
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
        let lists = self.tables.iter();
        let lists = lists.filter_map(|table| table.hits(&self.host)).collect();
        if self.hit_history.len() == CLICK_FRAME_HISTORY {
            self.hit_history.pop_front();
        }
        self.hit_history
            .push_back(FrameHitSnapshot { frame_no, lists });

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
        for area in self.host.take_touched() {
            self.touch(area);
        }
        if self.host.needs_redraw()
            && let Some(focused) = self.host.focused_widget()
            && let Some(rect) = self.host.widget_bounding_box(focused)
        {
            self.touch(rect);
        }
    }

    /// Whether a row of a list is there now.
    fn is_row(&self, at: Point) -> bool {
        let mut lists = self.tables.iter().filter_map(|it| it.hits(&self.host));
        lists.any(|it| it.area.contains(at) && it.rows.iter().any(|row| row.rect.contains(at)))
    }

    /// Something looks different in this part of the window.
    fn touch(&mut self, area: Rect) {
        for table in &mut self.tables {
            table.touch_list(area, &self.host);
        }
        let size = self.host.size();
        self.dirty
            .mark_logical_rect(area, self.host.scale_factor(), size.width, size.height);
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
/// on the next `take()`. After an `ask()`, it has only what was pushed before that. An optional
/// simulated latency triggers [`TakeOutcome::TimedOut`] whenever it exceeds the frame's `deadline`.
#[derive(Debug, Default)]
pub struct CoalescingFrameSource {
    pending: Option<GroupBundle>,
    asked: Option<GroupBundle>,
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
        self.pending.is_some() || self.asked.is_some()
    }

    pub fn take_count(&self) -> u64 {
        self.take_count
    }

    pub fn released_batches(&self) -> &[BatchId] {
        &self.released_log
    }
}

impl FrameSource for CoalescingFrameSource {
    fn ask(&mut self, released: &[BatchId]) -> bool {
        self.released_log.extend_from_slice(released);
        if self.asked.is_none() {
            self.asked = self.pending.take();
        }
        self.asked.is_some()
    }

    fn take(&mut self, released: &[BatchId], deadline: Duration) -> TakeOutcome {
        self.take_count += 1;
        self.released_log.extend_from_slice(released);
        if !self.has_pending() {
            return TakeOutcome::NoChanges;
        }
        if self.simulated_delay > deadline {
            return TakeOutcome::TimedOut;
        }
        match self.asked.take().or_else(|| self.pending.take()) {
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
