//! Headless Masonry Core host with in-memory fonts, IME bug workarounds, and instrumentation.

use std::any::TypeId;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use fontique::Blob;
use masonry::theme::default_property_set;
use masonry::widgets::{TextAction, TextArea, TextInput};
use masonry_core::accesskit::{Action, ActionData, ActionRequest, Node, Role, TreeUpdate};
use masonry_core::app::{
    RenderRoot, RenderRootOptions, RenderRootSignal, VisualLayerPlan, WindowSizePolicy,
};
use masonry_core::core::keyboard::{Key, KeyState, NamedKey};
use masonry_core::core::{
    AccessCtx, ChildrenIds, ComposeCtx, CursorIcon, DefaultProperties, ErasedAction, FromDynWidget,
    Handled, Ime, KeyboardEvent, LayoutCtx, MeasureCtx, NewWidget, NoAction, PaintCtx,
    PointerEvent, PropertiesRef, RegisterCtx, SubwindowId, SubwindowType, TextEvent, UpdateCtx,
    Widget, WidgetId, WidgetMut, WidgetPod, WidgetRef, WidgetTag, WindowEvent,
};
use masonry_core::dpi::{LogicalPosition, LogicalSize, PhysicalSize};
use masonry_core::imaging::Painter;
use masonry_core::kurbo::{Axis, Point, Rect, Size};
use masonry_core::layout::{LenReq, Length};
use masonry_core::properties::Dimensions;

use crate::mapped::Mapped;
use crate::paint::add_fallbacks;

/// Configuration for creating a headless [`MasonryHost`].
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// Physical pane size in pixels.
    pub size: PhysicalSize<u32>,
    /// Display scale factor (physical pixels per logical pixel).
    pub scale_factor: f64,
    /// In-memory font blobs (TTF/OTF/TTC) supplied by the UI service or embedded by the app.
    ///
    /// System font discovery is unconditionally disabled (`use_system_fonts: false`) so the
    /// toolkit never touches `/etc/fonts` or `/usr/share/fonts` inside the app sandbox.
    pub fonts: Vec<Font>,
    /// Window sizing policy (defaults to [`WindowSizePolicy::User`]).
    pub size_policy: WindowSizePolicy,
    /// Optional override for Masonry default properties. Uses [`default_property_set`] if `None`.
    pub default_properties: Option<Arc<DefaultProperties>>,
}

impl HostConfig {
    /// Create a host configuration for the given physical pixel dimensions and in-memory fonts.
    pub fn new(width: u32, height: u32, fonts: Vec<impl Into<Font>>) -> Self {
        Self {
            size: PhysicalSize::new(width, height),
            scale_factor: 1.0,
            fonts: fonts.into_iter().map(Into::into).collect(),
            size_policy: WindowSizePolicy::User,
            default_properties: None,
        }
    }

    /// Set the display scale factor.
    pub fn with_scale_factor(mut self, scale_factor: f64) -> Self {
        self.scale_factor = scale_factor;
        self
    }

    /// Set the window sizing policy.
    pub fn with_size_policy(mut self, size_policy: WindowSizePolicy) -> Self {
        self.size_policy = size_policy;
        self
    }

    /// Override Masonry's default properties.
    pub fn with_default_properties(mut self, properties: DefaultProperties) -> Self {
        self.default_properties = Some(Arc::new(properties));
        self
    }
}

/// A letter that writes nothing because of a modifier, and that Masonry does not know either.
fn is_command(key: &KeyboardEvent) -> bool {
    let Key::Character(letter) = &key.key else {
        return false;
    };
    let held = key.modifiers;
    // What it does with a selection: cut, copy, everything.
    let known = ["x", "c", "a"].iter();
    let is_known = held.ctrl() && !held.alt() && !held.meta();
    let is_known = is_known && known.clone().any(|it| letter.eq_ignore_ascii_case(it));
    (held.ctrl() || held.alt() || held.meta()) && !is_known
}

/// A whole font file (TTF, OTF or TTC). A mapped file exists only once, however many apps use it.
#[derive(Clone)]
pub struct Font(Blob<u8>);

impl Font {
    pub fn new(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> Self {
        Self(Blob::new(Arc::new(bytes)))
    }

    /// Of a file with this many bytes. Everybody who maps it shares its memory.
    pub fn mapped(file: impl AsFd, length: u64) -> io::Result<Self> {
        Ok(Self::new(Mapped::new(file.as_fd(), length)?))
    }

    pub(crate) fn blob(self) -> Blob<u8> {
        self.0
    }
}

impl From<Vec<u8>> for Font {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(bytes)
    }
}

impl std::fmt::Debug for Font {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Font({} bytes)", self.0.len())
    }
}

/// Typed per-frame signals collected from [`RenderRoot`].
#[derive(Debug)]
pub enum HostSignal {
    /// A widget emitted an action (after IME preedit suppression).
    Action {
        widget_id: WidgetId,
        action: ErasedAction,
    },
    /// Masonry requested a redraw.
    RequestRedraw,
    /// Masonry requested an animation frame.
    RequestAnimFrame,
    /// An IME composition session started on the focused text widget.
    StartIme,
    /// The IME composition session ended.
    EndIme,
    /// The focused text widget's IME cursor/composition area moved.
    ImeMoved {
        position: LogicalPosition<f64>,
        size: LogicalSize<f64>,
    },
    /// Mouse pointer cursor shape changed.
    SetCursor(CursorIcon),
    /// A widget copied text to the clipboard.
    ClipboardStore(String),
    /// A text event went unhandled by every widget.
    UnhandledTextEvent(TextEvent),
    /// Content-sized window requested a new size.
    SetSize(PhysicalSize<u32>),
    /// Any other window-level signal (title, focus, drag, minimize, exit, etc.).
    Other(Box<RenderRootSignal>),
}

/// Something in front of all other elements, such as a menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overlay {
    pub id: SubwindowId,
    /// The element that everything in it belongs to.
    pub root: WidgetId,
    /// It disappears with the next movement, and nobody can click on it.
    pub is_tooltip: bool,
    /// The element that it hangs from, or only a point. From the corner of the pane.
    pub anchor: Rect,
}

/// Exact counters for Masonry passes and rendering work performed by [`MasonryHost`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HostStats {
    /// Number of Masonry layout passes executed on the widget tree.
    pub layout_passes: u64,
    /// Number of Masonry compose passes executed on the widget tree.
    pub compose_passes: u64,
    /// Number of Masonry accessibility tree builds executed.
    pub accessibility_passes: u64,
    /// Number of times `RenderRoot::redraw()` was called.
    pub redraw_calls: u64,
    /// Total pixel area rasterized into layer buffers.
    pub rasterized_pixels: u64,
    /// Total dirty rects rasterized into layer buffers.
    pub dirty_rects_drawn: u64,
    /// Total non-empty frames / layer commits emitted.
    pub layer_commits: u64,
}

impl HostStats {
    /// Compute the delta `self - earlier`.
    pub fn delta_since(self, earlier: Self) -> Self {
        Self {
            layout_passes: self.layout_passes.saturating_sub(earlier.layout_passes),
            compose_passes: self.compose_passes.saturating_sub(earlier.compose_passes),
            accessibility_passes: self
                .accessibility_passes
                .saturating_sub(earlier.accessibility_passes),
            redraw_calls: self.redraw_calls.saturating_sub(earlier.redraw_calls),
            rasterized_pixels: self
                .rasterized_pixels
                .saturating_sub(earlier.rasterized_pixels),
            dirty_rects_drawn: self
                .dirty_rects_drawn
                .saturating_sub(earlier.dirty_rects_drawn),
            layer_commits: self.layer_commits.saturating_sub(earlier.layer_commits),
        }
    }
}

#[derive(Default)]
struct PassCounters {
    layout_passes: AtomicU64,
    compose_passes: AtomicU64,
    accessibility_passes: AtomicU64,
}

/// Transparent root wrapper that counts Masonry layout, compose, and accessibility passes
/// without altering measurement, geometry, hit-testing, or painting.
struct InstrumentedRoot {
    child: WidgetPod<dyn Widget>,
    counters: Arc<PassCounters>,
}

impl InstrumentedRoot {
    fn new(child: NewWidget<impl Widget + ?Sized>, counters: Arc<PassCounters>) -> Self {
        Self {
            child: child.erased().to_pod(),
            counters,
        }
    }

    fn child_id(&self) -> WidgetId {
        self.child.id()
    }
}

impl Widget for InstrumentedRoot {
    type Action = NoAction;

    fn register_children(&mut self, ctx: &mut RegisterCtx<'_>) {
        ctx.register_child(&mut self.child);
    }

    fn property_changed(&mut self, _ctx: &mut UpdateCtx<'_>, _property_type: TypeId) {}

    fn measure(
        &mut self,
        ctx: &mut MeasureCtx<'_>,
        _props: &PropertiesRef<'_>,
        axis: Axis,
        _len_req: LenReq,
        cross_length: Option<Length>,
    ) -> Length {
        ctx.redirect_measurement(&mut self.child, axis, cross_length)
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, _props: &PropertiesRef<'_>, size: Size) {
        self.counters.layout_passes.fetch_add(1, Ordering::Relaxed);
        ctx.run_layout(&mut self.child, size);
        ctx.place_child(&mut self.child, Point::ORIGIN);
        ctx.derive_baselines(&self.child);
    }

    fn compose(&mut self, _ctx: &mut ComposeCtx<'_>) {
        self.counters.compose_passes.fetch_add(1, Ordering::Relaxed);
    }

    fn paint(
        &mut self,
        _ctx: &mut PaintCtx<'_>,
        _props: &PropertiesRef<'_>,
        _painter: &mut Painter<'_>,
    ) {
    }

    fn accessibility_role(&self) -> Role {
        Role::GenericContainer
    }

    fn accessibility(
        &mut self,
        _ctx: &mut AccessCtx<'_>,
        _props: &PropertiesRef<'_>,
        _node: &mut Node,
    ) {
        self.counters
            .accessibility_passes
            .fetch_add(1, Ordering::Relaxed);
    }

    fn children_ids(&self) -> ChildrenIds {
        ChildrenIds::from_slice(&[self.child.id()])
    }

    fn accepts_pointer_interaction(&self) -> bool {
        false
    }
}

/// Headless Masonry Core host with in-memory font loading, IME workarounds (D4),
/// gated AccessKit generation, and pass instrumentation.
pub struct MasonryHost {
    root: RenderRoot,
    content_root_id: WidgetId,
    raw_signals: Rc<RefCell<Vec<RenderRootSignal>>>,
    signals: Vec<HostSignal>,
    counters: Arc<PassCounters>,
    stats: HostStats,
    use_system_fonts: bool,
    access_tree_active: bool,
    needs_redraw: bool,
    ime_composing: bool,
    ime_widget: Option<WidgetId>,
    last_ime_area: Option<(LogicalPosition<f64>, LogicalSize<f64>)>,
    /// The focused element is one to write into.
    takes_text: bool,
    /// What the user has copied, until somebody takes it.
    copied: Option<String>,
    /// What the user has made of the text of each field since the app has set it, oldest first.
    typed: HashMap<WidgetId, VecDeque<String>>,
    /// Keys that no element wanted.
    unused_keys: Vec<KeyboardEvent>,
    /// The last one is in front.
    overlays: Vec<Overlay>,
    /// Elements that look different because an overlay has opened or closed.
    touched: Vec<Rect>,
}

/// So many texts of one field can be on their way through the app. It is seconds of fast writing.
const MAX_TYPED: usize = 64;

/// Masonry only registers a font, so that a style can name it. Ordinary text names none.
fn add_font(root: &mut RenderRoot, any_widget: WidgetId, font: Font) {
    let found = root.register_fonts(font.0);
    let families: Vec<_> = found.into_iter().map(|(family, _)| family).collect();
    // All text was told to measure itself again. That happens after this edit.
    root.edit_widget(any_widget, |mut widget| {
        let (fonts, _) = widget.ctx.text_contexts();
        add_fallbacks(&mut fonts.collection, &families);
    });
}

impl MasonryHost {
    /// Construct a new headless [`MasonryHost`] around `root_widget`.
    pub fn new(root_widget: NewWidget<impl Widget + ?Sized>, config: HostConfig) -> Self {
        let counters = Arc::new(PassCounters::default());
        let wrapped = InstrumentedRoot::new(root_widget, Arc::clone(&counters));
        let content_root_id = wrapped.child_id();
        let instrumented_root = wrapped.prepare().with_props(Dimensions::MAX);

        let raw_signals = Rc::new(RefCell::new(Vec::<RenderRootSignal>::new()));
        let sink_queue = Rc::clone(&raw_signals);

        let mut fonts = config.fonts.into_iter();
        let first_font = fonts.next().map(|font| font.0);

        // D1: Always disable system fonts so the app never probes /etc/fonts or /usr/share/fonts.
        let use_system_fonts = false;
        let options = RenderRootOptions {
            default_properties: config
                .default_properties
                .unwrap_or_else(|| Arc::new(default_property_set())),
            use_system_fonts,
            size_policy: config.size_policy,
            size: config.size,
            scale_factor: config.scale_factor,
            test_font: first_font,
        };

        let mut root = RenderRoot::new(
            instrumented_root,
            move |signal| {
                sink_queue.borrow_mut().push(signal);
            },
            options,
        );

        for font in fonts {
            add_font(&mut root, content_root_id, font);
        }

        // Masonry 0.5 initializes every new WidgetState with `request_anim = true, needs_anim = true`.
        // Running a single zero-interval animation pass clears that initial flag on static widgets.
        let _ = root.handle_window_event(WindowEvent::AnimFrame(std::time::Duration::ZERO));

        let mut host = Self {
            root,
            content_root_id,
            raw_signals,
            signals: Vec::new(),
            counters,
            stats: HostStats::default(),
            use_system_fonts,
            access_tree_active: false,
            needs_redraw: true,
            ime_composing: false,
            ime_widget: None,
            last_ime_area: None,
            takes_text: false,
            copied: None,
            typed: HashMap::new(),
            unused_keys: Vec::new(),
            overlays: Vec::new(),
            touched: Vec::new(),
        };
        host.drain_raw_signals(false);
        host
    }

    /// Register an additional in-memory font blob at runtime. Text gets the letters from it that
    /// the fonts before do not have.
    pub fn register_font(&mut self, font: Font) {
        add_font(&mut self.root, self.content_root_id, font);
        self.drain_raw_signals(false);
    }

    /// Returns whether system font discovery was enabled (always `false` in FRT).
    pub fn uses_system_fonts(&self) -> bool {
        self.use_system_fonts
    }

    /// Returns the `WidgetId` of the user's root widget inside the host wrapper.
    pub fn content_root_id(&self) -> WidgetId {
        self.content_root_id
    }

    /// Returns the current physical window size.
    pub fn size(&self) -> PhysicalSize<u32> {
        self.root.size()
    }

    /// Returns the current scale factor.
    pub fn scale_factor(&self) -> f64 {
        self.root.scale_factor()
    }

    /// Returns whether AccessKit accessibility tree generation is enabled.
    pub fn access_tree_active(&self) -> bool {
        self.access_tree_active
    }

    /// Toggle AccessKit tree generation (off by default, matching FRT's screen-reader gating).
    pub fn set_screen_reader_active(&mut self, active: bool) {
        if active == self.access_tree_active {
            return;
        }
        self.access_tree_active = active;
        let event = if active {
            WindowEvent::EnableAccessTree
        } else {
            WindowEvent::DisableAccessTree
        };
        let _ = self.root.handle_window_event(event);
        self.drain_raw_signals(false);
    }

    /// Returns whether an IME composition is currently in progress.
    pub fn is_ime_composing(&self) -> bool {
        self.ime_composing
    }

    /// Returns the most recently reported IME cursor area, if any.
    pub fn last_ime_area(&self) -> Option<(LogicalPosition<f64>, LogicalSize<f64>)> {
        self.last_ime_area
    }

    /// Where the user writes, if the focused element is one to write into.
    pub fn text_area(&self) -> Option<Rect> {
        let widget = self.focused_widget().filter(|_| self.takes_text)?;
        match self.last_ime_area {
            Some((at, size)) => Some(Rect::from_origin_size(
                (at.x, at.y),
                (size.width, size.height),
            )),
            None => self.widget_window_rect(widget),
        }
    }

    /// Keys that no element wanted since the last call. For shortcuts of the app.
    pub fn take_unused_keys(&mut self) -> Vec<KeyboardEvent> {
        std::mem::take(&mut self.unused_keys)
    }

    /// What the user has copied since the last call.
    pub fn take_copied(&mut self) -> Option<String> {
        self.copied.take()
    }

    /// Returns whether Masonry has pending visual or accessibility changes that require a redraw.
    pub fn needs_redraw(&self) -> bool {
        self.needs_redraw
    }

    /// Returns whether any widget in the tree is requesting animation frames.
    pub fn needs_anim(&self) -> bool {
        self.root.needs_anim()
    }

    /// Explicitly mark the host as needing a redraw (for example after an external layer change).
    pub fn mark_needs_redraw(&mut self) {
        self.needs_redraw = true;
    }

    /// Returns a snapshot of all instrumentation counters.
    pub fn stats(&self) -> HostStats {
        HostStats {
            layout_passes: self.counters.layout_passes.load(Ordering::Relaxed),
            compose_passes: self.counters.compose_passes.load(Ordering::Relaxed),
            accessibility_passes: self.counters.accessibility_passes.load(Ordering::Relaxed),
            redraw_calls: self.stats.redraw_calls,
            rasterized_pixels: self.stats.rasterized_pixels,
            dirty_rects_drawn: self.stats.dirty_rects_drawn,
            layer_commits: self.stats.layer_commits,
        }
    }

    /// Record rasterization statistics from the renderer layer.
    pub fn record_raster_stats(&mut self, pixels: u64, dirty_rects: u64, committed: bool) {
        self.stats.rasterized_pixels += pixels;
        self.stats.dirty_rects_drawn += dirty_rects;
        if committed {
            self.stats.layer_commits += 1;
        }
    }

    /// Drain all signals collected since the last call.
    pub fn take_signals(&mut self) -> Vec<HostSignal> {
        std::mem::take(&mut self.signals)
    }

    /// Borrow currently queued signals without draining them.
    pub fn signals(&self) -> &[HostSignal] {
        &self.signals
    }

    /// Handle a window-level event (resize, rescale, animation frame, accessibility toggle).
    pub fn handle_window_event(&mut self, event: WindowEvent) -> Handled {
        match event {
            WindowEvent::EnableAccessTree => self.access_tree_active = true,
            WindowEvent::DisableAccessTree => self.access_tree_active = false,
            _ => {}
        }
        let handled = self.root.handle_window_event(event);
        self.drain_raw_signals(false);
        handled
    }

    /// Handle a pointer event.
    pub fn handle_pointer_event(&mut self, event: PointerEvent) -> Handled {
        let handled = self.root.handle_pointer_event(event);
        self.sync_ime_focus();
        self.drain_raw_signals(false);
        handled
    }

    /// Handle a text or IME event, applying the D4 workarounds for Masonry 0.5's `TextArea`:
    ///
    /// 1. When composing and `Ime::Commit` arrives, inject `Ime::Preedit("", None)` first so
    ///    `PlainEditor::insert_or_replace_selection` does not drop bytes from the committed text.
    /// 2. Suppress `TextAction::Changed` emitted by `TextArea` during active `Ime::Preedit`
    ///    composition so uncommitted preedit text never reaches app handlers.
    pub fn handle_text_event(&mut self, event: TextEvent) -> Handled {
        self.sync_ime_focus();

        match event {
            TextEvent::Ime(Ime::Preedit(text, cursor)) => {
                if text.is_empty() {
                    self.ime_composing = false;
                    self.ime_widget = None;
                } else {
                    self.ime_composing = true;
                    self.ime_widget = self.root.focused_widget();
                }
                let handled = self
                    .root
                    .handle_text_event(TextEvent::Ime(Ime::Preedit(text, cursor)));
                // Workaround #2 (D4): Masonry 0.5 emits TextAction::Changed during Preedit
                // despite its own comment saying not to. Suppress it.
                self.drain_raw_signals(true);
                self.sync_ime_focus();
                handled
            }
            TextEvent::Ime(Ime::Commit(text)) => {
                if self.ime_composing {
                    // Workaround #1 (D4): Masonry 0.5 drops leading bytes when Commit runs
                    // while a compose range is still active. Clear compose first.
                    let _ = self
                        .root
                        .handle_text_event(TextEvent::Ime(Ime::Preedit(String::new(), None)));
                    self.drain_raw_signals(true);
                    self.ime_composing = false;
                    self.ime_widget = None;
                }
                let handled = self
                    .root
                    .handle_text_event(TextEvent::Ime(Ime::Commit(text)));
                self.drain_raw_signals(false);
                self.sync_ime_focus();
                handled
            }
            TextEvent::Ime(Ime::Disabled) => {
                self.ime_composing = false;
                self.ime_widget = None;
                let handled = self.root.handle_text_event(TextEvent::Ime(Ime::Disabled));
                self.drain_raw_signals(true);
                handled
            }
            // The menus of Masonry 0.5 do not close with this key.
            TextEvent::Keyboard(key)
                if key.key == Key::Named(NamedKey::Escape)
                    && key.state == KeyState::Down
                    && self.menu().is_some() =>
            {
                if let Some(menu) = self.menu() {
                    self.close_overlay(menu);
                }
                Handled::Yes
            }
            // Masonry 0.5 writes every letter, also with `Ctrl`. The app gets it instead.
            TextEvent::Keyboard(key) if is_command(&key) => {
                self.unused_keys.push(key);
                Handled::No
            }
            other => {
                let handled = self.root.handle_text_event(other);
                self.sync_ime_focus();
                self.drain_raw_signals(false);
                handled
            }
        }
    }

    fn remember_typed(&mut self, area: WidgetId, action: &ErasedAction) {
        match action.downcast_ref::<TextAction>() {
            Some(TextAction::Changed(text)) => {
                let typed = self.typed.entry(area).or_default();
                if typed.len() == MAX_TYPED {
                    typed.pop_front();
                }
                typed.push_back(text.clone());
            }
            // Now it is the turn of the app, which may want the field to be empty again.
            Some(TextAction::Entered(_)) => {
                self.typed.remove(&area);
            }
            _ => {}
        }
    }

    /// The element inside of a field that has the text, and whether this is the text.
    fn text_of_field(&self, input: WidgetId, text: &str) -> Option<(WidgetId, bool)> {
        let input = self.root.get_widget(input)?;
        let area = input.downcast::<TextInput>()?.area_pod().id();
        let shown = self.root.get_widget(area)?;
        let is_same = shown.downcast::<TextArea<true>>()?.text() == text;
        Some((area, is_same))
    }

    /// Whether a field has this text now, no matter who has written it.
    pub(crate) fn field_shows(&self, input: WidgetId, text: &str) -> bool {
        self.text_of_field(input, text)
            .is_some_and(|(_, is_same)| is_same)
    }

    /// Show a text from the app in a field.
    ///
    /// The user may be faster than the app. While they write, texts come back that they have written a
    /// moment ago, and these would take away what they have written since then. So they do nothing, unless
    /// the field belongs to another row now.
    pub(crate) fn show_text(&mut self, input: WidgetId, text: &str, is_other_row: bool) {
        let Some((area, is_same)) = self.text_of_field(input, text) else {
            return;
        };
        let is_writing = !is_other_row && self.focused_widget() == Some(area);
        if let Some(typed) = self.typed.get_mut(&area).filter(|_| is_writing)
            && let Some(at) = typed.iter().position(|it| it == text)
        {
            typed.drain(..=at);
            return;
        }
        self.typed.remove(&area);
        if !is_same {
            self.edit_widget(area, |mut area| {
                TextArea::reset_text(&mut area.downcast::<TextArea<true>>(), text);
            });
        }
    }

    /// Replace the whole text of a field, as if the user had pasted another one: Masonry 0.5 does not do it
    /// for screen readers. Returns false if this is no such field.
    fn write_into(&mut self, field: WidgetId, text: &str) -> bool {
        let area = self.root.get_widget(field);
        let area = area.and_then(|area| {
            let length = area
                .downcast::<TextArea<true>>()?
                .text()
                .into_iter()
                .map(str::len)
                .sum();
            Some((length, area.ctx().is_disabled()))
        });
        let Some((length, is_disabled)): Option<(usize, bool)> = area else {
            return false;
        };
        if is_disabled {
            return true;
        }
        if self.ime_composing {
            // What the user has begun to write goes away together with the rest.
            self.handle_text_event(TextEvent::Ime(Ime::Preedit(String::new(), None)));
        }
        if self.focus_on(Some(field)) {
            self.edit_widget(field, |mut area| {
                TextArea::select_byte_range(&mut area.downcast::<TextArea<true>>(), 0, length);
            });
            self.handle_text_event(TextEvent::ClipboardPaste(text.into()));
        }
        true
    }

    /// Handle an AccessKit action request.
    pub fn handle_access_event(&mut self, request: ActionRequest) {
        // Whoever asks may not know yet that the element is gone, and Masonry expects that it exists.
        let roots = self.overlays.iter().map(|overlay| overlay.root);
        let mut next: Vec<_> = (roots.chain([self.content_root_id]))
            .filter_map(|root| self.root.get_widget(root))
            .collect();
        let target = loop {
            match next.pop() {
                None => return,
                Some(widget) if widget.ctx().is_stashed() => {}
                Some(widget) if widget.id() == request.target_node => break widget.id(),
                Some(widget) => next.extend(widget.children()),
            }
        };
        if let (Action::SetValue, Some(ActionData::Value(text))) = (request.action, &request.data)
            && self.write_into(target, text)
        {
            return;
        }
        self.root.handle_access_event(request);
        self.sync_ime_focus();
        self.drain_raw_signals(false);
    }

    /// Deliver due Masonry timers.
    pub fn handle_timers(&mut self) {
        self.root.handle_timers();
        self.drain_raw_signals(false);
    }

    /// Run `RenderRoot::redraw()` only if Masonry signaled that something needs redrawing.
    ///
    /// Returns `None` on clean frames with zero paint passes and zero AccessKit builds.
    pub fn redraw_if_needed(&mut self) -> Option<(VisualLayerPlan, Option<TreeUpdate>)> {
        if !self.needs_redraw {
            return None;
        }
        Some(self.redraw())
    }

    /// Force a Masonry paint pass (and optional AccessKit pass if `access_tree_active`).
    pub fn redraw(&mut self) -> (VisualLayerPlan, Option<TreeUpdate>) {
        self.stats.redraw_calls += 1;
        let (plan, tree_update) = self.root.redraw();
        // `RenderRoot::redraw()` runs `run_rewrite_passes()` *before* `run_paint_pass()`, which
        // emits a redundant `RequestRedraw` for the paint pass that immediately follows.
        let before = self.overlays.len();
        let _ = self.drain_raw_signals_inner(false, true);
        self.needs_redraw = self.root.needs_rewrite_passes() || self.overlays.len() != before;
        let a11y = if self.access_tree_active {
            tree_update
        } else {
            None
        };
        (plan, a11y)
    }

    /// Returns the currently focused widget, if any.
    pub fn focused_widget(&self) -> Option<WidgetId> {
        self.root.focused_widget()
    }

    /// Focus a widget by ID (or clear focus with `None`).
    pub fn focus_on(&mut self, id: Option<WidgetId>) -> bool {
        let ok = self.root.focus_on(id);
        self.sync_ime_focus();
        self.drain_raw_signals(false);
        ok
    }

    /// Set the fallback widget for text events when nothing is focused.
    pub fn set_focus_fallback(&mut self, id: Option<WidgetId>) -> bool {
        self.root.set_focus_fallback(id)
    }

    /// Returns the current cursor icon.
    pub fn cursor_icon(&self) -> CursorIcon {
        self.root.cursor_icon()
    }

    /// Check whether a widget exists in the Masonry tree.
    pub fn has_widget(&self, id: WidgetId) -> bool {
        self.root.has_widget(id)
    }

    /// Fetch a read-only reference to a widget by ID.
    pub fn get_widget(&self, id: WidgetId) -> Option<WidgetRef<'_, dyn Widget>> {
        self.root.get_widget(id)
    }

    /// Fetch a read-only reference to a widget by tag.
    pub fn get_widget_with_tag<W: Widget + FromDynWidget + ?Sized>(
        &self,
        tag: WidgetTag<W>,
    ) -> Option<WidgetRef<'_, W>> {
        self.root.get_widget_with_tag(tag)
    }

    /// Return a widget's axis-aligned bounding box in window logical coordinates.
    pub fn widget_bounding_box(&self, id: WidgetId) -> Option<Rect> {
        self.root.get_widget(id).map(|w| w.ctx().bounding_box())
    }

    /// Return a widget's border-box transformed into window logical coordinates.
    pub fn widget_window_rect(&self, id: WidgetId) -> Option<Rect> {
        let w = self.root.get_widget(id)?;
        let rect = w.ctx().border_box();
        let transform = w.ctx().window_transform();
        Some(transform.transform_rect_bbox(rect))
    }

    /// Mutate a specific widget by ID and collect any resulting Masonry signals.
    #[track_caller]
    pub fn edit_widget<R>(
        &mut self,
        id: WidgetId,
        f: impl FnOnce(WidgetMut<'_, dyn Widget>) -> R,
    ) -> R {
        let res = self.root.edit_widget(id, f);
        self.sync_ime_focus();
        self.drain_raw_signals(false);
        res
    }

    /// Mutate a specific widget by tag and collect any resulting Masonry signals.
    #[track_caller]
    pub fn edit_widget_with_tag<R, W: Widget + FromDynWidget + ?Sized>(
        &mut self,
        tag: WidgetTag<W>,
        f: impl FnOnce(WidgetMut<'_, W>) -> R,
    ) -> R {
        let res = self.root.edit_widget_with_tag(tag, f);
        self.sync_ime_focus();
        self.drain_raw_signals(false);
        res
    }

    /// Mutate the user's root widget inside the host wrapper.
    pub fn edit_content_root<R>(&mut self, f: impl FnOnce(WidgetMut<'_, dyn Widget>) -> R) -> R {
        self.edit_widget(self.content_root_id, f)
    }

    /// Add an overlay subwindow (popup, tooltip, menu) at `pos` in window coordinates.
    pub fn add_subwindow(
        &mut self,
        id: SubwindowId,
        root: NewWidget<impl Widget + ?Sized>,
        pos: Point,
    ) -> SubwindowId {
        self.show_overlay(id, false, root.erased(), pos);
        self.drain_raw_signals(false);
        id
    }

    fn show_overlay(
        &mut self,
        id: SubwindowId,
        is_tooltip: bool,
        root: NewWidget<dyn Widget>,
        at: Point,
    ) {
        let overlay = Overlay {
            id,
            root: root.id(),
            is_tooltip,
            anchor: self.element_above(at),
        };
        self.root.add_subwindow(id, root, at);
        self.touched.push(overlay.anchor);
        self.overlays.push(overlay);
        self.needs_redraw = true;
    }

    /// The element whose lower left corner is at this point. Masonry only says where a menu begins, and
    /// not to which element it belongs. Those around it may end at the same corner, so the smallest one
    /// counts.
    fn element_above(&self, at: Point) -> Rect {
        let mut found: Option<Rect> = None;
        let roots = self.overlays.iter().rev().map(|overlay| overlay.root);
        for root in roots.chain([self.content_root_id]) {
            let mut next: Vec<_> = self.root.get_widget(root).into_iter().collect();
            while let Some(widget) = next.pop() {
                let transform = widget.ctx().window_transform();
                let area = transform.transform_rect_bbox(widget.ctx().border_box());
                if area.area() > 0.0
                    && (Point::new(area.x0, area.y1) - at).hypot() < 1.0
                    && found.is_none_or(|found| area.area() < found.area())
                {
                    found = Some(area);
                }
                next.extend(widget.children());
            }
            if found.is_some() {
                break;
            }
        }
        found.unwrap_or(Rect::from_origin_size(at, (1.0, 1.0)))
    }

    /// Everything in front of the other elements. The last one is in front.
    pub fn overlays(&self) -> &[Overlay] {
        &self.overlays
    }

    /// The menu in front of all others.
    fn menu(&self) -> Option<SubwindowId> {
        let mut overlays = self.overlays.iter().rev();
        overlays.find(|it| !it.is_tooltip).map(|it| it.id)
    }

    /// The one that is at this point of the pane, if an element there could be clicked.
    pub fn overlay_at(&self, at: Point) -> Option<&Overlay> {
        let mut overlays = self.overlays.iter().rev().filter(|it| !it.is_tooltip);
        overlays.find(|it| {
            let area = self.widget_window_rect(it.root);
            area.is_some_and(|area| area.contains(at))
        })
    }

    /// Whether the pointer can do something at this point of the overlay in front.
    pub(crate) fn has_overlay_element(&self, at: Point) -> bool {
        let overlay = self.overlay_at(at);
        let root = overlay.and_then(|overlay| self.root.get_widget(overlay.root));
        root.is_some_and(|root| root.find_widget_under_pointer(at).is_some())
    }

    /// Close an overlay, and tell the element that has opened it.
    pub fn close_overlay(&mut self, id: SubwindowId) {
        let overlay = self.overlays.iter().find(|overlay| overlay.id == id);
        if let Some(root) = overlay.map(|overlay| overlay.root) {
            self.edit_widget(root, |mut root| root.ctx.remove_subwindow(id));
        }
    }

    /// Parts of the pane that look different because an overlay has opened or closed since the last
    /// call.
    pub(crate) fn take_touched(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.touched)
    }

    /// Access the underlying Masonry [`RenderRoot`] directly when needed.
    pub fn render_root(&self) -> &RenderRoot {
        &self.root
    }

    /// Mutable access to the underlying Masonry [`RenderRoot`].
    ///
    /// Prefer the wrapper methods on [`MasonryHost`] so IME state and signals stay synchronized.
    pub fn render_root_mut(&mut self) -> &mut RenderRoot {
        &mut self.root
    }

    fn sync_ime_focus(&mut self) {
        if self.ime_composing && self.root.focused_widget() != self.ime_widget {
            self.ime_composing = false;
            self.ime_widget = None;
        }
    }

    fn drain_raw_signals(&mut self, suppress_text_changed: bool) {
        let _ = self.drain_raw_signals_inner(suppress_text_changed, false);
    }

    fn drain_raw_signals_inner(
        &mut self,
        suppress_text_changed: bool,
        ignore_satisfied_redraw: bool,
    ) -> bool {
        let mut saw_anim = false;
        let raw: Vec<RenderRootSignal> = std::mem::take(&mut *self.raw_signals.borrow_mut());
        for signal in raw {
            match signal {
                RenderRootSignal::Action(action, widget_id) => {
                    if suppress_text_changed
                        && matches!(
                            action.downcast_ref::<TextAction>(),
                            Some(TextAction::Changed(_))
                        )
                    {
                        continue;
                    }
                    self.remember_typed(widget_id, &action);
                    self.signals.push(HostSignal::Action { widget_id, action });
                }
                RenderRootSignal::RequestRedraw => {
                    if !ignore_satisfied_redraw {
                        self.needs_redraw = true;
                        self.signals.push(HostSignal::RequestRedraw);
                    }
                }
                RenderRootSignal::RequestAnimFrame => {
                    saw_anim = true;
                    self.signals.push(HostSignal::RequestAnimFrame);
                }
                RenderRootSignal::StartIme => {
                    (self.takes_text, self.last_ime_area) = (true, None);
                    self.signals.push(HostSignal::StartIme);
                }
                RenderRootSignal::EndIme => {
                    self.ime_composing = false;
                    self.ime_widget = None;
                    self.takes_text = false;
                    self.signals.push(HostSignal::EndIme);
                }
                RenderRootSignal::ImeMoved(position, size) => {
                    self.last_ime_area = Some((position, size));
                    self.signals.push(HostSignal::ImeMoved { position, size });
                }
                RenderRootSignal::SetCursor(cursor) => {
                    self.signals.push(HostSignal::SetCursor(cursor));
                }
                RenderRootSignal::ClipboardStore(text) => {
                    self.copied = Some(text.clone());
                    self.signals.push(HostSignal::ClipboardStore(text));
                }
                RenderRootSignal::UnhandledTextEvent(TextEvent::Keyboard(key)) => {
                    self.unused_keys.push(key);
                }
                RenderRootSignal::UnhandledTextEvent(event) => {
                    self.signals.push(HostSignal::UnhandledTextEvent(event));
                }
                RenderRootSignal::SetSize(size) => {
                    self.signals.push(HostSignal::SetSize(size));
                }
                RenderRootSignal::NewSubwindow(id, kind, root, at) => {
                    let is_tooltip = matches!(kind, SubwindowType::Tooltip(_));
                    self.show_overlay(id, is_tooltip, root, at);
                }
                RenderRootSignal::RemoveSubwindow(id) => {
                    // Several events may have asked for it before it was gone.
                    if let Some(at) = self.overlays.iter().position(|it| it.id == id) {
                        self.touched.push(self.overlays.remove(at).anchor);
                        self.root.remove_subwindow(id);
                        self.needs_redraw = true;
                    }
                }
                RenderRootSignal::RepositionSubwindow(id, at) => {
                    if self.overlays.iter().any(|it| it.id == id) {
                        self.root.reposition_subwindow(id, at);
                        self.needs_redraw = true;
                    }
                }
                other => {
                    self.signals.push(HostSignal::Other(Box::new(other)));
                }
            }
        }
        // An overlay that has just been added or removed may have something to say as well.
        if !self.raw_signals.borrow().is_empty() {
            saw_anim |=
                self.drain_raw_signals_inner(suppress_text_changed, ignore_satisfied_redraw);
        }
        saw_anim
    }
}
