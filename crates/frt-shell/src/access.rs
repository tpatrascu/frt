//! Screen readers: what our windows say to them, and what the user does with them.
//!
//! Nothing of this exists before the broker has said that there is one. Each window has its own tree.
//! We say what we draw ourselves, and each app has a tree of its own below its pane, under the name that
//! we give it. So an app can say anything about its own pane, but nothing about a window, a tab or a
//! question of the broker.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use accesskit::{
    Action, ActionData, ActionHandler, ActionRequest, ActivationHandler, Affine,
    DeactivationHandler, Node, NodeId, Rect as Area, Role, TextPosition, Toggled, TreeId, TreeInfo,
    TreeUpdate, Uuid,
};
use accesskit_unix::Adapter;
use frt_ipc::ServiceHandle;
use frt_ui::paint::Rect as Exact;

use crate::chrome::{self, Named, Spot};
use crate::elements::{Elements, act_of};
use crate::layout::{Arranged, PaneNo, Rect, Window, WindowNo};
use crate::prompt::{Control, Question};
use crate::proto::pane::Event;
use crate::proto::{AccessAct, AccessPoint, AccessSelection};
use crate::service::{FIRST_PAGE, Open, Service};

/// The number of an element of ours has its kind in the highest byte.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Window = 1,
    Tabs,
    Tab,
    CloseTab,
    /// New tab, minimize, maximize, close, leave fullscreen.
    Button,
    Pane,
    FullPane,
    ClosePane,
    /// Below it is what the app says.
    App,
    Lines,
    Line,
    Prompt,
    Said,
    Status,
    /// What is written in a field.
    Written,
}

/// The largest number of an element.
const MOST: u64 = (1 << 56) - 1;

fn id(kind: Kind, number: u64) -> NodeId {
    NodeId((kind as u64) << 56 | number)
}

const WINDOW: NodeId = NodeId((Kind::Window as u64) << 56);
/// More lines than any page of ours has.
const MAX_LINES: usize = 1 << 16;
/// The user does not write more than this at once, and an app must be able to read it.
const MAX_TEXT: usize = 64 * 1024;

fn tree_of(pane: PaneNo) -> TreeId {
    TreeId(Uuid::from_u128(1 << 64 | u128::from(pane.0)))
}

fn pane_of(tree: TreeId) -> Option<PaneNo> {
    let number = tree.0.as_u128();
    (number >> 64 == 1).then_some(PaneNo(number as u64))
}

/// What our own elements of a window say, and what a press on them does.
#[derive(Debug)]
struct Ours {
    nodes: HashMap<NodeId, Node>,
    spots: HashMap<NodeId, Spot>,
    focus: NodeId,
}

impl Ours {
    fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            spots: HashMap::new(),
            focus: WINDOW,
        }
    }

    fn put(&mut self, id: NodeId, role: Role, name: &str, place: Option<Exact>) -> &mut Node {
        let mut node = Node::new(role);
        if role == Role::Label {
            node.set_value(name);
        } else if !name.is_empty() {
            node.set_label(name);
        }
        if let Some(at) = place {
            node.set_bounds(Area::new(at.x0, at.y0, at.x1, at.y1));
        }
        self.nodes.entry(id).insert_entry(node).into_mut()
    }

    /// A line is known by what it says, and not by its place. Otherwise, whoever has heard one would press
    /// the one that is there in the meantime. Notes change when it is pressed, so they count only if they
    /// tell lines apart.
    fn id_of_line(&self, page: u64, line: &chrome::Line, has_twin: bool) -> NodeId {
        let mut hash = DefaultHasher::new();
        (page, &*line.text, has_twin.then_some(&*line.note)).hash(&mut hash);
        let mut number = hash.finish();
        loop {
            let id = id(Kind::Line, number & MOST);
            if !self.nodes.contains_key(&id) {
                return id;
            }
            number = number.wrapping_add(1);
        }
    }

    fn button(&mut self, id: NodeId, name: &str, place: Option<Exact>, spot: Spot) -> NodeId {
        self.put(id, Role::Button, name, place)
            .add_action(Action::Click);
        self.spots.insert(id, spot);
        id
    }

    fn below(&mut self, id: NodeId, children: Vec<NodeId>) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.set_children(children);
        }
    }
}

/// `has_elements` says of an app whether it has said anything yet.
fn describe<'a>(
    window: &Window,
    places: &Arranged,
    scale: f64,
    named: impl Fn(PaneNo) -> Named<'a>,
    has_elements: impl Fn(PaneNo) -> bool,
    asks: Option<(&Question, bool)>,
) -> Ours {
    let mut ours = Ours::new();
    let focus = window.active_tab().focus;
    let (width, height) = (f64::from(window.size.0), f64::from(window.size.1));
    let all = Exact::new(0.0, 0.0, width, height);
    let name = format!("{} — FRT", named(focus).name);
    ours.put(WINDOW, Role::Window, &name, Some(all))
        .set_transform(Affine::scale(scale));
    let mut children = Vec::new();
    if window.fullscreen.is_none() {
        let mut tabs = Vec::new();
        for (at, (number, area)) in places.tabs.iter().enumerate() {
            let name = chrome::tab_name(&window.tabs[at], &named);
            let cross = chrome::cross(area, 0).map(|it| chrome::exact(&it));
            let close = id(Kind::CloseTab, number.0.into());
            let spot = Spot::CloseTab(*number);
            ours.button(close, &format!("Close the tab {name}"), cross, spot);
            let tab = id(Kind::Tab, number.0.into());
            let node = ours.put(tab, Role::Tab, &name, Some(chrome::exact(area)));
            node.set_selected(at == window.active);
            node.add_action(Action::Click);
            node.set_children(vec![close]);
            ours.spots.insert(tab, Spot::Tab(*number));
            tabs.push(tab);
        }
        let list = id(Kind::Tabs, 0);
        ours.put(list, Role::TabList, "Tabs", None);
        ours.below(list, tabs);
        children.push(list);
        let [low, large, close] = &places.buttons;
        for (at, (name, area, spot)) in [
            ("New tab", &places.new_tab, Spot::NewTab),
            ("Minimize the window", low, Spot::Minimize),
            ("Maximize the window", large, Spot::Maximize),
            ("Close the window", close, Spot::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let place = Some(chrome::exact(area));
            children.push(ours.button(id(Kind::Button, at as u64), name, place, spot));
        }
    } else {
        let place = chrome::exact(&chrome::banner_area(window.size));
        let button = id(Kind::Button, 4);
        children.push(ours.button(button, "Leave fullscreen", Some(place), Spot::Banner));
    }
    // Whoever has to answer hears nothing of the apps meanwhile.
    if let Some((question, is_ready)) = asks {
        children.push(describe_prompt(&mut ours, question, is_ready));
        ours.below(WINDOW, children);
        return ours;
    }
    for it in &places.panes {
        let shown = named(it.pane);
        let pane = id(Kind::Pane, it.pane.0);
        ours.put(pane, Role::Group, shown.name, Some(chrome::exact(&it.area)))
            .add_action(Action::Focus);
        ours.spots.insert(pane, Spot::Pane(it.pane));
        let mut below = Vec::new();
        if window.fullscreen.is_none() {
            let cross = |at| chrome::cross(&it.title, at).map(|area| chrome::exact(&area));
            if let (status, is_bad) = shown.status
                && !status.is_empty()
            {
                let warning = if is_bad { "Attention: " } else { "" };
                let text = format!("{warning}{status}");
                let area = chrome::status_area(&it.title).map(|area| chrome::exact(&area));
                let spot = Spot::Status(it.pane);
                below.push(ours.button(id(Kind::Status, it.pane.0), &text, area, spot));
            }
            let full = format!("Show {} in fullscreen", shown.name);
            let spot = Spot::FullPane(it.pane);
            below.push(ours.button(id(Kind::FullPane, it.pane.0), &full, cross(1), spot));
            let close = format!("Close {}", shown.name);
            let spot = Spot::ClosePane(it.pane);
            below.push(ours.button(id(Kind::ClosePane, it.pane.0), &close, cross(0), spot));
        }
        let mut inner = pane;
        if let Some((lines, first)) = shown.page {
            let (list, focus) = describe_page(&mut ours, it.pane, it.content, lines, first);
            below.push(list);
            inner = focus;
        } else if has_elements(it.pane) {
            inner = id(Kind::App, it.pane.0);
            let (x, y) = (it.content.x.into(), it.content.y.into());
            let node = ours.put(inner, Role::GenericContainer, "", None);
            node.set_transform(Affine::translate((x, y)));
            node.set_tree_id(tree_of(it.pane));
            below.push(inner);
        }
        ours.below(pane, below);
        if it.pane == focus {
            ours.focus = inner;
        }
        children.push(pane);
    }
    ours.below(WINDOW, children);
    ours
}

/// A page of ours. All of its lines are there, those that are scrolled away as well. Returns it, and what
/// has the keyboard in it.
fn describe_page(
    ours: &mut Ours,
    pane: PaneNo,
    content: Rect,
    lines: &[chrome::Line],
    first: usize,
) -> (NodeId, NodeId) {
    let page = pane.0 - FIRST_PAGE;
    let list = id(Kind::Lines, page);
    ours.put(list, Role::List, "", Some(chrome::exact(&content)))
        .add_action(Action::Focus);
    ours.spots.insert(list, Spot::Pane(pane));
    let size = (content.width, content.height);
    let mut all_texts = HashMap::new();
    for line in lines {
        *all_texts.entry(&*line.text).or_insert(0) += 1;
    }
    let mut all = Vec::new();
    let mut focus = list;
    for (at, line) in lines.iter().enumerate().take(MAX_LINES) {
        if line.text.is_empty() && line.note.is_empty() {
            continue;
        }
        let area = chrome::line_place(size, first, at);
        let area = Rect::new(
            area.x + content.x,
            area.y + content.y,
            area.width,
            area.height,
        );
        let number = ours.id_of_line(page, line, all_texts[&*line.text] > 1);
        let place = Some(chrome::exact(&area));
        if matches!(line.look, chrome::Look::Field { .. }) {
            // Its text goes to the page, which has the keyboard.
            let node = ours.put(number, Role::TextInput, &line.text, place);
            node.set_value(&*line.note);
            node.add_action(Action::Click);
            node.add_action(Action::SetValue);
            node.set_children(vec![id(Kind::Written, page)]);
            let written = ours.put(id(Kind::Written, page), Role::TextRun, "", place);
            written.set_value(&*line.note);
            let lengths = line.note.chars().map(|letter| letter.len_utf8() as u8);
            written.set_character_lengths(lengths.collect::<Vec<_>>());
            focus = number;
            ours.spots.insert(number, Spot::Line(pane, at));
        } else if line.is_button {
            ours.button(number, &line.text, place, Spot::Line(pane, at));
        } else {
            ours.put(number, Role::Heading, &line.text, place);
        }
        if !line.note.is_empty()
            && !matches!(line.look, chrome::Look::Field { .. })
            && let Some(node) = ours.nodes.get_mut(&number)
        {
            node.set_description(&*line.note);
        }
        all.push(number);
    }
    ours.below(list, all);
    (list, focus)
}

fn describe_prompt(ours: &mut Ours, question: &Question, is_ready: bool) -> NodeId {
    let said = question.said();
    let place = chrome::exact(&question.place());
    let title = said.first().map_or("", |said| &said.text);
    let dialog = id(Kind::Prompt, 0);
    ours.put(dialog, Role::AlertDialog, title, Some(place))
        .set_modal();
    ours.focus = dialog;
    let mut all = Vec::new();
    for (at, said) in said.iter().enumerate() {
        let number = id(Kind::Said, at as u64);
        let place = Some(said.place);
        let Some(control) = said.control else {
            let role = if said.is_heading {
                Role::Heading
            } else {
                Role::Label
            };
            ours.put(number, role, &said.text, place);
            all.push(number);
            continue;
        };
        let is_word = matches!(control, Control::Word(_));
        let role = if is_word {
            Role::Button
        } else {
            Role::CheckBox
        };
        let node = ours.put(number, role, &said.text, place);
        node.add_action(Action::Click);
        if !is_word {
            node.set_toggled(Toggled::from(question.is_on(control)));
        }
        // Something may still be missing before the user can agree.
        let is_yes = control == Control::Word(crate::prompt::Word::Allow);
        if !is_ready || (is_yes && question.yes().is_none()) {
            node.set_disabled();
        }
        ours.spots.insert(number, Spot::Prompt(Some(control)));
        if question.focus() == Some(control) {
            ours.focus = number;
        }
        all.push(number);
    }
    ours.below(dialog, all);
    dialog
}

/// Called from the thread of the library.
struct Listener {
    window: WindowNo,
    acts: Sender<(WindowNo, ActionRequest)>,
    handle: ServiceHandle,
}

/// Whether the library knows nothing and waits for everything.
struct Waits(Arc<AtomicBool>, ServiceHandle);

struct Ends;

impl ActivationHandler for Waits {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        // Only our own thread knows what is in the window.
        self.0.store(true, Ordering::Release);
        self.1.wake();
        None
    }
}

impl DeactivationHandler for Ends {
    fn deactivate_accessibility(&mut self) {}
}

impl ActionHandler for Listener {
    fn do_action(&mut self, request: ActionRequest) {
        if self.acts.send((self.window, request)).is_ok() {
            self.handle.wake();
        }
    }
}

/// A window, and what its screen reader knows.
struct Told {
    adapter: Adapter,
    waits: Arc<AtomicBool>,
    /// The library has at least an empty window.
    is_known: bool,
    ours: Ours,
    /// Apps whose trees it has.
    panes: HashSet<PaneNo>,
    is_active: bool,
}

impl Told {
    fn new(
        window: WindowNo,
        acts: Sender<(WindowNo, ActionRequest)>,
        handle: ServiceHandle,
    ) -> Self {
        let waits = Arc::new(AtomicBool::new(false));
        let on = Waits(waits.clone(), handle.clone());
        let listener = Listener {
            window,
            acts,
            handle,
        };
        Self {
            adapter: Adapter::new(on, listener, Ends),
            waits,
            is_known: false,
            ours: Ours::new(),
            panes: HashSet::new(),
            is_active: false,
        }
    }

    /// Give the library an update. If it has forgotten everything in the meantime, this one would mean
    /// nothing to it. Then it gets an empty window instead, and we return false.
    fn send(&mut self, update: TreeUpdate) -> bool {
        let waits = &self.waits;
        let mut is_empty = false;
        // The library asks for everything under the same lock, so nothing can come between.
        self.adapter.update_if_active(|| {
            is_empty = waits.swap(false, Ordering::AcqRel);
            if !is_empty {
                return update;
            }
            TreeUpdate {
                nodes: vec![(WINDOW, Node::new(Role::Window))],
                tree: Some(TreeInfo::new(WINDOW)),
                tree_id: TreeId::ROOT,
                focus: WINDOW,
            }
        });
        if is_empty {
            self.is_known = true;
            (self.ours, self.panes) = (Ours::new(), HashSet::new());
        }
        !is_empty
    }

    fn send_ours(&mut self, nodes: Vec<(NodeId, Node)>, focus: NodeId) -> bool {
        self.send(TreeUpdate {
            nodes,
            tree: None,
            tree_id: TreeId::ROOT,
            focus,
        })
    }

    /// Returns false if the library has to hear all of it once more.
    fn tell(&mut self, ours: Ours, panes: &mut HashMap<PaneNo, Open>) -> bool {
        if self.waits.load(Ordering::Acquire) {
            self.send_ours(vec![], WINDOW);
        }
        if !self.is_known {
            return true;
        }
        let shown: HashSet<_> = (ours.nodes.values())
            .filter_map(|node| pane_of(node.tree_id()?))
            .collect();
        let old = &self.ours.nodes;
        let changed = (ours.nodes.iter()).filter(|(id, node)| old.get(id) != Some(node));
        let changed: Vec<_> = changed.map(|(id, node)| (*id, node.clone())).collect();
        self.panes.retain(|pane| shown.contains(pane));
        // The library cannot follow the focus into a tree that it does not have yet.
        let app = ours.nodes[&ours.focus].tree_id().and_then(pane_of);
        let is_new = app.is_some_and(|pane| !self.panes.contains(&pane));
        let first = if is_new { WINDOW } else { ours.focus };
        if (!changed.is_empty() || first != self.ours.focus) && !self.send_ours(changed, first) {
            return false;
        }
        for pane in shown {
            let elements = panes.get_mut(&pane).and_then(|open| open.elements.as_mut());
            let Some((root, elements)) = elements.and_then(|it| Some((it.root()?, it))) else {
                continue;
            };
            let is_first = self.panes.insert(pane);
            if !is_first && !elements.has_news() {
                continue;
            }
            let news = elements.news();
            let update = TreeUpdate {
                nodes: if is_first { elements.all() } else { news },
                tree: is_first.then(|| TreeInfo::new(root)),
                tree_id: tree_of(pane),
                focus: elements.focus(),
            };
            if !self.send(update) {
                return false;
            }
        }
        if first != ours.focus && !self.send_ours(vec![], ours.focus) {
            return false;
        }
        self.ours = ours;
        true
    }
}

/// Exists only while there is a screen reader.
pub(crate) struct Access {
    windows: HashMap<WindowNo, Told>,
    acts: Receiver<(WindowNo, ActionRequest)>,
    sender: Sender<(WindowNo, ActionRequest)>,
}

impl Service {
    pub(crate) fn on_reader(&mut self, bus: UnixStream, user: u32) {
        accesskit_unix::connect(bus, user, "FRT");
        let (sender, acts) = channel();
        let is_new = self.access.is_none();
        self.access.get_or_insert_with(|| Access {
            windows: HashMap::new(),
            acts,
            sender,
        });
        if is_new {
            for open in self.panes.values_mut() {
                open.describe(true);
            }
        }
    }

    pub(crate) fn no_reader(&mut self) {
        if self.access.take().is_some() {
            accesskit_unix::disconnect();
            for open in self.panes.values_mut() {
                open.describe(false);
            }
        }
    }

    /// Tell the screen reader what has changed in this turn.
    pub(crate) fn tell_reader(&mut self) {
        let Some(mut access) = self.access.take() else {
            return;
        };
        access
            .windows
            .retain(|number, _| self.screens.contains_key(number));
        let mut panes = std::mem::take(&mut self.panes);
        let named = |pane| self.name_of(&panes, pane);
        let has_elements = |pane| {
            let elements = panes
                .get(&pane)
                .and_then(|open: &Open| open.elements.as_ref());
            elements.is_some_and(|elements| !elements.is_empty())
        };
        let mut all = Vec::new();
        for (number, window) in self.layout.windows() {
            let Some(screen) = self.screens.get(number) else {
                continue;
            };
            let asked = self.asked.as_ref().filter(|it| it.window == Some(*number));
            let asks = asked.map(|it| (&it.question, it.question.is_ready(self.looked_at)));
            let ours = describe(
                window,
                &window.arrange(),
                screen.scale,
                named,
                has_elements,
                asks,
            );
            all.push((*number, screen.state.is_active, ours));
        }
        for (number, is_active, ours) in all {
            let told = access
                .windows
                .entry(number)
                .or_insert_with(|| Told::new(number, access.sender.clone(), self.handle.clone()));
            if !told.tell(ours, &mut panes) {
                self.handle.wake();
            }
            if told.is_active != is_active {
                told.is_active = is_active;
                told.adapter.update_window_focus_state(is_active);
            }
        }
        // Whoever comes later gets everything anyway.
        for elements in panes.values_mut().filter_map(|open| open.elements.as_mut()) {
            elements.forget_news();
        }
        self.panes = panes;
        self.access = Some(access);
    }

    /// What the user has done through the screen reader since the last turn.
    pub(crate) fn hear_reader(&mut self) {
        let Some(access) = &self.access else { return };
        let acts: Vec<_> = access.acts.try_iter().collect();
        for (window, request) in acts {
            match pane_of(request.target_tree) {
                Some(pane) => self.act_in_app(window, pane, request),
                None => self.act_on_ours(window, &request),
            }
        }
    }

    fn act_on_ours(&mut self, window: WindowNo, request: &ActionRequest) {
        let told = self.access.as_ref().and_then(|it| it.windows.get(&window));
        let node = request.target_node;
        let found =
            told.and_then(|it| Some((it.ours.spots.get(&node)?, it.ours.nodes.get(&node)?)));
        let Some((spot, heard)) = found.map(|(spot, heard)| (spot.clone(), heard.clone())) else {
            return;
        };
        let is_asked = self.asks_in() == Some(window);
        match (&spot, request.action) {
            (Spot::Pane(pane), Action::Focus) if !is_asked => _ = self.layout.focus_pane(*pane),
            (Spot::Tab(tab), Action::Click) => _ = self.layout.show_tab(*tab),
            (Spot::Prompt(Some(control)), Action::Click) => {
                if let Some(asked) = self.asked.as_mut().filter(|_| is_asked) {
                    asked.question.was_read();
                }
                // It decides itself whether this comes too early.
                self.press_prompt(*control);
            }
            (Spot::Line(pane, line), Action::Click) => {
                // The page may have changed since the user has heard this line.
                let line_now = self.pages.get(pane).and_then(|page| page.lines.get(*line));
                let is_same = line_now.is_some_and(|line| {
                    let note = heard.description().or(heard.value()).unwrap_or_default();
                    heard.label() == Some(&*line.text) && note == line.note
                });
                if is_same && !is_asked {
                    self.on_click(window, spot);
                }
            }
            (Spot::Line(pane, _), Action::SetValue) if !is_asked => {
                if let Some(ActionData::Value(text)) = &request.data
                    && heard.role() == Role::TextInput
                {
                    self.layout.focus_pane(*pane);
                    self.write_over_page(*pane, text);
                }
            }
            (Spot::Pane(_), _) => {}
            (_, Action::Click) => self.on_click(window, spot),
            _ => {}
        }
    }

    fn act_in_app(&mut self, window: WindowNo, pane: PaneNo, request: ActionRequest) {
        let is_here = self.layout.find(pane).is_some_and(|(at, _)| at == window);
        if !is_here || self.asks_in() == Some(window) {
            return;
        }
        let Some(open) = self.panes.get_mut(&pane) else {
            return;
        };
        let node = request.target_node;
        let Some(act) = act_of(request.action).filter(|act| {
            let elements = open.elements.as_ref();
            elements.is_some_and(|elements| elements.can(node, act))
        }) else {
            return;
        };
        let (mut text, mut number, mut selection) = (None, None, None);
        match request.data {
            Some(ActionData::Value(value)) => {
                let mut value = value.into_string();
                value.truncate(value.floor_char_boundary(MAX_TEXT));
                text = Some(value);
            }
            Some(ActionData::NumericValue(value)) => number = Some(value),
            Some(ActionData::SetTextSelection(it)) => {
                let place = |at: TextPosition| AccessPoint {
                    node: at.node.0,
                    letter: u32::try_from(at.character_index).unwrap_or(u32::MAX),
                };
                selection = Some(AccessSelection {
                    from: place(it.anchor),
                    to: place(it.focus),
                });
            }
            _ => {}
        }
        // The same as a click there, which moves the keyboard as well.
        if act != AccessAct::ScrollTo {
            open.acted();
            self.layout.focus_pane(pane);
            self.follow_focus(self.focused());
        }
        if let Some(open) = self.panes.get_mut(&pane) {
            open.hears(Event::AccessAction {
                node: node.0,
                act,
                text,
                number,
                selection,
            });
        }
    }

    /// The name of a pane, while the panes are somewhere else.
    fn name_of<'a>(&'a self, panes: &'a HashMap<PaneNo, Open>, pane: PaneNo) -> Named<'a> {
        match panes.get(&pane) {
            Some(open) => Named {
                name: &open.slot.name,
                status: (&open.status.0, open.status.1),
                page: None,
            },
            None => self.named(pane),
        }
    }
}

impl Open {
    /// Tell the app whether it should say anything to screen readers.
    pub(crate) fn describe(&mut self, wanted: bool) {
        self.elements = wanted.then(Elements::default);
        self.hears(Event::AccessWanted { wanted });
    }
}
