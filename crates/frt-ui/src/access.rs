//! What a screen reader says about a pane.
//!
//! Masonry describes the elements that it has. A list has only those of the rows around the visible ones,
//! so it describes the others itself: each row is there with its text, and has its elements below it as
//! soon as they exist. All of it goes to the UI service in the words of `pane.frt`, which has fewer of them
//! than AccessKit.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use frt_ipc::Encoder;
use masonry_core::accesskit::{
    Action, ActionData, ActionRequest, Affine, Node, NodeId, Rect as Area, Role, TextPosition,
    TextSelection, Toggled, TreeId, TreeUpdate,
};
use masonry_core::core::{AccessCtx, WidgetId};
use masonry_core::kurbo::Size;

use crate::remote::PANE_VERSION;
use crate::remote::proto::{
    AccessAct, AccessNode, AccessNumber, AccessPoint, AccessRole, AccessRun, AccessSelection,
    AccessUpdate, Rect,
};

/// All lists of a pane together describe so many rows. The UI service takes 20,000 elements.
pub(crate) const MAX_ROWS: usize = 16_000;
/// A single list never describes more than this. Others come when the user gets near to them.
pub(crate) const MAX_ROWS_OF_LIST: usize = 10_000;
/// The UI service refuses longer ones.
const MAX_TEXT: usize = 4_000;
const MAX_VALUE: usize = 64 * 1024;

/// The rows of a list as they are described.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowNodes {
    /// Between the list and its rows. It moves them, so they do not change when the user scrolls.
    pub content: NodeId,
    pub rows: Arc<Vec<(NodeId, Arc<str>)>>,
    /// The number of the first one in the list, and the length of the list.
    pub first: usize,
    pub total: usize,
    pub row_height: f64,
    /// For which offset the elements have their places.
    pub placed_at: f64,
    /// Rows that have elements, with their numbers.
    pub drawn: Vec<(usize, WidgetId)>,
}

/// What a list has said before.
#[derive(Debug, Default)]
pub(crate) struct Said {
    nodes: HashMap<NodeId, Node>,
}

impl Said {
    /// Whoever listens knows nothing yet.
    pub fn forget(&mut self) {
        self.nodes.clear();
    }

    pub fn say(&mut self, rows: &RowNodes, size: Size, ctx: &mut AccessCtx<'_>, list: &mut Node) {
        let mut content = Node::new(Role::GenericContainer);
        let all: Vec<_> = rows.rows.iter().map(|(id, _)| *id).collect();
        content.set_children(all);
        let way = Affine::new([1.0, 0.0, 0.0, 1.0, 0.0, -rows.placed_at]);
        content.set_transform(way);
        list.set_children(vec![rows.content]);

        let drawn: HashMap<_, _> = rows.drawn.iter().copied().collect();
        let mut nodes = HashMap::with_capacity(rows.rows.len() + 1);
        let described = rows.rows.iter().enumerate().map(|(at, (id, name))| {
            let number = rows.first + at;
            let top = number as f64 * rows.row_height;
            let mut node = Node::new(Role::ListItem);
            node.set_label(&**name);
            node.set_position_in_set(number);
            node.set_size_of_set(rows.total);
            node.add_action(Action::ScrollIntoView);
            let mut area = Area::new(0.0, top, size.width, top + rows.row_height);
            if let Some(widget) = drawn.get(&number) {
                // Its elements have their places from the corner of the list.
                node.set_children(vec![NodeId::from(*widget)]);
                node.set_transform(Affine::new([1.0, 0.0, 0.0, 1.0, 0.0, rows.placed_at]));
                (area.y0, area.y1) = (area.y0 - rows.placed_at, area.y1 - rows.placed_at);
            }
            node.set_bounds(area);
            (*id, node)
        });
        for (id, node) in described.chain([(rows.content, content)]) {
            if self.nodes.get(&id) != Some(&node) {
                ctx.tree_update().nodes.push((id, node.clone()));
            }
            nodes.insert(id, node);
        }
        self.nodes = nodes;
    }
}

fn role(role: Role) -> AccessRole {
    match role {
        Role::Label => AccessRole::Label,
        Role::Heading => AccessRole::Heading,
        Role::Button => AccessRole::Button,
        Role::CheckBox => AccessRole::CheckBox,
        Role::Switch => AccessRole::Switch,
        Role::RadioButton => AccessRole::RadioButton,
        Role::RadioGroup => AccessRole::RadioGroup,
        Role::TextInput => AccessRole::TextInput,
        Role::MultilineTextInput => AccessRole::ManyLines,
        Role::PasswordInput => AccessRole::Password,
        Role::Document => AccessRole::Document,
        Role::TextRun => AccessRole::TextRun,
        Role::Image => AccessRole::Image,
        Role::List => AccessRole::List,
        Role::ListItem => AccessRole::ListItem,
        Role::Menu => AccessRole::Menu,
        Role::MenuItem => AccessRole::MenuItem,
        Role::ComboBox => AccessRole::ComboBox,
        Role::Slider => AccessRole::Slider,
        Role::SpinButton => AccessRole::SpinButton,
        Role::ProgressIndicator => AccessRole::Progress,
        Role::ScrollView => AccessRole::ScrollView,
        Role::ScrollBar => AccessRole::ScrollBar,
        Role::Splitter => AccessRole::Splitter,
        Role::DisclosureTriangle => AccessRole::Disclosure,
        Role::Tooltip => AccessRole::Tooltip,
        _ => AccessRole::Group,
    }
}

const ACTS: [(Action, AccessAct); 7] = [
    (Action::Click, AccessAct::Press),
    (Action::Focus, AccessAct::Focus),
    (Action::Increment, AccessAct::Increase),
    (Action::Decrement, AccessAct::Decrease),
    (Action::SetValue, AccessAct::SetValue),
    (Action::SetTextSelection, AccessAct::Select),
    (Action::ScrollIntoView, AccessAct::ScrollTo),
];

/// As much of a text as fits.
fn cut(text: &str, most: usize) -> String {
    text[..text.floor_char_boundary(most)].to_owned()
}

fn point(at: TextPosition) -> AccessPoint {
    AccessPoint {
        node: at.node.0,
        letter: at.character_index as u32,
    }
}

fn node(id: NodeId, node: &Node, is_secret: bool) -> AccessNode {
    let text = |text: Option<&str>, most| text.map(|text| cut(text, most));
    let is_run = node.role() == Role::TextRun;
    let mut value = text(node.value(), MAX_VALUE);
    let run = is_run.then(|| {
        let numbers = |it: Option<&[f32]>| it.unwrap_or_default().to_vec();
        AccessRun {
            lengths: node.character_lengths().to_vec(),
            begins: numbers(node.character_positions()),
            widths: numbers(node.character_widths()),
            words: node.word_starts().to_vec(),
            continues: node.previous_on_line().is_some(),
        }
    });
    let run = run.map(|run| {
        if !is_secret {
            return run;
        }
        // Not even how wide its letters are.
        let letters = run.lengths.len();
        value = Some("•".repeat(letters));
        AccessRun {
            lengths: vec!["•".len() as u8; letters],
            begins: vec![],
            widths: vec![],
            words: vec![],
            continues: run.continues,
        }
    });
    if is_secret && !is_run {
        value = None;
    }
    let acts = ACTS
        .iter()
        .filter(|(action, _)| node.supports_action(*action));
    // Masonry does not say so, and `MasonryHost` does it.
    let is_field = matches!(node.role(), Role::TextInput | Role::MultilineTextInput);
    let can_be_written =
        is_field && !node.is_read_only() && !node.supports_action(Action::SetValue);
    AccessNode {
        id: id.0,
        role: if is_secret && !is_run {
            AccessRole::Password
        } else {
            role(node.role())
        },
        children: node.children().iter().map(|id| id.0).collect(),
        bounds: node.bounds().map(|area| Rect {
            x: area.x0,
            y: area.y0,
            width: area.x1 - area.x0,
            height: area.y1 - area.y0,
        }),
        transform: node
            .transform()
            .map_or(vec![], |it| it.as_coeffs().to_vec()),
        label: text(node.label(), MAX_TEXT),
        description: text(node.description(), MAX_TEXT),
        value,
        placeholder: text(node.placeholder(), MAX_TEXT),
        number: node.numeric_value().map(|value| AccessNumber {
            value,
            min: node.min_numeric_value().unwrap_or(f64::MIN),
            max: node.max_numeric_value().unwrap_or(f64::MAX),
        }),
        checked: match node.toggled() {
            Some(Toggled::True) => Some(true),
            Some(Toggled::False) => Some(false),
            _ => None,
        },
        expanded: node.is_expanded(),
        disabled: node.is_disabled(),
        read_only: node.is_read_only(),
        hidden: node.is_hidden(),
        position: node.position_in_set().map(|it| it as u32),
        count: node.size_of_set().map(|it| it as u32),
        acts: acts
            .map(|(_, act)| act.clone())
            .chain(can_be_written.then_some(AccessAct::SetValue))
            .collect(),
        run,
        selection: node.text_selection().map(|it| AccessSelection {
            from: point(it.anchor),
            to: point(it.focus),
        }),
    }
}

/// The bytes for the UI service. `secret` has the elements whose text nobody may hear.
pub(crate) fn encode(update: &TreeUpdate, scale: f64, secret: &HashSet<NodeId>) -> Option<Vec<u8>> {
    let root = update.tree.as_ref()?.root;
    // Runs that may be told. Without the element above, nobody knows whose they are.
    let known_runs: HashSet<_> = (update.nodes.iter())
        .filter(|(id, _)| !secret.contains(id))
        .flat_map(|(_, node)| node.children())
        .collect();
    let is_secret = |id: &NodeId, node: &Node| {
        let is_run = node.role() == Role::TextRun;
        secret.contains(id) || (is_run && !secret.is_empty() && !known_runs.contains(id))
    };
    let nodes = update.nodes.iter().map(|(id, it)| {
        let mut node = node(*id, it, is_secret(id, it));
        if *id == root {
            // Masonry counts in pixels, and everything between us and the UI service is in points.
            node.transform = vec![1.0 / scale, 0.0, 0.0, 1.0 / scale, 0.0, 0.0];
        }
        node
    });
    let update = AccessUpdate {
        root: root.0,
        focus: update.focus.0,
        changed: nodes.collect(),
    };
    let mut bytes = Encoder::with_max_bytes(crate::remote::MAX_CONTENT);
    update.encode_for(PANE_VERSION, &mut bytes).ok()?;
    Some(bytes.into_parts().0)
}

/// What the user has done through the screen reader.
pub(crate) fn request(
    node: u64,
    act: &AccessAct,
    text: Option<String>,
    number: Option<f64>,
    selection: Option<AccessSelection>,
) -> Option<ActionRequest> {
    let (action, _) = ACTS.iter().find(|(_, it)| it == act)?;
    let place = |at: AccessPoint| TextPosition {
        node: NodeId(at.node),
        character_index: at.letter as usize,
    };
    let selection = selection.map(|it| TextSelection {
        anchor: place(it.from),
        focus: place(it.to),
    });
    let data = match action {
        Action::SetValue => Some(match (text, number) {
            (Some(text), _) => ActionData::Value(text.into()),
            (None, number) => ActionData::NumericValue(number.filter(|it| it.is_finite())?),
        }),
        Action::SetTextSelection => Some(ActionData::SetTextSelection(selection?)),
        _ => None,
    };
    Some(ActionRequest {
        action: *action,
        target_tree: TreeId::ROOT,
        target_node: NodeId(node),
        data,
    })
}

#[cfg(test)]
mod tests {
    use masonry_core::accesskit::TreeInfo;

    use super::*;

    const ROOT: NodeId = NodeId(1);
    const FIELD: NodeId = NodeId(2);
    const RUN: NodeId = NodeId(3);

    fn says(nodes: Vec<(NodeId, Node)>, secret: &[NodeId]) -> bool {
        let update = TreeUpdate {
            nodes,
            tree: Some(TreeInfo::new(ROOT)),
            tree_id: TreeId::ROOT,
            focus: ROOT,
        };
        let bytes = encode(&update, 1.0, &secret.iter().copied().collect()).unwrap();
        let word = b"swordfish";
        bytes.windows(word.len()).any(|part| part == word)
    }

    /// The UI service masks it as well. But it should never leave the app.
    #[test]
    fn a_password_stays_in_the_app() {
        let mut run = Node::new(Role::TextRun);
        run.set_value("swordfish");
        run.set_character_lengths([1; 9]);
        let mut field = Node::new(Role::TextInput);
        field.set_value("swordfish");
        field.set_children(vec![RUN]);
        let mut root = Node::new(Role::Window);
        root.set_children(vec![FIELD]);
        let all = vec![(ROOT, root), (FIELD, field), (RUN, run.clone())];
        assert!(says(all.clone(), &[]));
        assert!(!says(all, &[FIELD]));
        // Only the text has changed, so nothing says whose it is.
        assert!(says(vec![(RUN, run.clone())], &[]));
        assert!(!says(vec![(RUN, run)], &[FIELD]));
    }
}
