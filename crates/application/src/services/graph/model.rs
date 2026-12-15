//! One connection's Graph as GraphService reports it: built from a snapshot, with the
//! relations Node ↔ Topic / Service / Action computed once per change.

use std::collections::{BTreeMap, BTreeSet};

use crate::interfaces::connection::ConnectionState;
use crate::interfaces::graph::{
    GraphSource, NodeDetail, NodeEntry, NodeKey, ServiceEntry, ServiceKey, ServiceKind, TopicDetail, TopicEntry, TopicKey,
};
use crate::model::{RobotId, SourceId};
use crate::port::{Endpoint, GraphSnapshot};

#[derive(Clone, PartialEq, Debug)]
pub(super) struct SourceGraph {
    pub(super) robot: RobotId,
    pub(super) state: ConnectionState,
    cursor: u64,
    /// Node name → instances.
    nodes: BTreeMap<String, u32>,
    /// `(name, type)` → endpoints of that type.
    topics: BTreeMap<(String, String), Topic>,
    services: BTreeMap<String, Server>,
    actions: BTreeMap<String, Server>,
    /// Node name → relations; also for nodes only endpoints mention.
    relations: BTreeMap<String, Relations>,
}

#[derive(Clone, PartialEq, Debug, Default)]
struct Topic {
    publishers: Vec<Endpoint>,
    subscribers: Vec<Endpoint>,
    type_conflict: bool,
}

#[derive(Clone, PartialEq, Debug)]
struct Server {
    types: Vec<String>,
    servers: Vec<String>,
    clients: Vec<String>,
}

#[derive(Clone, PartialEq, Debug, Default)]
struct Relations {
    publishes: BTreeSet<(String, String)>,
    subscribes: BTreeSet<(String, String)>,
    service_servers: BTreeSet<String>,
    service_clients: BTreeSet<String>,
    action_servers: BTreeSet<String>,
    action_clients: BTreeSet<String>,
}

impl SourceGraph {
    pub(super) fn build(robot: RobotId, state: ConnectionState, snapshot: &GraphSnapshot) -> SourceGraph {
        let mut graph = SourceGraph {
            robot,
            state,
            cursor: snapshot.cursor,
            nodes: BTreeMap::new(),
            topics: BTreeMap::new(),
            services: BTreeMap::new(),
            actions: BTreeMap::new(),
            relations: BTreeMap::new(),
        };
        for node in &snapshot.nodes {
            // A name listed twice by the Agent counts its instances once per listing.
            *graph.nodes.entry(node.name.clone()).or_default() += node.instances.max(1);
        }
        for topic in &snapshot.topics {
            // Name + type identifies a topic; endpoints without a type belong to every type.
            let mut types: BTreeSet<&str> = topic.types.iter().map(String::as_str).collect();
            types.extend(topic.publishers.iter().chain(&topic.subscribers).map(|e| e.type_name.as_str()).filter(|t| !t.is_empty()));
            if types.is_empty() {
                types.insert("");
            }
            let type_conflict = types.len() > 1;
            for type_name in types {
                let of_type = |endpoints: &[Endpoint]| -> Vec<Endpoint> {
                    endpoints.iter().filter(|e| e.type_name.is_empty() || e.type_name == type_name).cloned().collect()
                };
                let key = (topic.name.clone(), type_name.to_owned());
                for e in topic.publishers.iter().filter(|e| e.type_name.is_empty() || e.type_name == type_name) {
                    graph.relate(&e.node).publishes.insert(key.clone());
                }
                for e in topic.subscribers.iter().filter(|e| e.type_name.is_empty() || e.type_name == type_name) {
                    graph.relate(&e.node).subscribes.insert(key.clone());
                }
                let entry = Topic { publishers: of_type(&topic.publishers), subscribers: of_type(&topic.subscribers), type_conflict };
                graph.topics.insert(key, entry);
            }
        }
        for service in &snapshot.services {
            for node in &service.servers {
                graph.relate(node).service_servers.insert(service.name.clone());
            }
            for node in &service.clients {
                graph.relate(node).service_clients.insert(service.name.clone());
            }
            let server = Server { types: service.types.clone(), servers: service.servers.clone(), clients: service.clients.clone() };
            graph.services.insert(service.name.clone(), server);
        }
        for action in &snapshot.actions {
            for node in &action.servers {
                graph.relate(node).action_servers.insert(action.name.clone());
            }
            for node in &action.clients {
                graph.relate(node).action_clients.insert(action.name.clone());
            }
            let server = Server { types: action.types.clone(), servers: action.servers.clone(), clients: action.clients.clone() };
            graph.actions.insert(action.name.clone(), server);
        }
        graph.relations.remove("");
        graph
    }

    fn relate(&mut self, node: &str) -> &mut Relations {
        self.relations.entry(node.to_owned()).or_default()
    }

    fn connected(&self) -> bool {
        self.state.has_session()
    }

    pub(super) fn info(&self, source: &SourceId) -> GraphSource {
        GraphSource {
            source: source.clone(),
            robot: self.robot.clone(),
            state: self.state,
            cursor: self.cursor,
            nodes: self.nodes.len(),
            topics: self.topics.len(),
        }
    }

    fn node_entry(&self, source: &SourceId, name: &str, instances: u32) -> NodeEntry {
        let relations = self.relations.get(name);
        let count = |f: fn(&Relations) -> usize| relations.map_or(0, |r| u32::try_from(f(r)).unwrap_or(u32::MAX));
        NodeEntry {
            key: NodeKey { source: source.clone(), name: name.to_owned() },
            robot: self.robot.clone(),
            instances,
            publishes: count(|r| r.publishes.len()),
            subscribes: count(|r| r.subscribes.len()),
            serves: count(|r| r.service_servers.len() + r.action_servers.len()),
            calls: count(|r| r.service_clients.len() + r.action_clients.len()),
            connected: self.connected(),
        }
    }

    pub(super) fn nodes<'a>(&'a self, source: &'a SourceId) -> impl Iterator<Item = NodeEntry> + 'a {
        self.nodes.iter().map(move |(name, &instances)| self.node_entry(source, name, instances))
    }

    fn topic_entry(&self, source: &SourceId, (name, type_name): &(String, String), topic: &Topic) -> TopicEntry {
        TopicEntry {
            key: TopicKey { source: source.clone(), name: name.clone(), type_name: type_name.clone() },
            robot: self.robot.clone(),
            publishers: u32::try_from(topic.publishers.len()).unwrap_or(u32::MAX),
            subscribers: u32::try_from(topic.subscribers.len()).unwrap_or(u32::MAX),
            type_conflict: topic.type_conflict,
            connected: self.connected(),
        }
    }

    pub(super) fn topics<'a>(&'a self, source: &'a SourceId) -> impl Iterator<Item = TopicEntry> + 'a {
        self.topics.iter().map(move |(key, topic)| self.topic_entry(source, key, topic))
    }

    pub(super) fn servers<'a>(&'a self, source: &'a SourceId, kind: ServiceKind) -> impl Iterator<Item = ServiceEntry> + 'a {
        let servers = match kind {
            ServiceKind::Service => &self.services,
            ServiceKind::Action => &self.actions,
        };
        servers.iter().map(move |(name, s)| ServiceEntry {
            key: ServiceKey { source: source.clone(), name: name.clone() },
            kind,
            robot: self.robot.clone(),
            types: s.types.clone(),
            servers: s.servers.clone(),
            clients: s.clients.clone(),
            connected: self.connected(),
        })
    }

    pub(super) fn node(&self, key: &NodeKey) -> Option<NodeDetail> {
        let instances = *self.nodes.get(&key.name)?;
        let relations = self.relations.get(&key.name).cloned().unwrap_or_default();
        let topics = |set: BTreeSet<(String, String)>| {
            set.into_iter().map(|(name, type_name)| TopicKey { source: key.source.clone(), name, type_name }).collect()
        };
        let services = |set: BTreeSet<String>| set.into_iter().map(|name| ServiceKey { source: key.source.clone(), name }).collect();
        Some(NodeDetail {
            entry: self.node_entry(&key.source, &key.name, instances),
            publishes: topics(relations.publishes),
            subscribes: topics(relations.subscribes),
            service_servers: services(relations.service_servers),
            service_clients: services(relations.service_clients),
            action_servers: services(relations.action_servers),
            action_clients: services(relations.action_clients),
        })
    }

    pub(super) fn topic(&self, key: &TopicKey) -> Option<TopicDetail> {
        let id = (key.name.clone(), key.type_name.clone());
        let topic = self.topics.get(&id)?;
        Some(TopicDetail {
            entry: self.topic_entry(&key.source, &id, topic),
            publishers: topic.publishers.clone(),
            subscribers: topic.subscribers.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::{GraphAction, GraphNode, GraphRosService, GraphTopic, Qos, Reliability};

    fn endpoint(node: &str, type_name: &str) -> Endpoint {
        Endpoint { node: node.into(), type_name: type_name.into(), qos: None, gid: Vec::new() }
    }

    fn snapshot() -> GraphSnapshot {
        let qos = Qos { reliability: Some(Reliability::BestEffort), depth: 5, ..Qos::default() };
        GraphSnapshot {
            cursor: 7,
            nodes: vec![
                GraphNode { name: "/talker".into(), instances: 1 },
                GraphNode { name: "/twin".into(), instances: 2 },
                GraphNode { name: "/listener".into(), instances: 1 },
            ],
            topics: vec![
                GraphTopic {
                    name: "/chatter".into(),
                    types: vec!["std_msgs/msg/String".into()],
                    publishers: vec![Endpoint { qos: Some(qos), ..endpoint("/talker", "std_msgs/msg/String") }],
                    subscribers: vec![endpoint("/listener", "std_msgs/msg/String"), endpoint("/ghost", "std_msgs/msg/String")],
                },
                // Two types on one name: two topics, endpoints split by type.
                GraphTopic {
                    name: "/mixed".into(),
                    types: vec!["a/msg/A".into(), "b/msg/B".into()],
                    publishers: vec![endpoint("/talker", "a/msg/A"), endpoint("/twin", "b/msg/B")],
                    subscribers: vec![endpoint("", "")],
                },
            ],
            services: vec![GraphRosService {
                name: "/talker/get".into(),
                types: vec!["x/srv/Get".into()],
                servers: vec!["/talker".into()],
                clients: vec!["/listener".into()],
            }],
            actions: vec![GraphAction {
                name: "/move".into(),
                types: vec!["x/action/Move".into()],
                servers: vec!["/twin".into()],
                clients: vec!["/talker".into()],
            }],
        }
    }

    #[test]
    fn entities_relations_and_qos() {
        let source = SourceId::new("agent:r1");
        let graph = SourceGraph::build(RobotId::new("r1"), ConnectionState::Live, &snapshot());
        let nodes: Vec<NodeEntry> = graph.nodes(&source).collect();
        let names: Vec<(&str, u32, u32, u32, u32, u32)> =
            nodes.iter().map(|n| (n.key.name.as_str(), n.instances, n.publishes, n.subscribes, n.serves, n.calls)).collect();
        assert_eq!(names, [("/listener", 1, 0, 1, 0, 1), ("/talker", 1, 2, 0, 1, 1), ("/twin", 2, 1, 0, 1, 0)]);
        assert!(nodes[2].conflict() && !nodes[1].conflict());
        assert!(nodes.iter().all(|n| n.connected && n.robot.as_str() == "r1"));

        let topics: Vec<(String, String, u32, u32, bool)> =
            graph.topics(&source).map(|t| (t.key.name, t.key.type_name, t.publishers, t.subscribers, t.type_conflict)).collect();
        assert_eq!(
            topics,
            [
                ("/chatter".into(), "std_msgs/msg/String".into(), 1, 2, false),
                ("/mixed".into(), "a/msg/A".into(), 1, 1, true),
                ("/mixed".into(), "b/msg/B".into(), 1, 1, true),
            ]
        );

        let talker = graph.node(&NodeKey { source: source.clone(), name: "/talker".into() }).unwrap();
        let topic_names: Vec<&str> = talker.publishes.iter().map(|t| t.type_name.as_str()).collect();
        assert_eq!(topic_names, ["std_msgs/msg/String", "a/msg/A"]);
        assert_eq!(talker.service_servers[0].name, "/talker/get");
        assert_eq!(talker.action_clients[0].name, "/move");
        assert!(graph.node(&NodeKey { source: source.clone(), name: "/ghost".into() }).is_none());

        let key = TopicKey { source: source.clone(), name: "/chatter".into(), type_name: "std_msgs/msg/String".into() };
        let chatter = graph.topic(&key).unwrap();
        let qos: Vec<(&str, bool, u32)> = chatter.qos().map(|(node, publisher, q)| (node, publisher, q.depth)).collect();
        assert_eq!(qos, [("/talker", true, 5)]);
        let services: Vec<ServiceEntry> = graph.servers(&source, ServiceKind::Action).collect();
        assert_eq!((services[0].key.name.as_str(), services[0].servers.as_slice()), ("/move", ["/twin".to_owned()].as_slice()));

        // Disconnected: kept, marked.
        let stale = SourceGraph::build(RobotId::new("r1"), ConnectionState::Reconnecting, &snapshot());
        assert!(stale.nodes(&source).all(|n| !n.connected));
        assert_eq!(stale.info(&source).nodes, 3);
    }
}
