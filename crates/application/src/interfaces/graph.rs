//! `ros2studio:graph@1`: the ROS Graph of every connection (spec §10.1, §3.1).

use std::fmt;

use crate::broker::{EventData, Interface, Service};
use crate::interfaces::connection::ConnectionState;
use crate::model::{RobotId, SourceId};
use crate::port::{Endpoint, Qos};

/// The Graph as the Agents observe it: a snapshot plus deltas per connection, not
/// promised to be instantly consistent (spec §10).
///
/// - Every connection has its own Graph; entities carry their [`SourceId`] and the
///   robot's [`RobotId`] (spec §10.1: several robots are told apart).
/// - Nodes are identified by their full name; several nodes with one name are flagged
///   ([`NodeEntry::instances`]), not merged. Topics are identified by name and type: a
///   topic with two types is two entries.
/// - Relations Node ↔ Topic / Service / Action, and the QoS of every endpoint, for the
///   Graph view, the lists and the Monitor's QoS compatibility checks.
/// - While a connection is down its Graph is kept and marked ([`connected`](NodeEntry::connected)
///   is false); the next snapshot replaces it.
///
/// The service follows ConnectionService (`connection.graph_changed`,
/// `connection.state_changed`, `connection.removed`), which fetches the snapshot when a
/// session starts, follows the deltas from its cursor, and fetches again on
/// `RESYNC_REQUIRED`.
pub trait GraphService: Service {
    /// Increases with every change of anything this service reports; lists compare it
    /// once per frame instead of following events.
    fn revision(&self) -> u64;

    /// The connections with a Graph, in source order.
    fn sources(&self) -> Vec<GraphSource>;

    /// Every node of every connection, ordered by source and name.
    fn nodes(&self) -> Vec<NodeEntry>;

    /// Every topic (name + type) of every connection, ordered by source, name and type.
    fn topics(&self) -> Vec<TopicEntry>;

    /// Every ROS service of every connection, ordered by source and name.
    fn services(&self) -> Vec<ServiceEntry>;

    /// Every action of every connection, ordered by source and name.
    fn actions(&self) -> Vec<ServiceEntry>;

    /// What a node publishes, subscribes, serves and calls.
    fn node(&self, key: &NodeKey) -> Option<NodeDetail>;

    /// A topic's publishers and subscribers with their QoS.
    fn topic(&self, key: &TopicKey) -> Option<TopicDetail>;
}

impl Interface for dyn GraphService {
    const NAME: &'static str = "ros2studio:graph";
    const MAJOR: u32 = 1;
}

/// One connection's Graph.
#[derive(Clone, PartialEq, Debug)]
pub struct GraphSource {
    pub source: SourceId,
    pub robot: RobotId,
    pub state: ConnectionState,
    /// The cursor of the Graph shown.
    pub cursor: u64,
    pub nodes: usize,
    pub topics: usize,
}

/// A node: its full name on one connection.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeKey {
    pub source: SourceId,
    pub name: String,
}

/// A topic: name and type on one connection.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct TopicKey {
    pub source: SourceId,
    pub name: String,
    pub type_name: String,
}

/// A ROS service or action: its name on one connection.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ServiceKey {
    pub source: SourceId,
    pub name: String,
}

impl fmt::Display for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.source, self.name)
    }
}

impl fmt::Display for TopicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} [{}]", self.source, self.name, self.type_name)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NodeEntry {
    pub key: NodeKey,
    pub robot: RobotId,
    /// Nodes sharing the name; more than 1 is a conflict (spec §10.1).
    pub instances: u32,
    /// Topics (name + type) it publishes / subscribes.
    pub publishes: u32,
    pub subscribes: u32,
    /// Services and actions it serves / is a client of.
    pub serves: u32,
    pub calls: u32,
    /// The connection has a session; `false` shows the last Graph seen.
    pub connected: bool,
}

impl NodeEntry {
    pub fn conflict(&self) -> bool {
        self.instances > 1
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TopicEntry {
    pub key: TopicKey,
    pub robot: RobotId,
    pub publishers: u32,
    pub subscribers: u32,
    /// The topic name has more than one type.
    pub type_conflict: bool,
    pub connected: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ServiceKind {
    Service,
    Action,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ServiceEntry {
    pub key: ServiceKey,
    pub kind: ServiceKind,
    pub robot: RobotId,
    pub types: Vec<String>,
    /// Node names.
    pub servers: Vec<String>,
    pub clients: Vec<String>,
    pub connected: bool,
}

/// A node with its relations (spec §10.1). Lists are sorted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NodeDetail {
    pub entry: NodeEntry,
    pub publishes: Vec<TopicKey>,
    pub subscribes: Vec<TopicKey>,
    pub service_servers: Vec<ServiceKey>,
    pub service_clients: Vec<ServiceKey>,
    pub action_servers: Vec<ServiceKey>,
    pub action_clients: Vec<ServiceKey>,
}

/// A topic with its endpoints, of this type only.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TopicDetail {
    pub entry: TopicEntry,
    pub publishers: Vec<Endpoint>,
    pub subscribers: Vec<Endpoint>,
}

impl TopicDetail {
    /// The QoS of every endpoint that reported one: `(node, is_publisher, qos)`.
    pub fn qos(&self) -> impl Iterator<Item = (&str, bool, &Qos)> {
        let publishers = self.publishers.iter().filter_map(|e| e.qos.as_ref().map(|q| (e.node.as_str(), true, q)));
        publishers.chain(self.subscribers.iter().filter_map(|e| e.qos.as_ref().map(|q| (e.node.as_str(), false, q))))
    }
}

/// `graph.updated`: the Graph of `source` changed (a snapshot, deltas, the connection
/// state, or the connection went away).
#[derive(Clone, PartialEq, Debug)]
pub struct GraphUpdated {
    pub source: SourceId,
    pub revision: u64,
}

impl EventData for GraphUpdated {
    fn name(&self) -> &str {
        "graph.updated"
    }
}
