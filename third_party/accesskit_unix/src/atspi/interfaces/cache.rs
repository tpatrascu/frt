// Copyright 2026 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

use accesskit_atspi_common::{
    CacheNode, Error, FullNodeId, NodeIdOrRoot, PlatformNode, PlatformRoot,
};
use atspi::{CacheItem, ObjectRef, ObjectRefOwned};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use zbus::{
    fdo, interface,
    names::{OwnedUniqueName, UniqueName},
};

use super::map_root_error;
use crate::atspi::ObjectId;

pub(crate) fn object_ref(bus_name: &UniqueName, id: ObjectId) -> ObjectRefOwned {
    ObjectRef::new_owned(bus_name.to_owned(), id.path())
}

/// Where elements are below their parents. `PlatformNode::cache_node` counts all elements before each one,
/// which takes seconds for a list with 10,000 rows. This is only good for elements that come together.
#[derive(Default)]
pub(crate) struct Places(HashMap<(usize, FullNodeId), HashMap<FullNodeId, i32>>);

impl Places {
    fn index_of(&mut self, node: &PlatformNode, parent: NodeIdOrRoot) -> Result<i32, Error> {
        let NodeIdOrRoot::Node(parent) = parent else {
            return node.index_in_parent();
        };
        let key = (node.adapter_id(), parent);
        if let Some(index) = self.0.get(&key).and_then(|all| all.get(&node.id())) {
            return Ok(*index);
        }
        let children: Vec<_> = node.relative(parent).map_children(|id| id)?;
        let all: HashMap<_, _> = children.into_iter().zip(0..).collect();
        let index = all.get(&node.id()).copied();
        self.0.insert(key, all);
        index.map_or_else(|| node.index_in_parent(), Ok)
    }
}

pub(crate) fn cache_item_for_node(
    bus_name: &UniqueName,
    node: &PlatformNode,
    places: &mut Places,
) -> Result<CacheItem, Error> {
    let parent = node.parent()?;
    let node = CacheNode {
        adapter_id: node.adapter_id(),
        id: node.id(),
        parent,
        index_in_parent: places.index_of(node, parent)?,
        child_count: node.child_count()?,
        interfaces: node.interfaces()?,
        name: node.name()?,
        description: node.description()?,
        role: node.role()?,
        states: node.state(),
    };
    Ok(cache_item(bus_name, node))
}

fn cache_item(bus_name: &UniqueName, node: CacheNode) -> CacheItem {
    let parent = match node.parent {
        NodeIdOrRoot::Root => ObjectId::Root,
        NodeIdOrRoot::Node(node_id) => ObjectId::Node {
            adapter: node.adapter_id,
            node: node_id,
        },
    };
    CacheItem {
        object: object_ref(
            bus_name,
            ObjectId::Node {
                adapter: node.adapter_id,
                node: node.id,
            },
        ),
        app: object_ref(bus_name, ObjectId::Root),
        parent: object_ref(bus_name, parent),
        index: node.index_in_parent,
        children: node.child_count,
        ifaces: node.interfaces,
        short_name: node.name,
        role: node.role,
        name: node.description,
        states: node.states,
    }
}

fn application_cache_item(
    bus_name: &UniqueName,
    root: &PlatformRoot,
    desktop: ObjectRefOwned,
) -> Result<CacheItem, Error> {
    Ok(CacheItem {
        object: object_ref(bus_name, ObjectId::Root),
        app: object_ref(bus_name, ObjectId::Root),
        parent: desktop,
        index: root.index_in_parent(),
        children: root.child_count()?,
        ifaces: root.interfaces(),
        short_name: root.name()?,
        role: root.role(),
        name: root.description()?,
        states: root.state(),
    })
}

pub(crate) struct CacheInterface {
    bus_name: OwnedUniqueName,
    root: PlatformRoot,
    desktop: Arc<OnceLock<ObjectRefOwned>>,
}

impl CacheInterface {
    pub fn new(
        bus_name: OwnedUniqueName,
        root: PlatformRoot,
        desktop: Arc<OnceLock<ObjectRefOwned>>,
    ) -> Self {
        Self {
            bus_name,
            root,
            desktop,
        }
    }

    fn items(&self) -> Result<Vec<CacheItem>, Error> {
        let bus_name = self.bus_name.inner();
        let descendants: Vec<CacheItem> = self
            .root
            .map_descendant_cache_nodes(|node| cache_item(bus_name, node))?;

        let desktop = self.desktop.get().cloned().unwrap_or_default();
        let mut items = Vec::with_capacity(descendants.len() + 1);
        items.push(application_cache_item(bus_name, &self.root, desktop)?);
        items.extend(descendants);
        Ok(items)
    }
}

#[interface(name = "org.a11y.atspi.Cache")]
impl CacheInterface {
    fn get_items(&self) -> fdo::Result<Vec<CacheItem>> {
        self.items().map_err(map_root_error)
    }
}

#[cfg(test)]
mod tests {
    use super::{CacheInterface, Places, cache_item, cache_item_for_node, object_ref};
    use crate::atspi::ObjectId;
    use accesskit::{
        ActionHandler, ActionRequest, Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate,
    };
    use accesskit_atspi_common::{
        Adapter, AdapterCallback, AppContext, Event, FullNodeId, PlatformRoot, WindowBounds,
    };
    use atspi::{Interface, ObjectRefOwned, Role as AtspiRole};
    use std::sync::{Arc, OnceLock};
    use zbus::names::{OwnedUniqueName, UniqueName};

    struct NoOpActionHandler;
    impl ActionHandler for NoOpActionHandler {
        fn do_action(&mut self, _request: ActionRequest) {}
    }

    struct NoOpCallback;
    impl AdapterCallback for NoOpCallback {
        fn register_interfaces(&self, _: &Adapter, _: FullNodeId, _: atspi::InterfaceSet) {}
        fn unregister_interfaces(&self, _: &Adapter, _: FullNodeId, _: atspi::InterfaceSet) {}
        fn emit_event(&self, _: &Adapter, _: Event) {}
    }

    fn with_children(role: Role, children: &[NodeId]) -> Node {
        let mut node = Node::new(role);
        node.set_children(children.to_vec());
        node
    }

    const BUS_NAME: &str = ":1.0";

    fn root_for(update: TreeUpdate) -> (Adapter, PlatformRoot) {
        let app_context = AppContext::new(None);
        let adapter = Adapter::new(
            &app_context,
            NoOpCallback,
            update,
            false,
            WindowBounds::default(),
            NoOpActionHandler,
        );
        let root = adapter.platform_root();
        (adapter, root)
    }

    fn bus_name() -> OwnedUniqueName {
        OwnedUniqueName::try_from(BUS_NAME).unwrap()
    }

    fn cache(update: TreeUpdate) -> (Adapter, CacheInterface) {
        let (adapter, root) = root_for(update);
        let desktop = Arc::new(OnceLock::new());
        desktop.set(desktop_ref()).unwrap();
        (adapter, CacheInterface::new(bus_name(), root, desktop))
    }

    fn window_with_button() -> TreeUpdate {
        TreeUpdate {
            nodes: vec![
                (NodeId(0), with_children(Role::Window, &[NodeId(1)])),
                (NodeId(1), Node::new(Role::Button)),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        }
    }

    fn root_ref() -> ObjectRefOwned {
        object_ref(
            &UniqueName::from_static_str_unchecked(BUS_NAME),
            ObjectId::Root,
        )
    }

    fn desktop_ref() -> ObjectRefOwned {
        ObjectRefOwned::from_static_str_unchecked(":1.1", "/org/a11y/atspi/accessible/root")
    }

    #[test]
    fn get_items_prepends_application_root() {
        let (_adapter, iface) = cache(window_with_button());
        let items = iface.items().unwrap();
        let [app, _window, _button] = items.as_slice() else {
            panic!("expected application root, window, and button");
        };
        assert_eq!(app.object, root_ref());
        assert_eq!(app.app, root_ref());
        assert_eq!(app.parent, desktop_ref());
        assert_eq!(app.index, -1);
        assert_eq!(app.children, 1);
        assert_eq!(app.role, AtspiRole::Application);
        assert!(app.ifaces.contains(Interface::Application));
    }

    #[test]
    fn top_window_parent_is_application_root() {
        let (_adapter, iface) = cache(window_with_button());
        let items = iface.items().unwrap();
        let [_app, window, _button] = items.as_slice() else {
            panic!("expected application root, window, and button");
        };
        assert_eq!(window.parent, root_ref());
        assert_eq!(window.index, 0);
        assert!(
            window
                .object
                .path_as_str()
                .starts_with("/org/a11y/atspi/accessible/")
        );
        assert_eq!(window.object.name_as_str(), Some(BUS_NAME));
    }

    #[test]
    fn many_children_are_where_they_are_for_the_library() {
        let ids: Vec<_> = (1..=50).map(NodeId).collect();
        let mut nodes = vec![(NodeId(0), with_children(Role::Window, &ids))];
        nodes.extend(ids.iter().map(|id| {
            let mut node = Node::new(Role::Button);
            if id.0 % 7 == 0 {
                node.set_hidden();
            }
            (*id, node)
        }));
        let update = TreeUpdate {
            nodes,
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let (adapter, _root) = root_for(update);
        let window = adapter.platform_node(adapter.root_id());
        let children: Vec<_> = window.map_children(|id| id).unwrap();
        assert_eq!(children.len(), 43);
        let mut places = Places::default();
        let bus_name = UniqueName::from_static_str_unchecked(BUS_NAME);
        for id in children.into_iter().rev().chain([adapter.root_id()]) {
            let node = adapter.platform_node(id);
            let item = cache_item_for_node(&bus_name, &node, &mut places).unwrap();
            assert_eq!(item, cache_item(&bus_name, node.cache_node().unwrap()));
        }
        assert_eq!(places.0.len(), 1);
    }

    #[test]
    fn filtered_child_excluded_from_items_and_counts() {
        let mut hidden = Node::new(Role::Button);
        hidden.set_hidden();
        let update = TreeUpdate {
            nodes: vec![
                (
                    NodeId(0),
                    with_children(Role::Window, &[NodeId(1), NodeId(2)]),
                ),
                (NodeId(1), Node::new(Role::Button)),
                (NodeId(2), hidden),
            ],
            tree: Some(TreeInfo::new(NodeId(0))),
            tree_id: TreeId::ROOT,
            focus: NodeId(0),
        };
        let (_adapter, iface) = cache(update);
        let items = iface.items().unwrap();
        let [app_root, window, _visible_button] = items.as_slice() else {
            panic!("expected application root, window, and visible button only");
        };
        assert_eq!(app_root.children, 1);
        assert_eq!(window.children, 1);
    }

    #[test]
    fn object_ref_encodes_bus_name_and_node_path() {
        let (_adapter, root) = root_for(window_with_button());
        let (adapter_id, node_id) = root.child_id_at_index(0).unwrap().unwrap();
        let expected_path = ObjectId::Node {
            adapter: adapter_id,
            node: node_id,
        }
        .path();
        let reference = object_ref(
            &UniqueName::from_static_str_unchecked(BUS_NAME),
            ObjectId::Node {
                adapter: adapter_id,
                node: node_id,
            },
        );
        assert_eq!(reference.name_as_str(), Some(BUS_NAME));
        assert_eq!(reference.path_as_str(), expected_path.as_str());
    }

    #[test]
    fn multi_adapter_windows_have_distinct_indices() {
        let app_context = AppContext::new(None);
        let _a0 = Adapter::new(
            &app_context,
            NoOpCallback,
            window_with_button(),
            false,
            WindowBounds::default(),
            NoOpActionHandler,
        );
        let _a1 = Adapter::new(
            &app_context,
            NoOpCallback,
            window_with_button(),
            false,
            WindowBounds::default(),
            NoOpActionHandler,
        );
        let iface = CacheInterface::new(
            bus_name(),
            PlatformRoot::new(&app_context),
            Arc::new(OnceLock::new()),
        );
        let items = iface.items().unwrap();

        let app_root = &items[0];
        assert_eq!(app_root.children, 2);

        let windows = items.iter().filter(|item| item.parent == root_ref());
        let mut window_indices: Vec<i32> = windows.map(|item| item.index).collect();
        window_indices.sort();
        assert_eq!(window_indices, vec![0, 1]);
    }
}
