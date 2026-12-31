//! Declarative retained UI elements built once onto Masonry Core widgets.

use std::any::TypeId;
use std::sync::Arc;

use masonry::properties::Gap;
use masonry::properties::types::{CrossAxisAlignment, MainAxisAlignment};
use masonry::widgets::{
    Badge as MasonryBadge, Button as MasonryButton, Checkbox as MasonryCheckbox, Flex,
    Label as MasonryLabel, Selector as MasonrySelector, TextInput as MasonryTextInput,
};
use masonry_core::accesskit::{Node, Role};
use masonry_core::core::{
    AccessCtx, ChildrenIds, LayoutCtx, MeasureCtx, NewWidget, NoAction, PaintCtx, PropertiesMut,
    PropertiesRef, RegisterCtx, Update, UpdateCtx, Widget, WidgetId, WidgetMut, WidgetPod,
};
use masonry_core::imaging::Painter;
use masonry_core::kurbo::{Axis, Point, Size};
use masonry_core::layout::{AsUnit, LenReq, Length};
use masonry_core::properties::Padding;

use crate::binding::{BindingTable, BoundValue, PropertyTarget, Value, WidgetHandler};

/// Context passed once while constructing a retained UI tree and populating its [`BindingTable`].
pub struct BuildCx<C> {
    pub(crate) table: BindingTable<C>,
}

impl<C> Default for BuildCx<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> BuildCx<C> {
    pub fn new() -> Self {
        Self {
            table: BindingTable::new(),
        }
    }

    pub fn into_table(self) -> BindingTable<C> {
        self.table
    }
}

/// The finished widget tree of an element, for a [`MasonryHost`](crate::MasonryHost).
pub type RootWidget = NewWidget<dyn Widget>;

/// Build a retained Masonry widget tree and its flat [`BindingTable`] from a declarative root
/// element. The description runs **once**.
pub fn build_ui<C, E: Element<C>>(root: E) -> (RootWidget, BindingTable<C>) {
    let mut cx = BuildCx::new();
    let widget = root.build(&mut cx);
    (widget, cx.into_table())
}

/// A declarative UI element that builds a retained Masonry widget subtree and registers its
/// property bindings and command handlers once.
pub trait Element<C> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget>;
}

/// Non-interactive text label (`Label.text` -> [`WorkClass::Layout`](crate::binding::WorkClass::Layout)).
pub struct Label {
    text: Value<Arc<str>>,
}

impl Label {
    pub fn new(text: impl Into<Value<Arc<str>>>) -> Self {
        Self { text: text.into() }
    }
}

impl<C> Element<C> for Label {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let (initial, binding) = match self.text {
            Value::Static(s) => (s, None),
            Value::Bound(b) => (Arc::clone(&b.initial), Some(b)),
        };
        let widget = MasonryLabel::new(Arc::clone(&initial)).prepare();
        let id = widget.id();
        if let Some(b) = binding {
            let eval = b.eval;
            cx.table.register_binding(
                b.source,
                PropertyTarget::LabelText(id),
                BoundValue::Text(initial),
                Box::new(move |tables, fs| eval(tables, fs).map(BoundValue::Text)),
            );
        }
        widget.erased()
    }
}

/// Checkbox (`Checkbox.checked` -> [`WorkClass::PaintOnly`](crate::binding::WorkClass::PaintOnly)).
///
/// Clicking emits a command via `on_toggle`; it never mutates `checked` directly.
pub struct Checkbox<C> {
    checked: Value<bool>,
    label: Value<Arc<str>>,
    on_toggle: Option<Box<dyn Fn(bool) -> C>>,
}

impl<C> Checkbox<C> {
    pub fn new(checked: impl Into<Value<bool>>) -> Self {
        Self {
            checked: checked.into(),
            label: Value::Static(Arc::from("")),
            on_toggle: None,
        }
    }

    pub fn with_label(mut self, label: impl Into<Value<Arc<str>>>) -> Self {
        self.label = label.into();
        self
    }

    pub fn on_toggle(mut self, handler: impl Fn(bool) -> C + 'static) -> Self {
        self.on_toggle = Some(Box::new(handler));
        self
    }
}

impl<C: 'static> Element<C> for Checkbox<C> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let (initial_checked, checked_binding) = match self.checked {
            Value::Static(v) => (v, None),
            Value::Bound(b) => (b.initial, Some(b)),
        };
        let (initial_label, label_binding) = match self.label {
            Value::Static(s) => (s, None),
            Value::Bound(b) => (Arc::clone(&b.initial), Some(b)),
        };
        let widget = MasonryCheckbox::new(initial_checked, Arc::clone(&initial_label)).prepare();
        let id = widget.id();
        if let Some(b) = checked_binding {
            let eval = b.eval;
            cx.table.register_binding(
                b.source,
                PropertyTarget::CheckboxChecked(id),
                BoundValue::Bool(initial_checked),
                Box::new(move |tables, fs| eval(tables, fs).map(BoundValue::Bool)),
            );
        }
        if let Some(b) = label_binding {
            let eval = b.eval;
            cx.table.register_binding(
                b.source,
                PropertyTarget::CheckboxLabel(id),
                BoundValue::Text(initial_label),
                Box::new(move |tables, fs| eval(tables, fs).map(BoundValue::Text)),
            );
        }
        if let Some(handler) = self.on_toggle {
            cx.table
                .register_handler(id, WidgetHandler::CheckboxToggle(handler));
        }
        widget.erased()
    }
}

/// Push button emitting a command via `on_click`.
pub struct Button<C> {
    label: Value<Arc<str>>,
    on_click: Option<Box<dyn Fn() -> C>>,
}

impl<C> Button<C> {
    pub fn new(label: impl Into<Value<Arc<str>>>) -> Self {
        Self {
            label: label.into(),
            on_click: None,
        }
    }

    pub fn on_click(mut self, handler: impl Fn() -> C + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl<C: 'static> Element<C> for Button<C> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let (initial, binding) = match self.label {
            Value::Static(s) => (s, None),
            Value::Bound(b) => (Arc::clone(&b.initial), Some(b)),
        };
        let widget = MasonryButton::with_text(Arc::clone(&initial)).prepare();
        let id = widget.id();
        if let Some(b) = binding {
            let eval = b.eval;
            cx.table.register_binding(
                b.source,
                PropertyTarget::ButtonText(id),
                BoundValue::Text(initial),
                Box::new(move |tables, fs| eval(tables, fs).map(BoundValue::Text)),
            );
        }
        if let Some(handler) = self.on_click {
            cx.table
                .register_handler(id, WidgetHandler::ButtonClick(handler));
        }
        widget.erased()
    }
}

/// Shows one of several options. A click opens a menu with all of them, which can leave the window.
pub struct Selector<C> {
    options: Vec<String>,
    selected: usize,
    on_select: Option<Box<dyn Fn(usize) -> C>>,
}

impl<C> Selector<C> {
    /// The first option is selected.
    pub fn new(options: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            options: options.into_iter().map(Into::into).collect(),
            selected: 0,
            on_select: None,
        }
    }

    pub fn selected(mut self, option: usize) -> Self {
        self.selected = option;
        self
    }

    /// The user has chosen the option with this number, and sees it already.
    pub fn on_select(mut self, handler: impl Fn(usize) -> C + 'static) -> Self {
        self.on_select = Some(Box::new(handler));
        self
    }
}

impl<C: 'static> Element<C> for Selector<C> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let widget = MasonrySelector::new(self.options).with_selected_option(self.selected);
        let widget = widget.prepare();
        if let Some(handler) = self.on_select {
            cx.table
                .register_handler(widget.id(), WidgetHandler::Selection(handler));
        }
        widget.erased()
    }
}

/// Non-interactive pill badge (`Badge.text` -> [`WorkClass::Layout`](crate::binding::WorkClass::Layout)).
pub struct Badge {
    text: Value<Arc<str>>,
}

impl Badge {
    pub fn new(text: impl Into<Value<Arc<str>>>) -> Self {
        Self { text: text.into() }
    }
}

impl<C> Element<C> for Badge {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let (initial, binding) = match self.text {
            Value::Static(s) => (s, None),
            Value::Bound(b) => (Arc::clone(&b.initial), Some(b)),
        };
        let widget = MasonryBadge::with_text(Arc::clone(&initial)).prepare();
        let id = widget.id();
        if let Some(b) = binding {
            let eval = b.eval;
            cx.table.register_binding(
                b.source,
                PropertyTarget::BadgeText(id),
                BoundValue::Text(initial),
                Box::new(move |tables, fs| eval(tables, fs).map(BoundValue::Text)),
            );
        }
        widget.erased()
    }
}

/// Single-line editable text input with IME support via [`MasonryHost`](crate::host::MasonryHost).
pub struct TextInput<C> {
    text: Value<Arc<str>>,
    placeholder: Option<Arc<str>>,
    on_change: Option<Box<dyn Fn(String) -> C>>,
    on_enter: Option<Box<dyn Fn(String) -> C>>,
    on_cancel: Option<Box<dyn Fn() -> C>>,
}

impl<C> TextInput<C> {
    pub fn new(text: impl Into<Value<Arc<str>>>) -> Self {
        Self {
            text: text.into(),
            placeholder: None,
            on_change: None,
            on_enter: None,
            on_cancel: None,
        }
    }

    pub fn with_placeholder(mut self, placeholder: impl Into<Arc<str>>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn on_change(mut self, handler: impl Fn(String) -> C + 'static) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }

    pub fn on_enter(mut self, handler: impl Fn(String) -> C + 'static) -> Self {
        self.on_enter = Some(Box::new(handler));
        self
    }

    pub fn on_cancel(mut self, handler: impl Fn() -> C + 'static) -> Self {
        self.on_cancel = Some(Box::new(handler));
        self
    }
}

impl<C: 'static> Element<C> for TextInput<C> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let (initial, binding) = match self.text {
            Value::Static(s) => (s, None),
            Value::Bound(b) => (Arc::clone(&b.initial), Some(b)),
        };
        let mut inner = MasonryTextInput::new(&initial);
        if let Some(ph) = self.placeholder {
            inner = inner.with_placeholder(ph);
        }
        let area_id = inner.area_pod().id();
        let widget = inner.prepare();
        let input_id = widget.id();
        if let Some(b) = binding {
            let eval = b.eval;
            cx.table.register_binding(
                b.source,
                PropertyTarget::TextInputText(input_id),
                BoundValue::Text(initial),
                Box::new(move |tables, fs| eval(tables, fs).map(BoundValue::Text)),
            );
        }
        if let Some(handler) = self.on_change {
            cx.table
                .register_handler(area_id, WidgetHandler::TextChange(handler));
        }
        if let Some(handler) = self.on_enter {
            cx.table
                .register_handler(area_id, WidgetHandler::TextEnter(handler));
        }
        if let Some(handler) = self.on_cancel {
            cx.table
                .register_handler(area_id, WidgetHandler::TextCancel(handler));
        }
        widget.erased()
    }
}

/// Masonry widget implementing conditional show/hide (`When`) without recreating or disturbing
/// sibling widgets. When hidden, the child is stashed (0 layout, 0 paint, 0 AccessKit) and
/// measures as zero size.
pub struct WhenSlot {
    visible: bool,
    child: WidgetPod<dyn Widget>,
}

impl WhenSlot {
    pub fn new(visible: bool, child: NewWidget<dyn Widget>) -> Self {
        Self {
            visible,
            child: child.to_pod(),
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn child_id(&self) -> WidgetId {
        self.child.id()
    }

    /// Toggle visibility (`WorkClass::Structure`). No-op if `visible == self.visible`.
    pub fn set_visible(this: &mut WidgetMut<'_, Self>, visible: bool) {
        if this.widget.visible == visible {
            return;
        }
        this.widget.visible = visible;
        this.ctx.set_stashed(&mut this.widget.child, !visible);
        this.ctx.request_layout();
        this.ctx.request_render();
    }
}

impl Widget for WhenSlot {
    type Action = NoAction;

    fn register_children(&mut self, ctx: &mut RegisterCtx<'_>) {
        ctx.register_child(&mut self.child);
    }

    fn update(&mut self, ctx: &mut UpdateCtx<'_>, _props: &mut PropertiesMut<'_>, event: &Update) {
        if matches!(event, Update::WidgetAdded) {
            ctx.set_stashed(&mut self.child, !self.visible);
        }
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
        if !self.visible {
            return Length::ZERO;
        }
        ctx.redirect_measurement(&mut self.child, axis, cross_length)
    }

    fn layout(&mut self, ctx: &mut LayoutCtx<'_>, _props: &PropertiesRef<'_>, size: Size) {
        if !self.visible {
            return;
        }
        ctx.run_layout(&mut self.child, size);
        ctx.place_child(&mut self.child, Point::ORIGIN);
        ctx.derive_baselines(&self.child);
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
    }

    fn children_ids(&self) -> ChildrenIds {
        ChildrenIds::from_slice(&[self.child.id()])
    }

    fn accepts_pointer_interaction(&self) -> bool {
        false
    }
}

/// Conditional element: shows `child()` when `cond` is true and stashes it (taking 0 space,
/// 0 layout, 0 paint, 0 AccessKit) when `cond` is false.
pub struct When<C, E: Element<C>> {
    cond: Value<bool>,
    child: E,
    _marker: std::marker::PhantomData<C>,
}

impl<C, E: Element<C>> When<C, E> {
    pub fn new(cond: impl Into<Value<bool>>, child: impl FnOnce() -> E) -> Self {
        Self {
            cond: cond.into(),
            child: child(),
            _marker: std::marker::PhantomData,
        }
    }
}

impl<C, E: Element<C>> Element<C> for When<C, E> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let (initial, binding) = match self.cond {
            Value::Static(v) => (v, None),
            Value::Bound(b) => (b.initial, Some(b)),
        };
        let child_widget = self.child.build(cx);
        let slot = WhenSlot::new(initial, child_widget).prepare();
        let id = slot.id();
        if let Some(b) = binding {
            let eval = b.eval;
            cx.table.register_binding(
                b.source,
                PropertyTarget::WhenVisible(id),
                BoundValue::Visible(initial),
                Box::new(move |tables, fs| eval(tables, fs).map(BoundValue::Visible)),
            );
        }
        slot.erased()
    }
}

/// Placeholder Masonry widget for an externally rendered 3D / GPU layer.
///
/// Participates in layout and sizing, paints **nothing** on the CPU, and reports its exact
/// window-space bounds so Phase E emits a `Layer { content: Image { external_id }, .. }`.
pub struct External3DWidget {
    external_id: u64,
    preferred_size: Size,
}

impl External3DWidget {
    pub fn new(external_id: u64, preferred_size: Size) -> Self {
        Self {
            external_id,
            preferred_size,
        }
    }

    pub fn external_id(&self) -> u64 {
        self.external_id
    }

    pub fn preferred_size(&self) -> Size {
        self.preferred_size
    }
}

impl Widget for External3DWidget {
    type Action = NoAction;

    fn register_children(&mut self, _ctx: &mut RegisterCtx<'_>) {}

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

    fn layout(&mut self, _ctx: &mut LayoutCtx<'_>, _props: &PropertiesRef<'_>, _size: Size) {}

    fn paint(
        &mut self,
        _ctx: &mut PaintCtx<'_>,
        _props: &PropertiesRef<'_>,
        _painter: &mut Painter<'_>,
    ) {
        // External 3D viewport is composited from the GPU process layer; draw 0 CPU pixels.
    }

    fn accessibility_role(&self) -> Role {
        Role::Canvas
    }

    fn accessibility(
        &mut self,
        _ctx: &mut AccessCtx<'_>,
        _props: &PropertiesRef<'_>,
        node: &mut Node,
    ) {
        node.set_label(format!("External3D #{}", self.external_id));
    }

    fn children_ids(&self) -> ChildrenIds {
        ChildrenIds::new()
    }
}

/// Declarative placeholder for an externally rendered 3D viewport.
pub struct External3D {
    external_id: u64,
    preferred_size: Size,
}

impl External3D {
    pub fn new(external_id: u64, width: f64, height: f64) -> Self {
        Self {
            external_id,
            preferred_size: Size::new(width, height),
        }
    }
}

impl<C> Element<C> for External3D {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let widget = External3DWidget::new(self.external_id, self.preferred_size).prepare();
        cx.table.register_external_3d(self.external_id, widget.id());
        widget.erased()
    }
}

type ChildBuilder<C> = Box<dyn FnOnce(&mut BuildCx<C>) -> NewWidget<dyn Widget>>;

enum FlexChild<C> {
    Fixed(ChildBuilder<C>),
    Flex(ChildBuilder<C>, f64),
}

/// Horizontal retained container (`Flex::row`).
pub struct Row<C> {
    children: Vec<FlexChild<C>>,
    gap: f64,
    padding: f64,
    cross_align: CrossAxisAlignment,
    main_align: MainAxisAlignment,
}

impl<C> Default for Row<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> Row<C> {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
            gap: 8.0,
            padding: 0.0,
            cross_align: CrossAxisAlignment::Center,
            main_align: MainAxisAlignment::Start,
        }
    }

    pub fn gap(mut self, gap: f64) -> Self {
        self.gap = gap;
        self
    }

    pub fn padding(mut self, padding: f64) -> Self {
        self.padding = padding;
        self
    }

    pub fn cross_axis_alignment(mut self, align: CrossAxisAlignment) -> Self {
        self.cross_align = align;
        self
    }

    pub fn main_axis_alignment(mut self, align: MainAxisAlignment) -> Self {
        self.main_align = align;
        self
    }

    pub fn child<E: Element<C> + 'static>(mut self, child: E) -> Self {
        self.children
            .push(FlexChild::Fixed(Box::new(|cx| child.build(cx))));
        self
    }

    pub fn flex_child<E: Element<C> + 'static>(mut self, child: E, flex: f64) -> Self {
        self.children
            .push(FlexChild::Flex(Box::new(|cx| child.build(cx)), flex));
        self
    }
}

impl<C> Element<C> for Row<C> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let mut flex = Flex::row()
            .cross_axis_alignment(self.cross_align)
            .main_axis_alignment(self.main_align);
        for child in self.children {
            flex = match child {
                FlexChild::Fixed(f) => flex.with_fixed(f(cx)),
                FlexChild::Flex(f, weight) => flex.with(f(cx), weight),
            };
        }
        let mut prepared = flex.prepare().with_props(Gap::new(self.gap.px()));
        if self.padding > 0.0 {
            prepared = prepared.with_props(Padding::all(self.padding.px()));
        }
        prepared.erased()
    }
}

/// Vertical retained container (`Flex::column`).
pub struct Column<C> {
    children: Vec<FlexChild<C>>,
    gap: f64,
    padding: f64,
    cross_align: CrossAxisAlignment,
    main_align: MainAxisAlignment,
}

impl<C> Default for Column<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> Column<C> {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
            gap: 8.0,
            padding: 0.0,
            cross_align: CrossAxisAlignment::Start,
            main_align: MainAxisAlignment::Start,
        }
    }

    pub fn gap(mut self, gap: f64) -> Self {
        self.gap = gap;
        self
    }

    pub fn padding(mut self, padding: f64) -> Self {
        self.padding = padding;
        self
    }

    pub fn cross_axis_alignment(mut self, align: CrossAxisAlignment) -> Self {
        self.cross_align = align;
        self
    }

    pub fn main_axis_alignment(mut self, align: MainAxisAlignment) -> Self {
        self.main_align = align;
        self
    }

    pub fn child<E: Element<C> + 'static>(mut self, child: E) -> Self {
        self.children
            .push(FlexChild::Fixed(Box::new(|cx| child.build(cx))));
        self
    }

    pub fn flex_child<E: Element<C> + 'static>(mut self, child: E, flex: f64) -> Self {
        self.children
            .push(FlexChild::Flex(Box::new(|cx| child.build(cx)), flex));
        self
    }
}

impl<C> Element<C> for Column<C> {
    fn build(self, cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        let mut flex = Flex::column()
            .cross_axis_alignment(self.cross_align)
            .main_axis_alignment(self.main_align);
        for child in self.children {
            flex = match child {
                FlexChild::Fixed(f) => flex.with_fixed(f(cx)),
                FlexChild::Flex(f, weight) => flex.with(f(cx), weight),
            };
        }
        let mut prepared = flex.prepare().with_props(Gap::new(self.gap.px()));
        if self.padding > 0.0 {
            prepared = prepared.with_props(Padding::all(self.padding.px()));
        }
        prepared.erased()
    }
}

/// Pass an already-constructed Masonry widget (such as `KeyedList`) into a declarative container.
pub struct RawWidget(pub NewWidget<dyn Widget>);

impl<C> Element<C> for RawWidget {
    fn build(self, _cx: &mut BuildCx<C>) -> NewWidget<dyn Widget> {
        self.0
    }
}
