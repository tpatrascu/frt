//! Apps that say nonsense about their elements. The library behind it ends the program for a tree that is
//! not in order, so whatever we let through must be in order, whatever came before.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use accesskit::{
    ActionHandler, ActionRequest, Node, NodeId, Point, TreeId, TreeInfo as Info, TreeUpdate,
};
use accesskit_atspi_common::{
    Adapter, AdapterCallback, AppContext, Event, FullNodeId, InterfaceSet,
};
use accesskit_consumer::{NodeRef, Tree};
use frt_shell::elements::{Elements, MAX_DEPTH, MAX_ELEMENTS, read};
use frt_shell::proto::{
    AccessAct, AccessNode, AccessNumber, AccessPoint, AccessRole, AccessRun, AccessSelection,
    AccessUpdate, Rect,
};

struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }

    fn one_in(&mut self, count: u64) -> bool {
        self.below(count) == 0
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize].clone()
    }
}

fn node(id: u64, role: AccessRole, children: Vec<u64>) -> AccessNode {
    AccessNode {
        id,
        role,
        children,
        bounds: None,
        transform: vec![],
        label: None,
        description: None,
        value: None,
        placeholder: None,
        number: None,
        checked: None,
        expanded: None,
        disabled: false,
        read_only: false,
        hidden: false,
        position: None,
        count: None,
        acts: vec![],
        run: None,
        selection: None,
    }
}

fn update(root: u64, focus: u64, changed: Vec<AccessNode>) -> AccessUpdate {
    AccessUpdate {
        root,
        focus,
        changed,
    }
}

const TEXTS: [&str; 6] = ["", "a", "Two words", "Grüße 👋", "end\n", "ab cd ef"];

fn run(random: &mut Random, id: u64) -> AccessNode {
    let text = random.pick(&TEXTS);
    let lengths: Vec<u8> = text.chars().map(|it| it.len_utf8() as u8).collect();
    let count = lengths.len();
    let words = (0..count as u8).filter(|_| random.one_in(3)).collect();
    let places: Vec<f32> = match random.one_in(3) {
        true => vec![],
        false => (0..count).map(|at| at as f32 * 7.0).collect(),
    };
    let run = AccessRun {
        lengths,
        widths: places.iter().map(|_| 7.0).collect(),
        begins: places,
        words,
        continues: random.one_in(2),
    };
    AccessNode {
        value: Some(text.into()),
        run: Some(run),
        ..node(id, AccessRole::TextRun, vec![])
    }
}

/// Mostly in order, taken alone.
fn any_node(random: &mut Random, id: u64, children: Vec<u64>) -> AccessNode {
    if children.is_empty() && random.one_in(2) {
        return run(random, id);
    }
    let roles = [
        AccessRole::Group,
        AccessRole::Group,
        AccessRole::ManyLines,
        AccessRole::TextInput,
        AccessRole::List,
        AccessRole::Label,
        AccessRole::Button,
        AccessRole::Document,
        AccessRole::Slider,
    ];
    let text = |random: &mut Random| random.one_in(3).then(|| random.pick(&TEXTS).to_owned());
    AccessNode {
        label: text(random),
        value: text(random),
        placeholder: text(random),
        bounds: random.one_in(2).then(|| Rect {
            x: random.below(100) as f64,
            y: random.below(100) as f64,
            width: random.below(50) as f64 - 5.0,
            height: random.below(50) as f64 - 5.0,
        }),
        transform: match random.below(4) {
            0 => vec![0.0; 6],
            1 => vec![1.0, 0.0, 0.0, 1.0, 5.0, 5.0],
            _ => vec![],
        },
        number: random.one_in(5).then_some(AccessNumber {
            value: 3.0,
            min: 5.0,
            max: 1.0,
        }),
        hidden: random.one_in(8),
        disabled: random.one_in(8),
        acts: vec![AccessAct::Press, AccessAct::Focus],
        ..node(id, random.pick(&roles), children)
    }
}

/// A tree with some of these numbers, as it could be.
fn any_tree(random: &mut Random, root: u64) -> BTreeMap<u64, AccessNode> {
    let mut below: BTreeMap<u64, Vec<u64>> = BTreeMap::from([(root, vec![])]);
    let mut order = vec![root];
    for id in 2..12 {
        if random.one_in(4) {
            continue;
        }
        let parent = random.pick(&order);
        below.get_mut(&parent).unwrap().push(id);
        below.insert(id, vec![]);
        order.push(id);
    }
    let mut nodes: BTreeMap<_, _> = (below.into_iter())
        .map(|(id, children)| (id, any_node(random, id, children)))
        .collect();
    // A text can be selected from any letter to any other one.
    let texts: Vec<_> = nodes.keys().copied().collect();
    for id in texts {
        let runs: Vec<_> = (nodes[&id].children.iter())
            .filter_map(|id| Some((*id, nodes[id].run.as_ref()?.lengths.len())))
            .collect();
        let can = matches!(
            nodes[&id].role,
            AccessRole::ManyLines | AccessRole::TextInput | AccessRole::Document
        );
        if runs.is_empty() || !can || random.one_in(3) {
            continue;
        }
        let mut place = || {
            let (node, letters) = random.pick(&runs);
            let letter = random.below(letters as u64 + 1) as u32;
            AccessPoint { node, letter }
        };
        let (from, to) = (place(), place());
        nodes.get_mut(&id).unwrap().selection = Some(AccessSelection { from, to });
    }
    nodes
}

/// Something is wrong with it now, most of the time.
fn spoil(random: &mut Random, update: &mut AccessUpdate) {
    let id = random.below(14);
    if update.changed.is_empty() {
        update.focus = id;
        return;
    }
    let at = random.below(update.changed.len() as u64) as usize;
    let node = &mut update.changed[at];
    match random.below(16) {
        0 => _ = update.changed.remove(at),
        1 => node.children.push(id),
        2 => node.children.clear(),
        3 => update.focus = id,
        4 => update.root = id,
        5 => node.id = id,
        6 => node.transform = vec![f64::NAN; 6],
        7 => node.transform = vec![1.0; 5],
        8 => node.value = Some("ü".into()),
        9 => node.run = None,
        10 => {
            let point = |random: &mut Random| AccessPoint {
                node: random.below(14),
                letter: random.below(4) as u32,
            };
            let (from, to) = (point(random), point(random));
            node.selection = Some(AccessSelection { from, to });
        }
        11 => node.label = Some("x".repeat(5_000)),
        12 => {
            if let Some(run) = &mut node.run {
                run.words = vec![0, 0, 200];
            }
        }
        13 => {
            if let Some(run) = &mut node.run {
                run.begins = vec![f32::INFINITY; run.lengths.len()];
                run.widths = run.begins.clone();
            }
        }
        14 => {
            if let Some(run) = &mut node.run {
                run.lengths.push(0);
            }
        }
        _ => node.role = AccessRole::TextRun,
    }
}

/// Whether everything below the root is there exactly once, slowly. `None` if not.
fn reach(nodes: &BTreeMap<u64, AccessNode>, root: u64) -> Option<BTreeSet<u64>> {
    let mut there = BTreeSet::new();
    let mut next = vec![root];
    while let Some(id) = next.pop() {
        if !there.insert(id) {
            return None;
        }
        next.extend(&nodes.get(&id)?.children);
    }
    Some(there)
}

/// Whether somebody who moves through a text would come to an empty run before the end, slowly.
fn has_trap(nodes: &BTreeMap<u64, AccessNode>, there: &BTreeSet<u64>) -> bool {
    fn runs(nodes: &BTreeMap<u64, AccessNode>, id: u64, all: &mut Vec<bool>) {
        all.extend(nodes[&id].run.iter().map(|run| run.lengths.is_empty()));
        for child in &nodes[&id].children {
            runs(nodes, *child, all);
        }
    }
    there.iter().any(|id| {
        use AccessRole::{Document, Label, ManyLines, Password, TextInput};
        let mut all = Vec::new();
        runs(nodes, *id, &mut all);
        all.pop();
        let is_text = matches!(
            nodes[id].role,
            Label | TextInput | ManyLines | Password | Document
        );
        is_text && all.contains(&true)
    })
}

/// Ask for everything that a screen reader could.
fn walk(tree: &Tree, random: &mut Random) -> usize {
    fn below(node: NodeRef<'_>, random: &mut Random, count: &mut usize) {
        *count += 1;
        _ = (
            node.label(),
            node.value(),
            node.bounding_box(),
            node.is_focused(),
        );
        if node.supports_text_ranges() {
            let all = node.document_range();
            _ = (all.text(), all.bounding_boxes());
            if let Some(selection) = node.text_selection() {
                _ = (selection.text(), selection.bounding_boxes());
            }
            let mut at = all.start();
            for _ in 0..40 {
                let (one, other) = (at.forward_to_word_start(), at.forward_to_line_end());
                _ = (
                    at.to_global_usv_index(),
                    at.forward_to_format_end(),
                    at.to_line_index(),
                );
                _ = (
                    at.backward_to_paragraph_start(),
                    at.forward_to_paragraph_end(),
                );
                _ = (one.backward_to_word_start(), other.backward_to_line_start());
                if at.is_document_end() {
                    break;
                }
                at = at.forward_to_character_start();
            }
            let place = Point::new(random.below(100) as f64, random.below(100) as f64);
            _ = node.text_position_at_point(place);
        }
        for child in node.children() {
            below(child, random, count);
        }
    }
    let mut count = 0;
    below(tree.state().root(), random, &mut count);
    _ = tree.state().focus();
    count
}

struct Silent;

impl AdapterCallback for Silent {
    fn register_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
    fn unregister_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
    fn emit_event(&self, _: &Adapter, _: Event) {}
}

impl ActionHandler for Silent {
    fn do_action(&mut self, _: ActionRequest) {}
}

fn told(elements: &Elements, nodes: Vec<(NodeId, Node)>, is_first: bool) -> TreeUpdate {
    TreeUpdate {
        nodes,
        tree: is_first.then(|| Info::new(elements.root().unwrap())),
        tree_id: TreeId::ROOT,
        focus: elements.focus(),
    }
}

struct Quiet;

impl accesskit_consumer::TreeChangeHandler for Quiet {
    fn node_added(&mut self, _: &NodeRef<'_>) {}
    fn node_updated(&mut self, _: &NodeRef<'_>, _: &NodeRef<'_>) {}
    fn focus_moved(&mut self, _: Option<&NodeRef<'_>>, _: Option<&NodeRef<'_>>) {}
    fn node_removed(&mut self, _: &NodeRef<'_>) {}
}

fn sorted(nodes: Vec<(NodeId, Node)>) -> BTreeMap<u64, Node> {
    nodes.into_iter().map(|(id, node)| (id.0, node)).collect()
}

#[test]
fn whatever_an_app_says_the_library_gets_a_tree_that_is_in_order() {
    let runs = std::env::var("FRT_TREES").map_or(3_000, |it| it.parse().unwrap());
    let (mut taken, mut refused) = (0, 0);
    let context = AppContext::new(Some("test".into()));
    for seed in 1..=runs {
        let mut random = Random(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed));
        let mut elements = Elements::default();
        let mut known: BTreeMap<u64, AccessNode> = BTreeMap::new();
        let mut library: Option<(Tree, Adapter)> = None;
        for _ in 0..12 {
            let next = any_tree(&mut random, 1);
            let changed = next
                .values()
                .filter(|node| known.get(&node.id) != Some(node));
            let ids: Vec<_> = next.keys().copied().collect();
            let mut said = update(1, random.pick(&ids), changed.cloned().collect());
            let is_spoiled = random.one_in(2);
            if is_spoiled {
                spoil(&mut random, &mut said);
            }
            let mut after = known.clone();
            after.extend(said.changed.iter().map(|node| (node.id, node.clone())));
            let there = reach(&after, said.root);
            let is_whole = there
                .as_ref()
                .is_some_and(|there| there.contains(&said.focus));
            let has_trap = there.as_ref().is_some_and(|there| has_trap(&after, there));
            // The first tree that is taken decides about the root, also a spoiled one.
            let has_other_root = elements.root().is_some_and(|root| root.0 != said.root);
            match elements.apply(said.clone()) {
                Ok(()) => {
                    assert!(
                        is_whole && !has_trap && after[&said.root].run.is_none(),
                        "seed {seed}: {said:?}"
                    );
                    taken += 1;
                    after.retain(|id, _| there.as_ref().unwrap().contains(id));
                    known = after;
                }
                Err(why) => {
                    assert!(
                        is_spoiled || has_trap || has_other_root,
                        "seed {seed}: {why}: {said:?}"
                    );
                    refused += 1;
                }
            }
            // The library does not hear of each update alone.
            if elements.is_empty() || random.one_in(3) {
                continue;
            }
            let news = elements.news();
            if let Some((tree, adapter)) = &mut library {
                tree.update_and_process_changes(told(&elements, news.clone(), false), &mut Quiet);
                adapter.update(told(&elements, news, false));
            } else {
                let all = || told(&elements, elements.all(), true);
                let adapter =
                    Adapter::new(&context, Silent, all(), true, Default::default(), Silent);
                library = Some((Tree::new(all(), true), adapter));
            }
            let (tree, _) = library.as_ref().unwrap();
            assert_eq!(walk(tree, &mut random), known.len(), "seed {seed}");
            // The same as for somebody who comes now.
            let all = sorted(elements.all());
            for (id, node) in &all {
                let own = tree
                    .state()
                    .node_by_tree_local_id(NodeId(*id), TreeId::ROOT);
                assert_eq!(own.unwrap().data(), node, "seed {seed}");
            }
        }
    }
    println!("{taken} updates taken, {refused} refused");
    assert!(taken > runs * 5 && refused > runs * 2);
}

#[test]
fn a_refused_update_changes_nothing() {
    let mut elements = Elements::default();
    let text = |text: &str| AccessNode {
        label: Some(text.into()),
        ..node(2, AccessRole::Label, vec![])
    };
    let root = node(1, AccessRole::Group, vec![2]);
    elements
        .apply(update(1, 1, vec![root.clone(), text("old")]))
        .unwrap();
    let before = sorted(elements.all());
    elements.news();
    let missing = node(1, AccessRole::Group, vec![2, 3]);
    let refused = elements.apply(update(1, 1, vec![missing, text("new")]));
    assert_eq!(refused, Err("an element is missing"));
    assert!(!elements.has_news());
    assert_eq!(sorted(elements.all()), before);
    assert!(
        elements.apply(update(7, 1, vec![])).is_err(),
        "another root"
    );
    assert!(elements.apply(update(1, 9, vec![])).is_err(), "no focus");
    let twice = elements.apply(update(1, 1, vec![text("a"), text("b")]));
    assert_eq!(twice, Err("an element is there twice"));
}

#[test]
fn an_app_cannot_say_too_much() {
    // One element with a million others below it.
    let many = |count: u64| {
        let children: Vec<_> = (2..=count).collect();
        let below = children
            .iter()
            .map(|id| node(*id, AccessRole::Label, vec![]));
        let mut all: Vec<_> = below.collect();
        all.push(node(1, AccessRole::List, children.clone()));
        update(1, 1, all)
    };
    let start = Instant::now();
    assert!(Elements::default().apply(many(1_000_000)).is_err());
    assert!(
        Elements::default()
            .apply(many(MAX_ELEMENTS as u64 + 1))
            .is_err()
    );
    assert_eq!(Elements::default().apply(many(MAX_ELEMENTS as u64)), Ok(()));
    println!("too many: {:?}", start.elapsed());

    let deep = |count: u64| {
        let below = |id| if id < count { vec![id + 1] } else { vec![] };
        let all = (1..=count).map(|id| node(id, AccessRole::Group, below(id)));
        update(1, 1, all.collect())
    };
    assert!(Elements::default().apply(deep(MAX_DEPTH as u64)).is_ok());
    assert!(
        Elements::default()
            .apply(deep(MAX_DEPTH as u64 + 1))
            .is_err()
    );

    // The largest one as often as it wants to.
    let mut elements = Elements::default();
    elements.apply(many(MAX_ELEMENTS as u64)).unwrap();
    let (now, start) = (Instant::now(), Instant::now());
    let mut count = 0;
    while elements.has_time(now) {
        let first = node(2, AccessRole::Button, vec![]);
        elements.apply(update(1, 1, vec![first])).unwrap();
        count += 1;
        assert!(count < 1_000, "there is no limit");
    }
    println!(
        "{count} updates of the largest tree take {:?}",
        start.elapsed()
    );
    assert!(count >= 100);
    assert!(!elements.has_time(now + Duration::from_millis(900)));
    assert!(elements.has_time(now + Duration::from_millis(1_001)));
}

#[test]
fn bytes_that_mean_nothing_are_refused() {
    let mut random = Random(77);
    let mut fine = 0;
    for _ in 0..20_000 {
        let bytes: Vec<_> = (0..random.below(200))
            .map(|_| random.below(256) as u8)
            .collect();
        fine += u32::from(read(&bytes).is_ok());
    }
    assert!(fine < 10, "{fine}");
}
