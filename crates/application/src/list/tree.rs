//! Trees shown as flat lists (spec §11.3: the Topic Panel's value tree, the Graph Panel):
//! the visible rows of a tree, in depth-first order, each with its depth; expanding or
//! collapsing a row inserts or removes the rows below it.
//!
//! Every row has a key, the path of key parts from its root; ordering keys
//! lexicographically gives depth-first order (a parent before its children) as long as the
//! owner numbers siblings in the order it shows them. The owner rebuilds the visible rows
//! (descending only into [`is_expanded`](FlatTree::is_expanded) rows) whenever its data or
//! the expansion changed, and [`plan`](FlatTree::plan) turns them into the few changes from
//! the shown rows ([`sorted`]: removal, insertion and change runs, or a Reset), applied once
//! per frame by [`apply`].

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::sorted::{self, Plan};
use super::ListOps;

/// Expanded rows remembered at most; expanding more is refused.
pub const MAX_EXPANDED: usize = 4096;

/// One visible row.
#[derive(Clone, PartialEq, Debug)]
pub struct TreeRow<K, D> {
    /// The path from the root; never empty.
    pub key: Vec<K>,
    pub expandable: bool,
    pub expanded: bool,
    pub data: D,
}

impl<K, D> TreeRow<K, D> {
    /// 0 for a root row.
    pub fn depth(&self) -> usize {
        self.key.len().saturating_sub(1)
    }
}

/// The shown rows of a tree and which rows are expanded.
pub struct FlatTree<K, D> {
    rows: Vec<TreeRow<K, D>>,
    expanded: BTreeSet<Vec<K>>,
    /// Every expandable row counts as expanded.
    expand_all: bool,
    /// The expansion changed since the rows were built.
    dirty: bool,
    /// The next update keeps the expansion of rows it no longer shows.
    keep_hidden: bool,
}

impl<K, D> Default for FlatTree<K, D> {
    fn default() -> FlatTree<K, D> {
        FlatTree { rows: Vec::new(), expanded: BTreeSet::new(), expand_all: false, dirty: false, keep_hidden: false }
    }
}

impl<K: Ord + Clone, D: PartialEq> FlatTree<K, D> {
    pub fn new() -> FlatTree<K, D> {
        FlatTree::default()
    }

    pub fn rows(&self) -> &[TreeRow<K, D>] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<&TreeRow<K, D>> {
        self.rows.get(index)
    }

    /// Whether the owner shows the children of the row with `key` (if it has any).
    pub fn is_expanded(&self, key: &[K]) -> bool {
        self.expand_all || self.expanded.contains(key)
    }

    /// The expansion changed: the owner rebuilds the rows at its next update.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Expands or collapses shown row `index`; `false` if it has no children or too many
    /// rows are expanded already.
    pub fn toggle(&mut self, index: usize) -> bool {
        let Some(row) = self.rows.get(index) else { return false };
        if !row.expandable {
            return false;
        }
        let (key, expanded) = (row.key.clone(), row.expanded);
        if self.expand_all {
            // Leave the mode, keeping what it shows expanded.
            self.expand_all = false;
            let shown: Vec<Vec<K>> = self.rows.iter().filter(|r| r.expanded).map(|r| r.key.clone()).collect();
            for key in shown {
                if self.expanded.len() < MAX_EXPANDED {
                    self.expanded.insert(key);
                }
            }
        }
        self.set_expanded(key, !expanded)
    }

    /// Expands or collapses the row with `key`; `false` if too many rows are expanded.
    pub fn set_expanded(&mut self, key: Vec<K>, expanded: bool) -> bool {
        let changed = if expanded {
            if self.expanded.len() >= MAX_EXPANDED && !self.expanded.contains(&key) {
                return false;
            }
            self.expanded.insert(key)
        } else {
            self.expanded.remove(&key)
        };
        self.dirty |= changed;
        true
    }

    /// Shows every row (the owner bounds how many children a row has).
    pub fn expand_all(&mut self) {
        self.dirty |= !self.expand_all;
        self.expand_all = true;
    }

    pub fn collapse_all(&mut self) {
        self.dirty |= self.expand_all || !self.expanded.is_empty();
        self.expand_all = false;
        self.expanded.clear();
    }

    /// The changes from the shown rows to `rows` (the visible rows, any order; keys unique).
    /// Read-only; `reset` replaces everything (the tree shows something else now).
    pub fn plan(&self, mut rows: Vec<TreeRow<K, D>>, reset: bool) -> Plan<TreeRow<K, D>> {
        rows.sort_by(|a, b| a.key.cmp(&b.key));
        sorted::plan(&self.rows, rows, by_key, reset)
    }

    /// The rows of the next update are filtered differently: rows it no longer shows still
    /// exist, so their expansion stays (bounded by [`MAX_EXPANDED`]).
    pub fn keep_hidden_once(&mut self) {
        self.keep_hidden = true;
    }

    /// After the rows changed: forgets the expansion of rows that no longer exist.
    fn settle(&mut self) {
        self.dirty = false;
        if std::mem::take(&mut self.keep_hidden) || self.expanded.is_empty() {
            return;
        }
        let shown: BTreeMap<&[K], bool> = self.rows.iter().map(|r| (r.key.as_slice(), r.expanded)).collect();
        // Kept: rows still shown, and rows under a shown, collapsed row (hidden, not gone).
        self.expanded.retain(|key| {
            (1..=key.len()).rev().find_map(|n| shown.get(&key[..n]).map(|&expanded| n == key.len() || !expanded)).unwrap_or(false)
        });
    }
}

fn by_key<K: Ord, D>(a: &TreeRow<K, D>, b: &TreeRow<K, D>) -> Ordering {
    a.key.cmp(&b.key)
}

/// Shows `plan` (from [`FlatTree::plan`]) through the list protocol; `tree` reaches the
/// service's tree.
pub fn apply<S, K: Ord + Clone, D: PartialEq>(
    ops: &mut impl ListOps<S>,
    plan: Plan<TreeRow<K, D>>,
    tree: fn(&mut S) -> &mut FlatTree<K, D>,
) {
    // `sorted::apply` takes a function to the row vector, which a tree accessor cannot become
    // without capturing; the steps run here the same way.
    match plan {
        Plan::Unchanged => {}
        Plan::Reset(new) => {
            let mut new = Some(new);
            super::run(ops, super::ListChange::Reset, |s| {
                if let Some(new) = new.take() {
                    tree(s).rows = new;
                }
            });
        }
        Plan::Edit(steps) => {
            for step in steps {
                match step {
                    sorted::Step::Remove { first, last } => {
                        super::run(ops, super::ListChange::Remove { first: first as u64, last: last as u64 }, |s| {
                            tree(s).rows.drain(first..=last);
                        });
                    }
                    sorted::Step::Insert { first, rows } => {
                        let last = (first + rows.len() - 1) as u64;
                        let mut rows = Some(rows);
                        super::run(ops, super::ListChange::Insert { first: first as u64, last }, |s| {
                            if let Some(rows) = rows.take() {
                                tree(s).rows.splice(first..first, rows);
                            }
                        });
                    }
                    sorted::Step::Change { first, rows } => {
                        let last = (first + rows.len() - 1) as u64;
                        let mut rows = Some(rows);
                        super::run(ops, super::ListChange::Changed { first: first as u64, last }, |s| {
                            if let Some(rows) = rows.take() {
                                let n = rows.len();
                                tree(s).rows.splice(first..first + n, rows);
                            }
                        });
                    }
                }
            }
        }
    }
    ops.mutate(&mut |s| tree(s).settle());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::StrictList;

    /// A tree of `(name, children)`; a row's data is its name.
    #[derive(Clone)]
    struct Node(&'static str, Vec<Node>);

    struct Owner {
        roots: Vec<Node>,
        tree: FlatTree<u32, &'static str>,
    }

    fn walk(nodes: &[Node], prefix: &[u32], tree: &FlatTree<u32, &'static str>, out: &mut Vec<TreeRow<u32, &'static str>>) {
        for (i, node) in nodes.iter().enumerate() {
            let key: Vec<u32> = prefix.iter().copied().chain([i as u32]).collect();
            let expandable = !node.1.is_empty();
            let expanded = expandable && tree.is_expanded(&key);
            // Children before their parent: `plan` puts the rows in key order.
            if expanded {
                walk(&node.1, &key, tree, out);
            }
            out.push(TreeRow { key, expandable, expanded, data: node.0 });
        }
    }

    fn update(list: &mut StrictList<Owner>) -> Vec<String> {
        let mut rows = Vec::new();
        walk(&list.svc.roots, &[], &list.svc.tree, &mut rows);
        let plan = list.svc.tree.plan(rows, false);
        list.log.clear();
        apply(list, plan, |o| &mut o.tree);
        std::mem::take(&mut list.log)
    }

    fn shown(list: &StrictList<Owner>) -> Vec<String> {
        list.svc.tree.rows().iter().map(|r| format!("{}{}", " ".repeat(r.depth()), r.data)).collect()
    }

    fn owner() -> StrictList<Owner> {
        let roots = vec![
            Node("a", vec![Node("a0", vec![Node("a00", vec![])]), Node("a1", vec![])]),
            Node("b", vec![]),
            Node("c", vec![Node("c0", vec![])]),
        ];
        StrictList::new(Owner { roots, tree: FlatTree::new() }, |o| o.tree.len() as u64)
    }

    #[test]
    fn expanding_inserts_the_children_and_collapsing_removes_them() {
        let mut list = owner();
        assert_eq!(update(&mut list), ["+0..2"]);
        assert!(list.svc.tree.toggle(0));
        assert!(list.svc.tree.is_dirty());
        // The expanded row itself changes (its `expanded` flag), its children appear.
        assert_eq!(update(&mut list), ["+1..2", "~0..0"]);
        assert!(list.svc.tree.toggle(1));
        assert_eq!(update(&mut list), ["+2..2", "~1..1"]);
        assert_eq!(shown(&list), ["a", " a0", "  a00", " a1", "b", "c"]);
        // Not expandable.
        assert!(!list.svc.tree.toggle(4));
        // Collapsing `a` hides `a0` but remembers its expansion.
        list.svc.tree.toggle(0);
        assert_eq!(update(&mut list), ["-1..3", "~0..0"]);
        list.svc.tree.toggle(0);
        update(&mut list);
        assert_eq!(shown(&list), ["a", " a0", "  a00", " a1", "b", "c"]);
        assert!(update(&mut list).is_empty());
    }

    #[test]
    fn the_expansion_of_rows_that_went_away_is_forgotten() {
        let mut list = owner();
        update(&mut list);
        list.svc.tree.toggle(2);
        update(&mut list);
        assert_eq!(shown(&list), ["a", "b", "c", " c0"]);
        // `c` goes, then comes back: collapsed.
        let c = list.svc.roots.pop().unwrap();
        assert_eq!(update(&mut list), ["-2..3"]);
        list.svc.roots.push(c);
        assert_eq!(update(&mut list), ["+2..2"]);
        assert_eq!(shown(&list), ["a", "b", "c"]);
    }

    #[test]
    fn expand_all_shows_everything_and_a_toggle_keeps_the_rest() {
        let mut list = owner();
        update(&mut list);
        list.svc.tree.expand_all();
        assert_eq!(update(&mut list), ["+1..3", "+6..6", "~0..0", "~5..5"]);
        assert_eq!(shown(&list), ["a", " a0", "  a00", " a1", "b", "c", " c0"]);
        // Collapsing one row leaves the others expanded.
        list.svc.tree.toggle(5);
        update(&mut list);
        assert_eq!(shown(&list), ["a", " a0", "  a00", " a1", "b", "c"]);
        list.svc.tree.collapse_all();
        update(&mut list);
        assert_eq!(shown(&list), ["a", "b", "c"]);
    }
}
