//! Keeping a Graph snapshot up to date with deltas. Minimal until GraphService (P3-02).

use crate::port::{GraphDelta, GraphSnapshot};

/// Applies `delta` (changed entities replace, removed ones go).
pub(super) fn apply(graph: &mut GraphSnapshot, delta: GraphDelta) {
    fn update<T>(items: &mut Vec<T>, changed: Vec<T>, removed: &[String], name: impl Fn(&T) -> &str) {
        items.retain(|item| !removed.iter().any(|r| r == name(item)));
        for item in changed {
            match items.iter_mut().find(|i| name(i) == name(&item)) {
                Some(slot) => *slot = item,
                None => items.push(item),
            }
        }
    }
    graph.cursor = delta.cursor;
    update(&mut graph.nodes, delta.nodes_changed, &delta.nodes_removed, |n| &n.name);
    update(&mut graph.topics, delta.topics_changed, &delta.topics_removed, |t| &t.name);
    update(&mut graph.services, delta.services_changed, &delta.services_removed, |s| &s.name);
    update(&mut graph.actions, delta.actions_changed, &delta.actions_removed, |a| &a.name);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::GraphNode;

    #[test]
    fn deltas_replace_and_remove() {
        let node = |name: &str, instances| GraphNode { name: name.into(), instances };
        let mut graph = GraphSnapshot { cursor: 1, nodes: vec![node("/a", 1), node("/b", 1)], ..GraphSnapshot::default() };
        apply(
            &mut graph,
            GraphDelta {
                cursor: 2,
                nodes_changed: vec![node("/b", 2), node("/c", 1)],
                nodes_removed: vec!["/a".into()],
                ..GraphDelta::default()
            },
        );
        assert_eq!(graph.cursor, 2);
        assert_eq!(graph.nodes, [node("/b", 2), node("/c", 1)]);
    }
}
