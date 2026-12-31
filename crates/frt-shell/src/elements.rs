//! What an app says to screen readers about its pane.
//!
//! The library that serves them ends the whole program if a tree is not in order: if an element is
//! missing, belongs to two others, or has letters that its text does not have. So nothing gets there before
//! it was checked here. Pure: an update goes in, and the elements for the library come out.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use accesskit::{
    Action, Affine, Node, NodeId, Rect as Area, Role, TextDirection, TextPosition, TextSelection,
    Toggled,
};
use frt_ipc::{Decoder, HandleCursor, HandleSet};

use crate::proto::{AccessAct, AccessNode, AccessPoint, AccessRole, AccessRun, AccessUpdate};
use crate::service::VERSION;

pub const MAX_ELEMENTS: usize = 20_000;
/// Far more than any pane has. The library calls itself for each step.
pub const MAX_DEPTH: usize = 60;
const MAX_TEXT: usize = 4_000;
const MAX_VALUE: usize = 64 * 1024;
/// The library counts the letters of a run in one byte.
const MAX_LETTERS: usize = 255;
/// Beyond this, places are not exact anymore.
const FAR: f64 = 1e9;
/// In a second, so many elements of an app are looked at. The largest pane can change in each picture.
const MAX_LOOKS: usize = 3_000_000;

#[derive(Debug, Default)]
pub struct Elements {
    /// `None` before the app has said anything.
    root: Option<u64>,
    focus: u64,
    nodes: HashMap<u64, AccessNode>,
    /// What nobody has taken yet: elements, and those whose runs are new.
    fresh: HashSet<u64>,
    fresh_texts: HashSet<u64>,
    second: Option<(Instant, usize)>,
}

/// Read an update from the memory of an app. The bytes were copied before, so it cannot change them.
pub fn read(bytes: &[u8]) -> Result<AccessUpdate, &'static str> {
    let mut handles = HandleCursor::new(HandleSet::default());
    let mut decoder = Decoder::new(bytes, &mut handles);
    let update = AccessUpdate::decode_for(VERSION, &mut decoder);
    let update = update.map_err(|_| "it cannot be read")?;
    decoder
        .finish()
        .map_err(|_| "it has more than one update")?;
    Ok(update)
}

fn is_number(number: f64) -> bool {
    number.is_finite() && number.abs() <= FAR
}

fn can_have_selection(role: &AccessRole) -> bool {
    use AccessRole::{Document, ManyLines, Password, TextInput};
    matches!(role, TextInput | ManyLines | Password | Document)
}

/// The library reads all runs below it as one text.
fn is_text(role: &AccessRole) -> bool {
    can_have_selection(role) || *role == AccessRole::Label
}

fn check_run(run: &AccessRun, text: &str) -> Result<(), &'static str> {
    let letters = run.lengths.len();
    if letters > MAX_LETTERS {
        return Err("a run has too many letters");
    }
    let mut end = 0;
    for length in &run.lengths {
        end += usize::from(*length);
        if *length == 0 || !text.is_char_boundary(end) {
            return Err("a letter is not where it should be");
        }
    }
    if end != text.len() {
        return Err("a run has other letters than its text");
    }
    let is_fine = |places: &[f32]| {
        (places.is_empty() || places.len() == letters)
            && places.iter().all(|it| is_number((*it).into()))
    };
    if !is_fine(&run.begins) || !is_fine(&run.widths) {
        return Err("the places of the letters are wrong");
    }
    let is_sorted = run.words.is_sorted_by(|a, b| a < b);
    if !is_sorted
        || run
            .words
            .last()
            .is_some_and(|it| usize::from(*it) >= letters)
    {
        return Err("a word begins where there is no letter");
    }
    Ok(())
}

/// Whatever can be said about an element without the others.
fn check(node: &AccessNode) -> Result<(), &'static str> {
    let texts = [&node.label, &node.description, &node.placeholder];
    let is_short = |text: &Option<String>, most| text.as_ref().is_none_or(|it| it.len() <= most);
    if !texts.into_iter().all(|it| is_short(it, MAX_TEXT)) || !is_short(&node.value, MAX_VALUE) {
        return Err("a text is too long");
    }
    let bounds = node
        .bounds
        .iter()
        .flat_map(|it| [it.x, it.y, it.width, it.height]);
    let number = node.number.iter().flat_map(|it| [it.value, it.min, it.max]);
    if !matches!(node.transform.len(), 0 | 6)
        || !bounds.chain(node.transform.iter().copied()).all(is_number)
        || !number.clone().all(f64::is_finite)
    {
        return Err("a number is wrong");
    }
    match (&node.role, &node.run) {
        (AccessRole::TextRun, Some(run)) => {
            if !node.children.is_empty() || node.selection.is_some() {
                return Err("a run has something below it");
            }
            check_run(run, node.value.as_deref().unwrap_or_default())
        }
        (AccessRole::TextRun, None) | (_, Some(_)) => Err("only a TextRun has a run"),
        _ if node.selection.is_some() && !can_have_selection(&node.role) => {
            Err("something without a text has a selection")
        }
        _ => Ok(()),
    }
}

impl Elements {
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn root(&self) -> Option<NodeId> {
        self.root.map(NodeId)
    }

    pub fn focus(&self) -> NodeId {
        NodeId(self.focus)
    }

    /// Whether the user can do this with the element.
    pub fn can(&self, node: NodeId, act: &AccessAct) -> bool {
        let node = self.nodes.get(&node.0);
        node.is_some_and(|it| !it.disabled && it.acts.contains(act))
    }

    /// Whether there is still time for an update in this second.
    pub fn has_time(&mut self, now: Instant) -> bool {
        let is_now = |at: &Instant| now.duration_since(*at) < Duration::from_secs(1);
        let (at, looks) = self.second.filter(|(at, _)| is_now(at)).unwrap_or((now, 0));
        // An update without anything costs something as well.
        self.second = Some((at, looks + self.nodes.len() + 1_000));
        looks < MAX_LOOKS
    }

    /// Take an update over, or change nothing at all.
    pub fn apply(&mut self, update: AccessUpdate) -> Result<(), &'static str> {
        if self.root.is_some_and(|root| root != update.root) {
            return Err("it has another root than before");
        }
        // Some of them may be gone at once, so there can be a few more.
        if update.changed.len() > 2 * MAX_ELEMENTS {
            return Err("it has too many elements");
        }
        let mut changed = HashMap::with_capacity(update.changed.len());
        for node in update.changed {
            check(&node)?;
            if changed.insert(node.id, node).is_some() {
                return Err("an element is there twice");
            }
        }
        let get = |id: u64| changed.get(&id).or_else(|| self.nodes.get(&id));
        // Runs are only told together with the text around them.
        if get(update.root).is_some_and(|root| root.run.is_some()) {
            return Err("the root is a run");
        }
        let mut there = HashSet::new();
        // With the outermost text around it. Later elements come first.
        let mut next = vec![(update.root, 1, None)];
        let mut has_later = HashSet::new();
        // Neighbours in a line know each other, so all runs of a text are told together.
        let mut runs = HashSet::new();
        while let Some((id, depth, text)) = next.pop() {
            let node = get(id).ok_or("an element is missing")?;
            if !there.insert(id) {
                return Err("an element is below two others, or below itself");
            }
            if there.len() > MAX_ELEMENTS {
                return Err("it has too many elements");
            }
            if depth > MAX_DEPTH {
                return Err("the elements are too deep");
            }
            let run = |id: &u64| get(*id).and_then(|node| node.run.as_ref());
            if node.children.iter().any(|id| run(id).is_some())
                && [id]
                    .iter()
                    .chain(&node.children)
                    .any(|id| changed.contains_key(id))
            {
                runs.insert(id);
            }
            if let Some(selection) = &node.selection {
                let is_there = |at: &AccessPoint| {
                    let letters = run(&at.node).map(|run| run.lengths.len());
                    node.children.contains(&at.node)
                        && letters.is_some_and(|letters| at.letter as usize <= letters)
                };
                if !is_there(&selection.from) || !is_there(&selection.to) {
                    return Err("the selection is outside of its text");
                }
            }
            // Whoever moves through the text would never get past an empty run.
            if let (Some(run), Some(text)) = (&node.run, text)
                && !has_later.insert(text)
                && run.lengths.is_empty()
            {
                return Err("a run before the last one is empty");
            }
            let text = text.or_else(|| is_text(&node.role).then_some(id));
            let children = node.children.iter();
            next.extend(children.map(|id| (*id, depth + 1, text)));
        }
        if !there.contains(&update.focus) {
            return Err("the focus is on something that is not there");
        }
        // Everything is in order.
        self.root = Some(update.root);
        self.focus = update.focus;
        self.nodes.retain(|id, _| there.contains(id));
        for (id, node) in changed.into_iter().filter(|(id, _)| there.contains(id)) {
            if node.run.is_none() {
                self.fresh.insert(id);
            }
            self.nodes.insert(id, node);
        }
        self.fresh_texts.extend(runs);
        Ok(())
    }

    pub fn has_news(&self) -> bool {
        !self.fresh.is_empty() || !self.fresh_texts.is_empty()
    }

    pub fn forget_news(&mut self) {
        self.fresh.clear();
        self.fresh_texts.clear();
    }

    /// Whatever has changed since the last time.
    pub fn news(&mut self) -> Vec<(NodeId, Node)> {
        let is_plain = |id: &u64| self.nodes.get(id).is_some_and(|node| node.run.is_none());
        let fresh = std::mem::take(&mut self.fresh);
        let texts = std::mem::take(&mut self.fresh_texts);
        let fresh = fresh.into_iter().filter(is_plain).collect();
        self.nodes_for(fresh, texts.into_iter().filter(is_plain).collect())
    }

    /// Everything, for whoever knows nothing yet.
    pub fn all(&self) -> Vec<(NodeId, Node)> {
        let (runs, others): (Vec<_>, Vec<_>) =
            self.nodes.values().partition(|node| node.run.is_some());
        let runs: HashSet<_> = runs.iter().map(|run| run.id).collect();
        let is_text = |node: &&&AccessNode| node.children.iter().any(|id| runs.contains(id));
        let texts = others.iter().filter(is_text).map(|node| node.id).collect();
        self.nodes_for(others.iter().map(|node| node.id).collect(), texts)
    }

    /// These elements, and all runs below the others.
    fn nodes_for(&self, ids: Vec<u64>, texts: Vec<u64>) -> Vec<(NodeId, Node)> {
        let mut nodes: Vec<_> = (ids.iter())
            .map(|id| (NodeId(*id), to_node(&self.nodes[id])))
            .collect();
        for text in texts {
            let children = &self.nodes[&text].children;
            let runs: Vec<_> = children.iter().map(|id| &self.nodes[id]).collect();
            let continues = |at: usize| {
                let is_run = at > 0 && runs[at - 1].run.is_some();
                is_run
                    && runs
                        .get(at)
                        .and_then(|it| it.run.as_ref())
                        .is_some_and(|it| it.continues)
            };
            for (at, it) in runs.iter().enumerate().filter(|(_, it)| it.run.is_some()) {
                let mut node = to_node(it);
                if continues(at) {
                    node.set_previous_on_line(NodeId(runs[at - 1].id));
                }
                if continues(at + 1) {
                    node.set_next_on_line(NodeId(runs[at + 1].id));
                }
                nodes.push((NodeId(it.id), node));
            }
        }
        nodes
    }
}

fn role(role: &AccessRole) -> Role {
    match role {
        AccessRole::Group => Role::GenericContainer,
        AccessRole::Label => Role::Label,
        AccessRole::Heading => Role::Heading,
        AccessRole::Button => Role::Button,
        AccessRole::CheckBox => Role::CheckBox,
        AccessRole::Switch => Role::Switch,
        AccessRole::RadioButton => Role::RadioButton,
        AccessRole::RadioGroup => Role::RadioGroup,
        AccessRole::TextInput => Role::TextInput,
        AccessRole::ManyLines => Role::MultilineTextInput,
        AccessRole::Password => Role::PasswordInput,
        AccessRole::Document => Role::Document,
        AccessRole::TextRun => Role::TextRun,
        AccessRole::Image => Role::Image,
        AccessRole::List => Role::List,
        AccessRole::ListItem => Role::ListItem,
        AccessRole::Menu => Role::Menu,
        AccessRole::MenuItem => Role::MenuItem,
        AccessRole::ComboBox => Role::ComboBox,
        AccessRole::Slider => Role::Slider,
        AccessRole::SpinButton => Role::SpinButton,
        AccessRole::Progress => Role::ProgressIndicator,
        AccessRole::ScrollView => Role::ScrollView,
        AccessRole::ScrollBar => Role::ScrollBar,
        AccessRole::Splitter => Role::Splitter,
        AccessRole::Disclosure => Role::DisclosureTriangle,
        AccessRole::Tooltip => Role::Tooltip,
    }
}

fn action(act: &AccessAct) -> Action {
    match act {
        AccessAct::Press => Action::Click,
        AccessAct::Focus => Action::Focus,
        AccessAct::Increase => Action::Increment,
        AccessAct::Decrease => Action::Decrement,
        AccessAct::SetValue => Action::SetValue,
        AccessAct::Select => Action::SetTextSelection,
        AccessAct::ScrollTo => Action::ScrollIntoView,
    }
}

/// What the user wants, in the words of the contract. `None` for whatever no app offers.
pub fn act_of(wanted: Action) -> Option<AccessAct> {
    use AccessAct::{Decrease, Focus, Increase, Press, ScrollTo, Select, SetValue};
    let all = [Press, Focus, Increase, Decrease, SetValue, Select, ScrollTo];
    all.into_iter().find(|act| action(act) == wanted)
}

fn to_node(it: &AccessNode) -> Node {
    let mut node = Node::new(role(&it.role));
    node.set_children(it.children.iter().map(|id| NodeId(*id)).collect::<Vec<_>>());
    if let Some(area) = &it.bounds {
        let (x1, y1) = (area.x + area.width, area.y + area.height);
        node.set_bounds(Area::new(area.x, area.y, x1, y1));
    }
    if let Ok(numbers) = <[f64; 6]>::try_from(&it.transform[..]) {
        node.set_transform(Affine::new(numbers));
    }
    if let Some(text) = &it.label {
        node.set_label(&**text);
    }
    if let Some(text) = &it.description {
        node.set_description(&**text);
    }
    if let Some(text) = &it.placeholder {
        node.set_placeholder(&**text);
    }
    if let Some(text) = &it.value {
        node.set_value(&**text);
    }
    if let Some(number) = &it.number {
        node.set_numeric_value(number.value);
        node.set_min_numeric_value(number.min);
        node.set_max_numeric_value(number.max);
    }
    if let Some(is_on) = it.checked {
        node.set_toggled(if is_on { Toggled::True } else { Toggled::False });
    }
    if let Some(is_open) = it.expanded {
        node.set_expanded(is_open);
    }
    if it.disabled {
        node.set_disabled();
    }
    if it.read_only {
        node.set_read_only();
    }
    // The library looks for the cursor in runs that it can see.
    if it.hidden && it.run.is_none() {
        node.set_hidden();
    }
    if let Some(at) = it.position {
        node.set_position_in_set(at as usize);
    }
    if let Some(count) = it.count {
        node.set_size_of_set(count as usize);
    }
    for act in &it.acts {
        node.add_action(action(act));
    }
    if let Some(run) = &it.run {
        node.set_text_direction(TextDirection::LeftToRight);
        node.set_character_lengths(&*run.lengths);
        node.set_word_starts(&*run.words);
        if it.value.is_none() {
            node.set_value("");
        }
        if !run.begins.is_empty() && !run.widths.is_empty() {
            node.set_character_positions(&*run.begins);
            node.set_character_widths(&*run.widths);
        }
    }
    if let Some(selection) = &it.selection {
        let place = |at: &AccessPoint| TextPosition {
            node: NodeId(at.node),
            character_index: at.letter as usize,
        };
        node.set_text_selection(TextSelection {
            anchor: place(&selection.from),
            focus: place(&selection.to),
        });
    }
    node
}
