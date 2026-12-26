//! Retained UI binding table: column bindings, frame-state bindings, value diffing, and
//! command-only event handlers.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use frt_app::{ChangeSummary, ChangedRow, ColumnMask, LiveTable, Row};
use masonry::widgets::{
    Badge, Button, ButtonPress, Checkbox, CheckboxToggled, Label, TextAction, TextArea, TextInput,
};
use masonry_core::core::WidgetId;

use crate::host::{HostSignal, MasonryHost};
use crate::render::DirtyRectTracker;

/// Identifies a live query or local view table bound into a UI tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LiveQueryId(pub u32);

/// Identifies a piece of transient UI frame state (hover, drag position, filter, selection).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameStateId(pub u32);

/// Compact, comparable row-key token used to index per-row bindings without boxing every key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RowKeyId {
    Unit,
    I64(i64),
    U64(u64),
    Pair(u64, i64),
    Text(String),
}

/// Convert a [`Row::Key`] into a [`RowKeyId`].
pub trait ToRowKeyId {
    fn to_row_key_id(&self) -> RowKeyId;
}

impl ToRowKeyId for () {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::Unit
    }
}

impl ToRowKeyId for i64 {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::I64(*self)
    }
}

impl ToRowKeyId for u64 {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::U64(*self)
    }
}

impl ToRowKeyId for (u64, i64) {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::Pair(self.0, self.1)
    }
}

impl ToRowKeyId for String {
    fn to_row_key_id(&self) -> RowKeyId {
        RowKeyId::Text(self.clone())
    }
}

impl ToRowKeyId for RowKeyId {
    fn to_row_key_id(&self) -> RowKeyId {
        self.clone()
    }
}

/// Transient frame-state value stored outside any [`LiveTable`].
#[derive(Debug, Clone)]
pub enum FrameValue {
    Bool(bool),
    I64(i64),
    F64(f64),
    Text(Arc<str>),
    Key(Option<RowKeyId>),
}

impl PartialEq for FrameValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Key(a), Self::Key(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for FrameValue {}

/// Store for transient UI frame state (hover, drag coordinates, selection, local toggle).
#[derive(Debug, Default, Clone)]
pub struct FrameStateStore {
    values: HashMap<FrameStateId, FrameValue>,
}

impl FrameStateStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set a frame-state entry, returning `true` if the value actually changed.
    pub fn set(&mut self, id: FrameStateId, value: FrameValue) -> bool {
        if self.values.get(&id) == Some(&value) {
            return false;
        }
        self.values.insert(id, value);
        true
    }

    pub fn get(&self, id: FrameStateId) -> Option<&FrameValue> {
        self.values.get(&id)
    }

    pub fn get_bool(&self, id: FrameStateId) -> bool {
        matches!(self.values.get(&id), Some(FrameValue::Bool(true)))
    }

    pub fn get_i64(&self, id: FrameStateId) -> Option<i64> {
        match self.values.get(&id) {
            Some(FrameValue::I64(v)) => Some(*v),
            _ => None,
        }
    }

    pub fn get_f64(&self, id: FrameStateId) -> Option<f64> {
        match self.values.get(&id) {
            Some(FrameValue::F64(v)) => Some(*v),
            _ => None,
        }
    }

    pub fn get_str(&self, id: FrameStateId) -> Option<&str> {
        match self.values.get(&id) {
            Some(FrameValue::Text(s)) => Some(s.as_ref()),
            _ => None,
        }
    }

    pub fn get_key(&self, id: FrameStateId) -> Option<&RowKeyId> {
        match self.values.get(&id) {
            Some(FrameValue::Key(k)) => k.as_ref(),
            _ => None,
        }
    }
}

/// Concrete value applied to a bound widget property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundValue {
    Bool(bool),
    Text(Arc<str>),
    Visible(bool),
}

/// Minimum work class triggered when a bound property changes value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkClass {
    /// Visual paint/a11y update only — zero layout passes (e.g. `Checkbox.checked`).
    PaintOnly,
    /// Size or text shaping may change — layout + paint (e.g. `Label.text`, `Badge.text`).
    Layout,
    /// Conditional subtree shown or hidden — structure + layout + paint (`When`).
    Structure,
}

/// Concrete widget property updated by a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyTarget {
    CheckboxChecked(WidgetId),
    CheckboxLabel(WidgetId),
    LabelText(WidgetId),
    BadgeText(WidgetId),
    ButtonText(WidgetId),
    TextInputText(WidgetId),
    WhenVisible(WidgetId),
}

impl PropertyTarget {
    pub const fn widget_id(self) -> WidgetId {
        match self {
            Self::CheckboxChecked(id)
            | Self::CheckboxLabel(id)
            | Self::LabelText(id)
            | Self::BadgeText(id)
            | Self::ButtonText(id)
            | Self::TextInputText(id)
            | Self::WhenVisible(id) => id,
        }
    }

    pub const fn work_class(self) -> WorkClass {
        match self {
            Self::CheckboxChecked(_) => WorkClass::PaintOnly,
            Self::CheckboxLabel(_)
            | Self::LabelText(_)
            | Self::BadgeText(_)
            | Self::ButtonText(_)
            | Self::TextInputText(_) => WorkClass::Layout,
            Self::WhenVisible(_) => WorkClass::Structure,
        }
    }
}

/// Apply `value` to `target` in `host`, recording both pre- and post-mutation widget bounding
/// boxes into `dirty` when provided.
pub fn apply_property_target(
    host: &mut MasonryHost,
    target: PropertyTarget,
    value: &BoundValue,
    mut dirty: Option<(&mut DirtyRectTracker, u32, u32)>,
) {
    let widget_id = target.widget_id();
    let scale = host.scale_factor();

    if let Some((tracker, w, h)) = dirty.as_mut()
        && let Some(old_rect) = host.widget_bounding_box(widget_id)
    {
        tracker.mark_logical_rect(old_rect, scale, *w, *h);
    }

    match (target, value) {
        (PropertyTarget::CheckboxChecked(id), BoundValue::Bool(checked)) => {
            let checked = *checked;
            host.edit_widget(id, |mut w| {
                let mut cb = w.downcast::<Checkbox>();
                Checkbox::set_checked(&mut cb, checked);
            });
        }
        (PropertyTarget::CheckboxLabel(id), BoundValue::Text(text)) => {
            let text = Arc::clone(text);
            host.edit_widget(id, |mut w| {
                let mut cb = w.downcast::<Checkbox>();
                Checkbox::set_text(&mut cb, text);
            });
        }
        (PropertyTarget::LabelText(id), BoundValue::Text(text)) => {
            let text = Arc::clone(text);
            host.edit_widget(id, |mut w| {
                let mut label = w.downcast::<Label>();
                Label::set_text(&mut label, text);
            });
        }
        (PropertyTarget::BadgeText(id), BoundValue::Text(text)) => {
            let text = Arc::clone(text);
            host.edit_widget(id, |mut w| {
                let mut badge = w.downcast::<Badge>();
                let mut child = Badge::child_mut(&mut badge);
                let mut label = child.downcast::<Label>();
                Label::set_text(&mut label, text);
            });
        }
        (PropertyTarget::ButtonText(id), BoundValue::Text(text)) => {
            let text = Arc::clone(text);
            host.edit_widget(id, |mut w| {
                let mut button = w.downcast::<Button>();
                let mut child = Button::child_mut(&mut button);
                let mut label = child.downcast::<Label>();
                Label::set_text(&mut label, text);
            });
        }
        (PropertyTarget::TextInputText(id), BoundValue::Text(text)) => {
            let text = Arc::clone(text);
            host.edit_widget(id, |mut w| {
                let mut input = w.downcast::<TextInput>();
                let mut area = TextInput::text_mut(&mut input);
                TextArea::reset_text(&mut area, &text);
            });
        }
        (PropertyTarget::WhenVisible(id), BoundValue::Visible(visible)) => {
            let visible = *visible;
            host.edit_widget(id, |mut w| {
                let mut slot = w.downcast::<crate::elements::WhenSlot>();
                crate::elements::WhenSlot::set_visible(&mut slot, visible);
            });
        }
        (target, value) => {
            panic!("mismatched bound value {value:?} for target {target:?}");
        }
    }

    if let Some((tracker, w, h)) = dirty
        && let Some(new_rect) = host.widget_bounding_box(widget_id)
    {
        tracker.mark_logical_rect(new_rect, scale, w, h);
    }
}

/// Evaluation counters for [`BindingTable`] and list row bindings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BindingStats {
    /// Total bindings whose evaluator closure was executed.
    pub bindings_evaluated: u64,
    /// Bindings whose computed value differed from `last_value` and mutated Masonry.
    pub bindings_applied: u64,
    /// Bindings whose computed value equaled `last_value` and were skipped (0 Masonry work).
    pub bindings_skipped_equal: u64,
    /// Applied bindings classified as [`WorkClass::PaintOnly`].
    pub paint_only_updates: u64,
    /// Applied bindings classified as [`WorkClass::Layout`].
    pub layout_updates: u64,
    /// Applied bindings classified as [`WorkClass::Structure`].
    pub structure_updates: u64,
}

impl BindingStats {
    /// Compute the delta `self - earlier`.
    pub fn delta_since(self, earlier: Self) -> Self {
        Self {
            bindings_evaluated: self
                .bindings_evaluated
                .saturating_sub(earlier.bindings_evaluated),
            bindings_applied: self
                .bindings_applied
                .saturating_sub(earlier.bindings_applied),
            bindings_skipped_equal: self
                .bindings_skipped_equal
                .saturating_sub(earlier.bindings_skipped_equal),
            paint_only_updates: self
                .paint_only_updates
                .saturating_sub(earlier.paint_only_updates),
            layout_updates: self.layout_updates.saturating_sub(earlier.layout_updates),
            structure_updates: self
                .structure_updates
                .saturating_sub(earlier.structure_updates),
        }
    }

    pub fn record_applied(&mut self, work_class: WorkClass) {
        self.bindings_applied += 1;
        match work_class {
            WorkClass::PaintOnly => self.paint_only_updates += 1,
            WorkClass::Layout => self.layout_updates += 1,
            WorkClass::Structure => self.structure_updates += 1,
        }
    }
}

/// Queue of typed app commands produced by UI handlers (rule 4: handlers emit commands only
/// and never mutate widget state directly).
#[derive(Debug)]
pub struct CommandOutbox<C> {
    commands: Vec<C>,
}

impl<C> Default for CommandOutbox<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> CommandOutbox<C> {
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
        }
    }

    pub fn push(&mut self, cmd: C) {
        self.commands.push(cmd);
    }

    pub fn take_all(&mut self) -> Vec<C> {
        std::mem::take(&mut self.commands)
    }

    pub fn as_slice(&self) -> &[C] {
        &self.commands
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }
}

/// Type-erased read access to one or more live tables passed during binding evaluation.
pub struct TableLookup<'a> {
    tables: HashMap<LiveQueryId, &'a dyn Any>,
}

impl<'a> Default for TableLookup<'a> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> TableLookup<'a> {
    pub fn new() -> Self {
        Self {
            tables: HashMap::new(),
        }
    }

    /// Register a [`LiveTable<R>`] under `id` for this evaluation pass.
    pub fn insert<R: Row>(&mut self, id: LiveQueryId, table: &'a LiveTable<R>) {
        self.tables.insert(id, table);
    }

    /// Borrow a [`LiveTable<R>`] by `id`.
    pub fn get<R: Row>(&self, id: LiveQueryId) -> Option<&'a LiveTable<R>> {
        self.tables.get(&id)?.downcast_ref::<LiveTable<R>>()
    }
}

/// Source descriptor for a declarative binding.
#[derive(Debug, Clone)]
pub struct BindingSource {
    /// Optional live query read by this binding.
    pub query: Option<LiveQueryId>,
    /// Specific row key read by this binding (`None` means query-level / aggregate / any row).
    pub row_key: Option<RowKeyId>,
    /// Columns of `query` read by this binding.
    pub columns: ColumnMask,
    /// Frame state entries read by this binding.
    pub frame_states: Vec<FrameStateId>,
}

type EvalFn<T> = Arc<dyn Fn(&TableLookup<'_>, &FrameStateStore) -> Option<T>>;

/// A typed reactive binding built once during screen construction.
pub struct Binding<T: Clone + 'static> {
    pub(crate) source: BindingSource,
    pub(crate) initial: T,
    pub(crate) eval: EvalFn<T>,
}

impl<T: Clone + 'static> Clone for Binding<T> {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            initial: self.initial.clone(),
            eval: Arc::clone(&self.eval),
        }
    }
}

impl<T: Clone + 'static> fmt::Debug for Binding<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Binding")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl<T: Clone + 'static> Binding<T> {
    /// Bind a specific row's column(s) of a [`LiveTable<R>`].
    pub fn row<R, F>(
        query: LiveQueryId,
        key: R::Key,
        columns: ColumnMask,
        initial: T,
        extract: F,
    ) -> Self
    where
        R: Row,
        R::Key: ToRowKeyId,
        F: Fn(R::Borrowed<'_>) -> T + 'static,
    {
        let row_key = key.to_row_key_id();
        Self {
            source: BindingSource {
                query: Some(query),
                row_key: Some(row_key),
                columns,
                frame_states: Vec::new(),
            },
            initial,
            eval: Arc::new(move |tables, _fs| {
                let table = tables.get::<R>(query)?;
                let row = table.get(&key)?;
                Some(extract(row))
            }),
        }
    }

    /// Bind a query-level value (such as a 1-row `COUNT(*)` query or `table.len()`).
    pub fn query<R, F>(query: LiveQueryId, columns: ColumnMask, initial: T, extract: F) -> Self
    where
        R: Row,
        F: Fn(&LiveTable<R>) -> T + 'static,
    {
        Self {
            source: BindingSource {
                query: Some(query),
                row_key: None,
                columns,
                frame_states: Vec::new(),
            },
            initial,
            eval: Arc::new(move |tables, _fs| {
                let table = tables.get::<R>(query)?;
                Some(extract(table))
            }),
        }
    }

    /// Bind a value derived purely from UI frame state (`FrameStateId`).
    pub fn frame_state<F>(state_id: FrameStateId, initial: T, extract: F) -> Self
    where
        F: Fn(&FrameStateStore) -> T + 'static,
    {
        Self {
            source: BindingSource {
                query: None,
                row_key: None,
                columns: ColumnMask::EMPTY,
                frame_states: vec![state_id],
            },
            initial,
            eval: Arc::new(move |_tables, fs| Some(extract(fs))),
        }
    }

    /// Derive a new binding via a pure function (e.g. `due.map(is_overdue)`).
    pub fn map<U, F>(self, f: F) -> Binding<U>
    where
        U: Clone + 'static,
        F: Fn(T) -> U + 'static,
    {
        let initial = f(self.initial);
        let prev = self.eval;
        Binding {
            source: self.source,
            initial,
            eval: Arc::new(move |tables, fs| prev(tables, fs).map(&f)),
        }
    }

    /// Combine a column binding and a frame-state binding with a pure function.
    pub fn combine_with_state<U, F>(self, state_id: FrameStateId, initial: U, f: F) -> Binding<U>
    where
        U: Clone + 'static,
        F: Fn(T, &FrameStateStore) -> U + 'static,
    {
        let mut source = self.source;
        if !source.frame_states.contains(&state_id) {
            source.frame_states.push(state_id);
        }
        let prev = self.eval;
        Binding {
            source,
            initial,
            eval: Arc::new(move |tables, fs| prev(tables, fs).map(|v| f(v, fs))),
        }
    }
}

/// Either a static literal value or a reactive [`Binding<T>`].
pub enum Value<T: Clone + 'static> {
    Static(T),
    Bound(Binding<T>),
}

impl From<bool> for Value<bool> {
    fn from(v: bool) -> Self {
        Self::Static(v)
    }
}

impl From<&str> for Value<Arc<str>> {
    fn from(s: &str) -> Self {
        Self::Static(Arc::from(s))
    }
}

impl From<String> for Value<Arc<str>> {
    fn from(s: String) -> Self {
        Self::Static(Arc::from(s))
    }
}

impl From<Arc<str>> for Value<Arc<str>> {
    fn from(s: Arc<str>) -> Self {
        Self::Static(s)
    }
}

impl From<Binding<bool>> for Value<bool> {
    fn from(b: Binding<bool>) -> Self {
        Self::Bound(b)
    }
}

impl From<Binding<Arc<str>>> for Value<Arc<str>> {
    fn from(b: Binding<Arc<str>>) -> Self {
        Self::Bound(b)
    }
}

impl From<Binding<String>> for Value<Arc<str>> {
    fn from(b: Binding<String>) -> Self {
        Self::Bound(b.map(Arc::<str>::from))
    }
}

/// Registered command handler on a widget (handlers emit commands only; rule 4).
pub(crate) enum WidgetHandler<C> {
    CheckboxToggle(Box<dyn Fn(bool) -> C>),
    ButtonClick(Box<dyn Fn() -> C>),
    TextChange(Box<dyn Fn(String) -> C>),
    TextEnter(Box<dyn Fn(String) -> C>),
    TextCancel(Box<dyn Fn() -> C>),
}

struct BindingEntry {
    source: BindingSource,
    target: PropertyTarget,
    last_value: BoundValue,
    eval: Box<dyn Fn(&TableLookup<'_>, &FrameStateStore) -> Option<BoundValue>>,
}

/// Flat binding and handler table populated once when the retained screen tree is built.
pub struct BindingTable<C> {
    entries: Vec<BindingEntry>,
    /// Bindings indexed by `(LiveQueryId, RowKeyId)` for O(1) row-key lookup.
    by_row: HashMap<(LiveQueryId, RowKeyId), Vec<usize>>,
    /// Query-level bindings (e.g. singleton counts / aggregates) indexed by `LiveQueryId`.
    by_query_any: HashMap<LiveQueryId, Vec<usize>>,
    /// Bindings reading transient frame state, indexed by `FrameStateId`.
    by_frame_state: HashMap<FrameStateId, Vec<usize>>,
    /// Command-only event handlers keyed by emitting Masonry `WidgetId`.
    handlers: HashMap<WidgetId, Vec<WidgetHandler<C>>>,
    /// All registered `External3D` viewport placeholders `(external_id, widget_id)`.
    external_3d: Vec<(u64, WidgetId)>,
    stats: BindingStats,
}

impl<C> Default for BindingTable<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> BindingTable<C> {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            by_row: HashMap::new(),
            by_query_any: HashMap::new(),
            by_frame_state: HashMap::new(),
            handlers: HashMap::new(),
            external_3d: Vec::new(),
            stats: BindingStats::default(),
        }
    }

    /// Number of registered bindings.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Accumulated binding evaluation and work-class statistics.
    pub fn stats(&self) -> BindingStats {
        self.stats
    }

    /// All `External3D` placeholders registered during screen build `(external_id, widget_id)`.
    pub fn external_3d_widgets(&self) -> &[(u64, WidgetId)] {
        &self.external_3d
    }

    pub(crate) fn register_external_3d(&mut self, external_id: u64, widget_id: WidgetId) {
        self.external_3d.push((external_id, widget_id));
    }

    pub(crate) fn register_binding(
        &mut self,
        source: BindingSource,
        target: PropertyTarget,
        initial: BoundValue,
        eval: Box<dyn Fn(&TableLookup<'_>, &FrameStateStore) -> Option<BoundValue>>,
    ) {
        let idx = self.entries.len();
        if let Some(query) = source.query {
            match &source.row_key {
                Some(key) => {
                    self.by_row
                        .entry((query, key.clone()))
                        .or_default()
                        .push(idx);
                }
                None => {
                    self.by_query_any.entry(query).or_default().push(idx);
                }
            }
        }
        for &fs_id in &source.frame_states {
            self.by_frame_state.entry(fs_id).or_default().push(idx);
        }
        self.entries.push(BindingEntry {
            source,
            target,
            last_value: initial,
            eval,
        });
    }

    pub(crate) fn register_handler(&mut self, widget_id: WidgetId, handler: WidgetHandler<C>) {
        self.handlers.entry(widget_id).or_default().push(handler);
    }

    /// Run ONLY bindings affected by `summary` on `query_id`, comparing old vs new values and
    /// skipping equal updates.
    ///
    /// Returns the number of Masonry widget properties actually mutated.
    pub fn apply_table_changes<R>(
        &mut self,
        query_id: LiveQueryId,
        table: &LiveTable<R>,
        summary: &ChangeSummary<R::Key>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
        mut dirty: Option<(&mut DirtyRectTracker, u32, u32)>,
    ) -> usize
    where
        R: Row,
        R::Key: ToRowKeyId,
    {
        if !summary.replaced && summary.rows.is_empty() {
            return 0;
        }

        let mut tables = TableLookup::new();
        tables.insert(query_id, table);

        let mut candidate_indices: Vec<usize> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();

        if summary.replaced {
            // Snapshot or Reset: re-evaluate every binding subscribed to `query_id`.
            for (&(q, _), list) in &self.by_row {
                if q == query_id {
                    for &idx in list {
                        if seen.insert(idx) {
                            candidate_indices.push(idx);
                        }
                    }
                }
            }
            if let Some(list) = self.by_query_any.get(&query_id) {
                for &idx in list {
                    if seen.insert(idx) {
                        candidate_indices.push(idx);
                    }
                }
            }
        } else {
            let mut query_wide_changed_cols = ColumnMask::EMPTY;
            let mut query_wide_structural = false;

            for changed in &summary.rows {
                match changed {
                    ChangedRow::Updated { key, columns } => {
                        query_wide_changed_cols = query_wide_changed_cols | *columns;
                        let key_id = key.to_row_key_id();
                        if let Some(list) = self.by_row.get(&(query_id, key_id)) {
                            for &idx in list {
                                let mask = self.entries[idx].source.columns;
                                if (mask.is_empty() || mask.intersects(*columns))
                                    && seen.insert(idx)
                                {
                                    candidate_indices.push(idx);
                                }
                            }
                        }
                    }
                    ChangedRow::Inserted { key } | ChangedRow::Removed { key } => {
                        query_wide_structural = true;
                        let key_id = key.to_row_key_id();
                        if let Some(list) = self.by_row.get(&(query_id, key_id)) {
                            for &idx in list {
                                if seen.insert(idx) {
                                    candidate_indices.push(idx);
                                }
                            }
                        }
                    }
                }
            }

            if let Some(list) = self.by_query_any.get(&query_id) {
                for &idx in list {
                    let mask = self.entries[idx].source.columns;
                    let affected = query_wide_structural
                        || mask.is_empty()
                        || mask.intersects(query_wide_changed_cols);
                    if affected && seen.insert(idx) {
                        candidate_indices.push(idx);
                    }
                }
            }
        }

        self.evaluate_candidates(
            &candidate_indices,
            &tables,
            frame_state,
            host,
            dirty.as_mut().map(|(t, w, h)| (&mut **t, *w, *h)),
        )
    }

    /// Run ONLY bindings subscribed to the changed `FrameStateId`s, without touching any
    /// [`LiveTable`].
    pub fn apply_frame_state_changes(
        &mut self,
        changed_ids: &[FrameStateId],
        tables: &TableLookup<'_>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
        mut dirty: Option<(&mut DirtyRectTracker, u32, u32)>,
    ) -> usize {
        if changed_ids.is_empty() {
            return 0;
        }
        let mut candidate_indices = Vec::new();
        let mut seen = HashSet::new();
        for &fs_id in changed_ids {
            if let Some(list) = self.by_frame_state.get(&fs_id) {
                for &idx in list {
                    if seen.insert(idx) {
                        candidate_indices.push(idx);
                    }
                }
            }
        }
        self.evaluate_candidates(
            &candidate_indices,
            tables,
            frame_state,
            host,
            dirty.as_mut().map(|(t, w, h)| (&mut **t, *w, *h)),
        )
    }

    fn evaluate_candidates(
        &mut self,
        indices: &[usize],
        tables: &TableLookup<'_>,
        frame_state: &FrameStateStore,
        host: &mut MasonryHost,
        mut dirty: Option<(&mut DirtyRectTracker, u32, u32)>,
    ) -> usize {
        let mut applied = 0usize;
        for &idx in indices {
            let entry = &mut self.entries[idx];
            self.stats.bindings_evaluated += 1;
            let Some(new_val) = (entry.eval)(tables, frame_state) else {
                continue;
            };
            // Rule: compare old vs new values before calling any Masonry mutator (e.g.
            // `Checkbox::set_checked` calls `request_render()` unconditionally!).
            if entry.last_value == new_val {
                self.stats.bindings_skipped_equal += 1;
                continue;
            }
            let target = entry.target;
            apply_property_target(
                host,
                target,
                &new_val,
                dirty.as_mut().map(|(t, w, h)| (&mut **t, *w, *h)),
            );
            entry.last_value = new_val;
            self.stats.record_applied(target.work_class());
            applied += 1;
        }
        applied
    }

    /// Translate Masonry widget signals into typed commands in `outbox`.
    ///
    /// Handlers NEVER mutate widget properties directly (FRT rule 4).
    pub fn dispatch_signals(&self, signals: &[HostSignal], outbox: &mut CommandOutbox<C>) {
        for signal in signals {
            let HostSignal::Action { widget_id, action } = signal else {
                continue;
            };
            let Some(list) = self.handlers.get(widget_id) else {
                continue;
            };
            for handler in list {
                match handler {
                    WidgetHandler::CheckboxToggle(f) => {
                        if let Some(CheckboxToggled(next)) =
                            action.downcast_ref::<CheckboxToggled>()
                        {
                            outbox.push(f(*next));
                        }
                    }
                    WidgetHandler::ButtonClick(f) => {
                        if action.downcast_ref::<ButtonPress>().is_some() {
                            outbox.push(f());
                        }
                    }
                    WidgetHandler::TextChange(f) => {
                        if let Some(TextAction::Changed(text)) = action.downcast_ref::<TextAction>()
                        {
                            outbox.push(f(text.clone()));
                        }
                    }
                    WidgetHandler::TextEnter(f) => {
                        if let Some(TextAction::Entered(text)) = action.downcast_ref::<TextAction>()
                        {
                            outbox.push(f(text.clone()));
                        }
                    }
                    WidgetHandler::TextCancel(f) => {
                        if matches!(
                            action.downcast_ref::<TextAction>(),
                            Some(TextAction::Cancelled)
                        ) {
                            outbox.push(f());
                        }
                    }
                }
            }
        }
    }
}
