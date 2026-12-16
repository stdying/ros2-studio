//! `GraphPanelService` (spec §11.3 Graph, §10.1): the relations Node ↔ Topic / Service /
//! Action as a tree list (V1: a list, not a drawing).
//!
//! Four views, each with its own roots:
//!
//! | View | Root rows | Groups below a root | Rows in a group |
//! | --- | --- | --- | --- |
//! | Nodes | nodes | Publishes, Subscribes, Service servers / clients, Action servers / clients | topics (with type), services, actions |
//! | Topics | topics (name + type) | Publishers, Subscribers | nodes (with QoS) |
//! | Services, Actions | services / actions | Servers, Clients | nodes |
//!
//! Empty groups are left out. Rows of a connection that is down stay, marked
//! `connected: false` (GraphService keeps its last Graph).

use std::fmt::Write;

use crate::broker::ServiceRef;
use crate::interfaces::graph::{GraphService, NodeKey, ServiceEntry, TopicKey};
use crate::list::tree::{self, FlatTree, TreeRow};
use crate::list::ListOps;
use crate::model::{RobotId, SourceId};
use crate::port::{Durability, Qos, Reliability};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum GraphView {
    #[default]
    Nodes,
    Topics,
    Services,
    Actions,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum GraphRowKind {
    Node,
    Topic,
    Service,
    Action,
    /// A relation group (`Publishes`, `Servers`, ...).
    Group,
}

/// One part of a row's key: siblings are ordered by `rank` (groups), then `name`, then
/// `extra` (what tells apart equal names: the connection, the type).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct GraphKey {
    rank: u8,
    name: String,
    extra: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct GraphRow {
    pub kind: GraphRowKind,
    /// The entity's name, or the group's.
    pub label: String,
    /// The topic type, a node's relation counts, the QoS of an endpoint, a group's size.
    pub detail: String,
    pub source: SourceId,
    pub robot: RobotId,
    /// For topic rows: the type.
    pub type_name: String,
    /// The connection has a session.
    pub connected: bool,
    /// Several nodes share the name, or the topic name has several types.
    pub conflict: bool,
}

/// The Graph Panel's logic; it belongs to its view and reaches GraphService through a
/// [`ServiceRef`]. Once per frame [`tick`](Self::tick) rebuilds the visible rows if the Graph,
/// the view, the filter or the expansion changed, and shows the difference in one go.
pub struct GraphPanelService {
    graph: ServiceRef<dyn GraphService>,
    view: GraphView,
    text: String,
    source: Option<SourceId>,
    tree: FlatTree<GraphKey, GraphRow>,
    /// The Graph revision the rows show; `None` forces a rebuild.
    shown: Option<u64>,
    /// The next update replaces every row (another view).
    reset: bool,
}

impl GraphPanelService {
    pub fn new(graph: ServiceRef<dyn GraphService>) -> GraphPanelService {
        GraphPanelService {
            graph,
            view: GraphView::default(),
            text: String::new(),
            source: None,
            tree: FlatTree::new(),
            shown: None,
            reset: false,
        }
    }

    pub fn view(&self) -> GraphView {
        self.view
    }

    /// Shows other roots from the next tick on (collapsed).
    pub fn set_view(&mut self, view: GraphView) {
        if self.view != view {
            self.view = view;
            self.tree.collapse_all();
            self.shown = None;
            self.reset = true;
        }
    }

    /// Only roots whose name (topics: or type) contains `text`, ignoring case.
    pub fn set_filter(&mut self, text: &str) {
        if self.text != text {
            text.clone_into(&mut self.text);
            self.shown = None;
            // Roots the filter hides keep their expansion for when they show again.
            self.tree.keep_hidden_once();
        }
    }

    /// Only this connection's rows; `None`: every connection.
    pub fn set_source(&mut self, source: Option<SourceId>) {
        if self.source != source {
            self.source = source;
            self.shown = None;
            self.tree.keep_hidden_once();
        }
    }

    pub fn rows(&self) -> &[TreeRow<GraphKey, GraphRow>] {
        self.tree.rows()
    }

    pub fn len(&self) -> usize {
        self.tree.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<&TreeRow<GraphKey, GraphRow>> {
        self.tree.row(index)
    }

    pub fn toggle(&mut self, index: usize) -> bool {
        self.tree.toggle(index)
    }

    pub fn expand_all(&mut self) {
        self.tree.expand_all();
    }

    pub fn collapse_all(&mut self) {
        self.tree.collapse_all();
    }

    /// Once per frame: shows what changed in one go.
    pub fn tick(ops: &mut impl ListOps<GraphPanelService>) {
        let Some((rows, revision)) = ops.service().build() else { return };
        let s = ops.service();
        let plan = s.tree.plan(rows, s.reset);
        tree::apply(ops, plan, |s| &mut s.tree);
        ops.mutate(&mut |s| {
            s.shown = Some(revision);
            s.reset = false;
        });
    }

    /// The visible rows and the revision they show, if anything changed (and GraphService
    /// is there).
    fn build(&self) -> Option<(Vec<TreeRow<GraphKey, GraphRow>>, u64)> {
        self.graph
            .call(|graph, _| {
                let revision = graph.revision();
                if self.shown == Some(revision) && !self.tree.is_dirty() {
                    return None;
                }
                let mut out = Rows { tree: &self.tree, rows: Vec::new() };
                let needle = self.text.to_lowercase();
                let keep = |source: &SourceId, names: &[&str]| {
                    self.source.as_ref().is_none_or(|s| s == source)
                        && (needle.is_empty() || names.iter().any(|n| n.to_lowercase().contains(&needle)))
                };
                match self.view {
                    GraphView::Nodes => {
                        for node in graph.nodes().into_iter().filter(|n| keep(&n.key.source, &[&n.key.name])) {
                            let key = vec![part(0, &node.key.name, node.key.source.as_str())];
                            let detail =
                                format!("{} pub · {} sub · {} srv · {} cli", node.publishes, node.subscribes, node.serves, node.calls);
                            let row = GraphRow {
                                kind: GraphRowKind::Node,
                                label: node.key.name.clone(),
                                detail,
                                source: node.key.source.clone(),
                                robot: node.robot.clone(),
                                type_name: String::new(),
                                connected: node.connected,
                                conflict: node.conflict(),
                            };
                            let has_children = node.publishes + node.subscribes + node.serves + node.calls > 0;
                            if out.add(key.clone(), has_children, row.clone()) {
                                node_groups(graph, &node.key, &key, &row, &mut out);
                            }
                        }
                    }
                    GraphView::Topics => {
                        for topic in graph.topics().into_iter().filter(|t| keep(&t.key.source, &[&t.key.name, &t.key.type_name])) {
                            let extra = format!("{}\n{}", topic.key.type_name, topic.key.source);
                            let key = vec![part(0, &topic.key.name, &extra)];
                            let row = GraphRow {
                                kind: GraphRowKind::Topic,
                                label: topic.key.name.clone(),
                                detail: topic.key.type_name.clone(),
                                source: topic.key.source.clone(),
                                robot: topic.robot.clone(),
                                type_name: topic.key.type_name.clone(),
                                connected: topic.connected,
                                conflict: topic.type_conflict,
                            };
                            if out.add(key.clone(), topic.publishers + topic.subscribers > 0, row.clone()) {
                                topic_groups(graph, &topic.key, &key, &row, &mut out);
                            }
                        }
                    }
                    GraphView::Services | GraphView::Actions => {
                        let (entries, kind) = match self.view {
                            GraphView::Services => (graph.services(), GraphRowKind::Service),
                            _ => (graph.actions(), GraphRowKind::Action),
                        };
                        for entry in entries.into_iter().filter(|e| keep(&e.key.source, &[&e.key.name])) {
                            server_rows(&entry, kind, &mut out);
                        }
                    }
                }
                Some((out.rows, revision))
            })
            .ok()
            .flatten()
    }
}

fn part(rank: u8, name: &str, extra: &str) -> GraphKey {
    GraphKey { rank, name: name.to_owned(), extra: extra.to_owned() }
}

fn child(key: &[GraphKey], part: GraphKey) -> Vec<GraphKey> {
    let mut child = key.to_vec();
    child.push(part);
    child
}

/// Visible rows being built.
struct Rows<'a> {
    tree: &'a FlatTree<GraphKey, GraphRow>,
    rows: Vec<TreeRow<GraphKey, GraphRow>>,
}

impl Rows<'_> {
    /// Adds a row; `true` if its children are to be added (expandable and expanded).
    fn add(&mut self, key: Vec<GraphKey>, expandable: bool, data: GraphRow) -> bool {
        let expanded = expandable && self.tree.is_expanded(&key);
        self.rows.push(TreeRow { key, expandable, expanded, data });
        expanded
    }

    /// A group of `items` under `parent` (left out when empty); each item is `(kind, label,
    /// detail, type, key extra)`.
    fn group(
        &mut self,
        parent: &[GraphKey],
        root: &GraphRow,
        rank: u8,
        label: &str,
        items: Vec<(GraphRowKind, String, String, String, String)>,
    ) {
        if items.is_empty() {
            return;
        }
        let key = child(parent, part(rank, label, ""));
        let group = GraphRow {
            kind: GraphRowKind::Group,
            label: label.to_owned(),
            detail: items.len().to_string(),
            type_name: String::new(),
            conflict: false,
            ..root.clone()
        };
        if !self.add(key.clone(), true, group) {
            return;
        }
        for (kind, label, detail, type_name, extra) in items {
            let row = GraphRow { kind, label: label.clone(), detail, type_name, conflict: false, ..root.clone() };
            self.add(child(&key, part(0, &label, &extra)), false, row);
        }
    }
}

fn node_groups(graph: &dyn GraphService, node: &NodeKey, key: &[GraphKey], root: &GraphRow, out: &mut Rows<'_>) {
    let Some(detail) = graph.node(node) else { return };
    let topics = |keys: &[TopicKey]| {
        keys.iter().map(|t| (GraphRowKind::Topic, t.name.clone(), t.type_name.clone(), t.type_name.clone(), t.type_name.clone())).collect()
    };
    let services = |kind: GraphRowKind, keys: &[crate::interfaces::graph::ServiceKey]| {
        keys.iter().map(|s| (kind, s.name.clone(), String::new(), String::new(), String::new())).collect()
    };
    out.group(key, root, 1, "Publishes", topics(&detail.publishes));
    out.group(key, root, 2, "Subscribes", topics(&detail.subscribes));
    out.group(key, root, 3, "Service servers", services(GraphRowKind::Service, &detail.service_servers));
    out.group(key, root, 4, "Service clients", services(GraphRowKind::Service, &detail.service_clients));
    out.group(key, root, 5, "Action servers", services(GraphRowKind::Action, &detail.action_servers));
    out.group(key, root, 6, "Action clients", services(GraphRowKind::Action, &detail.action_clients));
}

fn topic_groups(graph: &dyn GraphService, topic: &TopicKey, key: &[GraphKey], root: &GraphRow, out: &mut Rows<'_>) {
    let Some(detail) = graph.topic(topic) else { return };
    let nodes = |endpoints: &[crate::port::Endpoint]| {
        // One node may have several endpoints: the position tells them apart.
        endpoints
            .iter()
            .enumerate()
            .map(|(i, e)| {
                (GraphRowKind::Node, e.node.clone(), e.qos.as_ref().map(qos_text).unwrap_or_default(), String::new(), format!("{i:06}"))
            })
            .collect()
    };
    out.group(key, root, 1, "Publishers", nodes(&detail.publishers));
    out.group(key, root, 2, "Subscribers", nodes(&detail.subscribers));
}

fn server_rows(entry: &ServiceEntry, kind: GraphRowKind, out: &mut Rows<'_>) {
    let key = vec![part(0, &entry.key.name, entry.key.source.as_str())];
    let row = GraphRow {
        kind,
        label: entry.key.name.clone(),
        detail: entry.types.join(", "),
        source: entry.key.source.clone(),
        robot: entry.robot.clone(),
        type_name: entry.types.first().cloned().unwrap_or_default(),
        connected: entry.connected,
        conflict: entry.types.len() > 1,
    };
    if !out.add(key.clone(), !entry.servers.is_empty() || !entry.clients.is_empty(), row.clone()) {
        return;
    }
    let nodes = |names: &[String]| {
        names.iter().enumerate().map(|(i, n)| (GraphRowKind::Node, n.clone(), String::new(), String::new(), format!("{i:06}"))).collect()
    };
    out.group(&key, &row, 1, "Servers", nodes(&entry.servers));
    out.group(&key, &row, 2, "Clients", nodes(&entry.clients));
}

/// `reliable, transient local, depth 10`: what QoS compatibility depends on.
fn qos_text(qos: &Qos) -> String {
    let mut text = String::new();
    match qos.reliability {
        Some(Reliability::Reliable) => text.push_str("reliable"),
        Some(Reliability::BestEffort) => text.push_str("best effort"),
        None => {}
    }
    if let Some(durability) = qos.durability {
        if !text.is_empty() {
            text.push_str(", ");
        }
        text.push_str(match durability {
            Durability::Volatile => "volatile",
            Durability::TransientLocal => "transient local",
        });
    }
    if qos.depth > 0 {
        let _ = write!(text, "{}depth {}", if text.is_empty() { "" } else { ", " }, qos.depth);
    }
    text
}
