//! A sorted map that also knows positions: which entry is at position 4,711, and at which position
//! is this key?
//!
//! It is a B+ tree. Entries are only in the leaves, and each inner node keeps the number of entries
//! below each child.

use std::borrow::Borrow;
use std::fmt::Debug;
use std::ops::{Bound, RangeBounds};

/// A sorted map with positions. A block holds at most `B` entries or children, and at least half as
/// many, except for the root.
#[derive(Clone)]
pub struct CountedBTree<K, V, const B: usize = 64> {
    root: Node<K, V>,
    len: usize,
}

#[derive(Clone)]
enum Node<K, V> {
    Leaf(Leaf<K, V>),
    Inner(Inner<K, V>),
}

#[derive(Clone)]
struct Leaf<K, V> {
    keys: Vec<K>,
    values: Vec<V>,
}

#[derive(Clone)]
struct Inner<K, V> {
    /// One less than children. All keys of child `i` are below `splits[i]`, and those of child
    /// `i + 1` are not. A split does not have to be the key of an entry.
    splits: Vec<K>,
    /// The number of entries below each child.
    counts: Vec<usize>,
    children: Vec<Node<K, V>>,
}

/// The right half of a node that was too large, and the split before it.
type Split<K, V> = Option<(K, Node<K, V>)>;

impl<K, V> Default for Leaf<K, V> {
    fn default() -> Self {
        Self {
            keys: Vec::new(),
            values: Vec::new(),
        }
    }
}

impl<K, V> Node<K, V> {
    /// Entries of a leaf, or children of an inner node.
    fn size(&self) -> usize {
        match self {
            Node::Leaf(leaf) => leaf.keys.len(),
            Node::Inner(inner) => inner.children.len(),
        }
    }

    /// All entries below this node.
    fn count(&self) -> usize {
        match self {
            Node::Leaf(leaf) => leaf.keys.len(),
            Node::Inner(inner) => inner.counts.iter().sum(),
        }
    }
}

impl<K, V, const B: usize> Default for CountedBTree<K, V, B> {
    fn default() -> Self {
        const { assert!(B >= 4 && B.is_multiple_of(2), "a block needs room to split") };
        Self {
            root: Node::Leaf(Leaf::default()),
            len: 0,
        }
    }
}

impl<K: Ord + Clone, V, const B: usize> CountedBTree<K, V, B> {
    const MIN: usize = B / 2;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the value that the key had before.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        let (old, split) = Self::insert_below(&mut self.root, key, value);
        if let Some((split, right)) = split {
            let left = std::mem::replace(&mut self.root, Node::Leaf(Leaf::default()));
            self.root = Node::Inner(Inner {
                splits: vec![split],
                counts: vec![left.count(), right.count()],
                children: vec![left, right],
            });
        }
        self.len += usize::from(old.is_none());
        old
    }

    fn insert_below(node: &mut Node<K, V>, key: K, value: V) -> (Option<V>, Split<K, V>) {
        match node {
            Node::Leaf(leaf) => {
                match leaf.keys.binary_search(&key) {
                    Ok(at) => {
                        let old = std::mem::replace(&mut leaf.values[at], value);
                        return (Some(old), None);
                    }
                    Err(at) => {
                        leaf.keys.insert(at, key);
                        leaf.values.insert(at, value);
                    }
                }
                if leaf.keys.len() <= B {
                    return (None, None);
                }
                let right = Leaf {
                    keys: leaf.keys.split_off(Self::MIN),
                    values: leaf.values.split_off(Self::MIN),
                };
                (None, Some((right.keys[0].clone(), Node::Leaf(right))))
            }
            Node::Inner(inner) => {
                let at = inner.child_for(&key);
                let (old, split) = Self::insert_below(&mut inner.children[at], key, value);
                inner.counts[at] += usize::from(old.is_none());
                let Some((split, right)) = split else {
                    return (old, None);
                };
                let moved = right.count();
                inner.counts[at] -= moved;
                inner.splits.insert(at, split);
                inner.counts.insert(at + 1, moved);
                inner.children.insert(at + 1, right);
                if inner.children.len() <= B {
                    return (old, None);
                }
                let right = Inner {
                    splits: inner.splits.split_off(Self::MIN),
                    counts: inner.counts.split_off(Self::MIN),
                    children: inner.children.split_off(Self::MIN),
                };
                let split = inner.splits.pop().expect("a split before the right half");
                (old, Some((split, Node::Inner(right))))
            }
        }
    }

    /// Returns the value of the removed entry.
    pub fn remove<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        let old = Self::remove_below(&mut self.root, key)?;
        self.len -= 1;
        if let Node::Inner(inner) = &mut self.root
            && inner.children.len() == 1
        {
            self.root = inner.children.pop().expect("one child");
        }
        Some(old)
    }

    fn remove_below<Q: Ord + ?Sized>(node: &mut Node<K, V>, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        match node {
            Node::Leaf(leaf) => {
                let at = leaf.find(key).ok()?;
                leaf.keys.remove(at);
                Some(leaf.values.remove(at))
            }
            Node::Inner(inner) => {
                let at = inner.child_for(key);
                let old = Self::remove_below(&mut inner.children[at], key)?;
                inner.counts[at] -= 1;
                if inner.children[at].size() < Self::MIN {
                    inner.refill(at.saturating_sub(1), B);
                }
                Some(old)
            }
        }
    }

    pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        let mut node = &self.root;
        loop {
            match node {
                Node::Leaf(leaf) => return leaf.find(key).ok().map(|at| &leaf.values[at]),
                Node::Inner(inner) => node = &inner.children[inner.child_for(key)],
            }
        }
    }

    /// The entry at a position, counted from 0.
    pub fn get_at(&self, position: usize) -> Option<(&K, &V)> {
        self.iter_at(position).next()
    }

    pub fn position_of<Q: Ord + ?Sized>(&self, key: &Q) -> Option<usize>
    where
        K: Borrow<Q>,
    {
        self.find(key).ok()
    }

    /// The position of a key, or the one that it would have.
    fn find<Q: Ord + ?Sized>(&self, key: &Q) -> Result<usize, usize>
    where
        K: Borrow<Q>,
    {
        let mut node = &self.root;
        let mut before = 0;
        loop {
            match node {
                Node::Leaf(leaf) => {
                    let found = leaf.find(key);
                    return found.map(|at| before + at).map_err(|at| before + at);
                }
                Node::Inner(inner) => {
                    let at = inner.child_for(key);
                    before += inner.counts[..at].iter().sum::<usize>();
                    node = &inner.children[at];
                }
            }
        }
    }

    /// All entries in order.
    pub fn iter(&self) -> Iter<'_, K, V> {
        self.iter_at(0)
    }

    /// The entries from a position on.
    pub fn iter_at(&self, position: usize) -> Iter<'_, K, V> {
        let mut iter = Iter {
            path: Vec::new(),
            leaf: None,
            left: self.len.saturating_sub(position),
        };
        if iter.left > 0 {
            iter.descend(&self.root, position);
        }
        iter
    }

    /// The entries whose keys are in a range. An impossible range is empty.
    pub fn range<Q: Ord + ?Sized>(&self, keys: impl RangeBounds<Q>) -> Iter<'_, K, V>
    where
        K: Borrow<Q>,
    {
        let after = |key: &Q| self.find(key).map_or_else(|at| at, |at| at + 1);
        let before = |key: &Q| self.find(key).unwrap_or_else(|at| at);
        let start = match keys.start_bound() {
            Bound::Unbounded => 0,
            Bound::Included(key) => before(key),
            Bound::Excluded(key) => after(key),
        };
        let end = match keys.end_bound() {
            Bound::Unbounded => self.len,
            Bound::Included(key) => after(key),
            Bound::Excluded(key) => before(key),
        };
        let mut iter = self.iter_at(start);
        iter.left = end.saturating_sub(start);
        iter
    }

    /// Whether counts, order, splits and the size of blocks are right. For tests, because it reads
    /// everything.
    pub fn check(&self) -> Result<(), String>
    where
        K: Debug,
    {
        let mut depth = None;
        let count = Self::check_below(&self.root, (None, None), true, 0, &mut depth)?;
        match count == self.len {
            true => Ok(()),
            false => Err(format!("the tree has {count} entries, not {}", self.len)),
        }
    }

    fn check_below(
        node: &Node<K, V>,
        (low, high): (Option<&K>, Option<&K>),
        is_root: bool,
        level: usize,
        depth: &mut Option<usize>,
    ) -> Result<usize, String>
    where
        K: Debug,
    {
        let size = node.size();
        let smallest = match (is_root, node) {
            (false, _) => Self::MIN,
            (true, Node::Inner(_)) => 2,
            (true, Node::Leaf(_)) => 0,
        };
        if size < smallest || size > B {
            return Err(format!("a block at level {level} has the size {size}"));
        }
        let keys = match node {
            Node::Leaf(leaf) => &leaf.keys,
            Node::Inner(inner) => &inner.splits,
        };
        if !keys.is_sorted_by(|a, b| a < b) {
            return Err(format!("not sorted: {keys:?}"));
        }
        let fits = |key: &K| low.is_none_or(|low| low <= key) && high.is_none_or(|high| key < high);
        if let Some(key) = keys.iter().find(|key| !fits(key)) {
            return Err(format!("{key:?} is not between {low:?} and {high:?}"));
        }
        let inner = match node {
            Node::Leaf(leaf) => {
                if *depth.get_or_insert(level) != level {
                    return Err("leaves at different levels".into());
                }
                return match leaf.values.len() == size {
                    true => Ok(size),
                    false => Err("keys without values".into()),
                };
            }
            Node::Inner(inner) => inner,
        };
        if inner.splits.len() + 1 != size || inner.counts.len() != size {
            return Err(format!("a block at level {level} has lists of other sizes"));
        }
        for (at, child) in inner.children.iter().enumerate() {
            let low = at.checked_sub(1).map_or(low, |at| Some(&inner.splits[at]));
            let high = inner.splits.get(at).or(high);
            let count = Self::check_below(child, (low, high), false, level + 1, depth)?;
            if count != inner.counts[at] {
                return Err(format!("counted {} entries of {count}", inner.counts[at]));
            }
        }
        Ok(inner.counts.iter().sum())
    }
}

impl<K: Ord, V> Leaf<K, V> {
    fn find<Q: Ord + ?Sized>(&self, key: &Q) -> Result<usize, usize>
    where
        K: Borrow<Q>,
    {
        self.keys.binary_search_by(|other| other.borrow().cmp(key))
    }
}

impl<K: Ord + Clone, V> Inner<K, V> {
    /// The child that has this key, if any does.
    fn child_for<Q: Ord + ?Sized>(&self, key: &Q) -> usize
    where
        K: Borrow<Q>,
    {
        self.splits.partition_point(|split| split.borrow() <= key)
    }

    /// Child `at` or the one after it has too little: join both, or move something over.
    fn refill(&mut self, at: usize, most: usize) {
        let (left, right) = self.children.split_at_mut(at + 1);
        let (left, right) = (&mut left[at], &mut right[0]);
        let split = &mut self.splits[at];
        let join = left.size() + right.size() <= most;
        let to_right = left.size() > right.size();
        let moved = match (left, right) {
            (Node::Leaf(left), Node::Leaf(right)) => {
                if join {
                    left.keys.append(&mut right.keys);
                    left.values.append(&mut right.values);
                } else {
                    if to_right {
                        let entry = left.keys.pop().zip(left.values.pop());
                        let (key, value) = entry.expect("the larger one has entries");
                        right.keys.insert(0, key);
                        right.values.insert(0, value);
                    } else {
                        left.keys.push(right.keys.remove(0));
                        left.values.push(right.values.remove(0));
                    }
                    *split = right.keys[0].clone();
                }
                1
            }
            (Node::Inner(left), Node::Inner(right)) => {
                if join {
                    left.splits.push(split.clone());
                    left.splits.append(&mut right.splits);
                    left.counts.append(&mut right.counts);
                    left.children.append(&mut right.children);
                    0
                } else if to_right {
                    let child = left.children.pop().zip(left.counts.pop());
                    let (child, count) = child.expect("the larger one has children");
                    let before = left.splits.pop().expect("as many splits");
                    right.splits.insert(0, std::mem::replace(split, before));
                    right.counts.insert(0, count);
                    right.children.insert(0, child);
                    count
                } else {
                    let count = right.counts.remove(0);
                    let after = right.splits.remove(0);
                    left.splits.push(std::mem::replace(split, after));
                    left.counts.push(count);
                    left.children.push(right.children.remove(0));
                    count
                }
            }
            _ => unreachable!("children of one block have the same depth"),
        };
        if join {
            self.splits.remove(at);
            self.children.remove(at + 1);
            self.counts[at] += self.counts.remove(at + 1);
        } else if to_right {
            self.counts[at] -= moved;
            self.counts[at + 1] += moved;
        } else {
            self.counts[at] += moved;
            self.counts[at + 1] -= moved;
        }
    }
}

/// Sorts the entries and builds full enough blocks, which is much faster than inserting one by one.
/// If a key occurs several times, the last one counts.
impl<K: Ord + Clone, V, const B: usize> FromIterator<(K, V)> for CountedBTree<K, V, B> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        let mut entries: Vec<_> = entries.into_iter().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|later, kept| {
            let same = later.0 == kept.0;
            if same {
                std::mem::swap(later, kept);
            }
            same
        });
        let len = entries.len();
        if len == 0 {
            return Self::default();
        }
        // Each node with its smallest key.
        let mut entries = entries.into_iter();
        let mut level: Vec<(K, Node<K, V>)> = Vec::new();
        for size in block_sizes(len, B) {
            let (keys, values): (Vec<_>, Vec<_>) = entries.by_ref().take(size).unzip();
            level.push((keys[0].clone(), Node::Leaf(Leaf { keys, values })));
        }
        while level.len() > 1 {
            let sizes = block_sizes(level.len(), B);
            let mut nodes = level.into_iter();
            level = sizes
                .map(|size| {
                    let (mut splits, children): (Vec<_>, Vec<_>) =
                        nodes.by_ref().take(size).unzip();
                    let first = splits.remove(0);
                    let counts = children.iter().map(Node::count).collect();
                    let inner = Inner {
                        splits,
                        counts,
                        children,
                    };
                    (first, Node::Inner(inner))
                })
                .collect();
        }
        let (_, root) = level.pop().expect("there are entries");
        Self { root, len }
    }
}

/// Divide `count` things into blocks that are about three quarters full, so that the next insertions
/// have room.
fn block_sizes(count: usize, most: usize) -> impl Iterator<Item = usize> {
    let blocks = count.div_ceil(most * 3 / 4).min(count / (most / 2)).max(1);
    (0..blocks).map(move |block| count / blocks + usize::from(block < count % blocks))
}

/// Entries in order. See [`CountedBTree::iter`].
pub struct Iter<'a, K, V> {
    /// The inner nodes above the leaf, each with the number of its next child.
    path: Vec<(&'a Inner<K, V>, usize)>,
    leaf: Option<(&'a Leaf<K, V>, usize)>,
    left: usize,
}

impl<'a, K, V> Iter<'a, K, V> {
    fn descend(&mut self, mut node: &'a Node<K, V>, mut position: usize) {
        while let Node::Inner(inner) = node {
            let mut at = 0;
            while position >= inner.counts[at] {
                position -= inner.counts[at];
                at += 1;
            }
            self.path.push((inner, at + 1));
            node = &inner.children[at];
        }
        if let Node::Leaf(leaf) = node {
            self.leaf = Some((leaf, position));
        }
    }
}

impl<'a, K, V> Iterator for Iter<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        self.left = self.left.checked_sub(1)?;
        loop {
            let (leaf, at) = self.leaf.as_mut()?;
            if let Some(key) = leaf.keys.get(*at) {
                *at += 1;
                return Some((key, &leaf.values[*at - 1]));
            }
            // Up to the first node that has another child, and down again.
            let next = loop {
                let (inner, next) = self.path.last_mut()?;
                if let Some(child) = inner.children.get(*next) {
                    *next += 1;
                    break child;
                }
                self.path.pop();
            };
            self.descend(next, 0);
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl<K, V> ExactSizeIterator for Iter<'_, K, V> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_rows::Rng;

    /// Random changes, compared with a sorted list. The tree is checked after every `check_each`.
    fn compare<const B: usize>(seed: u64, steps: usize, most: usize, check_each: usize) {
        let mut rng = Rng::new(seed);
        let mut tree = CountedBTree::<u32, usize, B>::new();
        let mut list = Vec::<(u32, usize)>::new();
        // Grows, shrinks to nothing, and grows again.
        let mut growing = true;
        for step in 0..steps {
            if list.len() >= most {
                growing = false;
            } else if list.is_empty() {
                growing = true;
            }
            let key = match rng.below(4) {
                0 if !list.is_empty() => list[rng.below(list.len())].0,
                _ => rng.below(most * 2) as u32,
            };
            let found = list.binary_search_by_key(&key, |entry| entry.0);
            if rng.below(100) < if growing { 70 } else { 20 } {
                let old = match found {
                    Ok(at) => Some(std::mem::replace(&mut list[at].1, step)),
                    Err(at) => {
                        list.insert(at, (key, step));
                        None
                    }
                };
                assert_eq!(tree.insert(key, step), old);
            } else {
                // Mostly keys that exist, or it would hardly shrink.
                let at = found.or_else(|at| if at < list.len() { Ok(at) } else { Err(at) });
                let key = at.map_or(key, |at| list[at].0);
                let old = at.ok().map(|at| list.remove(at).1);
                assert_eq!(tree.remove(&key), old);
            }
            assert_eq!(tree.len(), list.len());
            let entry = |at: usize| list.get(at).map(|entry| (&entry.0, &entry.1));
            let at = rng.below(list.len() + 2);
            assert_eq!(tree.get_at(at), entry(at));
            let found = list.binary_search_by_key(&key, |entry| entry.0);
            assert_eq!(tree.position_of(&key), found.ok());
            assert_eq!(tree.get(&key), found.ok().map(|at| &list[at].1));
            if step % check_each == 0 {
                tree.check().unwrap();
                assert!(tree.iter().eq(list.iter().map(|(key, value)| (key, value))));
            }
        }
    }

    #[test]
    fn it_equals_a_sorted_list_in_100_000_random_steps() {
        // Small blocks give a deep tree with few entries, so it can be checked at every step.
        std::thread::scope(|scope| {
            scope.spawn(|| compare::<4>(1, 50_000, 300, 1));
            scope.spawn(|| compare::<6>(2, 25_000, 500, 1));
            scope.spawn(|| compare::<64>(3, 25_000, 1_000, 1));
            // Three levels of the real size.
            scope.spawn(|| compare::<64>(4, 60_000, 9_000, 500));
        });
    }

    #[test]
    fn building_it_at_once_gives_valid_blocks_for_every_size() {
        for len in (0..700).chain([4_095, 4_096, 4_097, 10_000]) {
            let entries = (0..len).rev().map(|key| (key, key * 2));
            let mut tree: CountedBTree<_, _> = entries.collect();
            tree.check().unwrap();
            assert_eq!(tree.len(), len);
            assert!(tree.iter().map(|entry| *entry.0).eq(0..len));
            tree.insert(len, 0);
            tree.remove(&0);
            tree.check().unwrap();
        }
        let twice = [(1, 'a'), (2, 'b'), (1, 'c'), (1, 'd')];
        let tree: CountedBTree<_, _> = twice.into_iter().collect();
        assert!(tree.iter().eq([(&1, &'d'), (&2, &'b')]));
    }

    #[test]
    fn ranges_have_the_entries_between_two_keys() {
        let tree: CountedBTree<i32, (), 4> = (0..100).map(|key| (key * 2, ())).collect();
        let keys = |range: Iter<'_, i32, ()>| -> Vec<i32> { range.map(|entry| *entry.0).collect() };
        assert_eq!(keys(tree.range(10..16)), [10, 12, 14]);
        assert_eq!(keys(tree.range(9..=16)), [10, 12, 14, 16]);
        assert_eq!(keys(tree.range(..3)), [0, 2]);
        assert_eq!(keys(tree.range(195..)), [196, 198]);
        assert_eq!(tree.range::<i32>(..).len(), 100);
        assert_eq!(tree.range(200..).len(), 0);
        let after = (Bound::Excluded(10), Bound::Included(12));
        assert_eq!(keys(tree.range(after)), [12]);
        #[expect(clippy::reversed_empty_ranges)]
        let reversed = 16..10;
        assert_eq!(tree.range(reversed).count(), 0);
        assert_eq!(tree.iter_at(98).count(), 2);
        assert_eq!(tree.iter_at(1_000).count(), 0);
    }
}
