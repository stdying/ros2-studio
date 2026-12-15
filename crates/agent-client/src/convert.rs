//! Protocol DTOs ↔ Port types (spec §4.3-3: DTOs stay inside this crate).
//!
//! Replies are checked as far as the Port types need: a reply the Port cannot express
//! (no protocol version, a zero heartbeat interval) is [`LinkError::Protocol`].

use std::time::Duration;

use bytes::Bytes;
use prost::Message;
use ros2studio_application::model::RobotId;
use ros2studio_application::port::{
    Access, AgentLimits, DefinitionEncoding, Durability, Endpoint, GraphAction, GraphDelta, GraphNode, GraphRosService, GraphSnapshot,
    GraphTopic, History, LinkError, Liveliness, MessageBatch, Permissions, ProtocolVersion, Qos, RawMessage, Reliability, SubscribeRequest,
    SubscriptionEvent, TransformSpec, TypeDefinition, Welcome,
};
use ros2studio_domain::cdr::retain;

use crate::proto;

pub(crate) fn protocol_version(v: ProtocolVersion) -> proto::ProtocolVersion {
    proto::ProtocolVersion { major: v.major, minor: v.minor }
}

pub(crate) fn welcome(w: proto::Welcome) -> Result<Welcome, LinkError> {
    let version = w.protocol_version.ok_or(LinkError::Protocol)?;
    if w.session_id.is_empty() || w.robot_id.is_empty() || w.heartbeat_interval_ms == 0 {
        return Err(LinkError::Protocol);
    }
    let permissions = w.permissions.unwrap_or_default();
    let access = match permissions.access() {
        proto::Access::ReadWrite => Access::ReadWrite,
        // Unspecified: the least access.
        proto::Access::Read | proto::Access::Unspecified => Access::Read,
    };
    let limits = w.limits.unwrap_or_default();
    Ok(Welcome {
        session_id: w.session_id,
        agent_version: w.agent_version,
        protocol_version: ProtocolVersion { major: version.major, minor: version.minor },
        ros_distro: w.ros_distro,
        rmw: w.rmw,
        domain_id: w.domain_id,
        robot_id: RobotId::new(w.robot_id),
        capabilities: w.capabilities,
        permissions: Permissions { access, record: permissions.record },
        heartbeat_interval: Duration::from_millis(u64::from(w.heartbeat_interval_ms)),
        limits: AgentLimits {
            max_subscriptions: (limits.max_subscriptions > 0).then_some(limits.max_subscriptions),
            max_message_bytes: (limits.max_message_bytes > 0).then_some(limits.max_message_bytes),
            max_rate_hz: positive(limits.max_rate_hz),
            max_publish_rate_hz: positive(limits.max_publish_rate_hz),
        },
    })
}

fn positive(value: f64) -> Option<f64> {
    (value.is_finite() && value > 0.0).then_some(value)
}

fn qos_from(q: proto::Qos) -> Qos {
    use proto::qos;
    Qos {
        reliability: match q.reliability() {
            qos::Reliability::Reliable => Some(Reliability::Reliable),
            qos::Reliability::BestEffort => Some(Reliability::BestEffort),
            qos::Reliability::Unspecified => None,
        },
        durability: match q.durability() {
            qos::Durability::Volatile => Some(Durability::Volatile),
            qos::Durability::TransientLocal => Some(Durability::TransientLocal),
            qos::Durability::Unspecified => None,
        },
        history: match q.history() {
            qos::History::KeepLast => Some(History::KeepLast),
            qos::History::KeepAll => Some(History::KeepAll),
            qos::History::Unspecified => None,
        },
        depth: q.depth,
        deadline_ns: q.deadline_ns,
        lifespan_ns: q.lifespan_ns,
        liveliness: match q.liveliness() {
            qos::Liveliness::Automatic => Some(Liveliness::Automatic),
            qos::Liveliness::ManualByTopic => Some(Liveliness::ManualByTopic),
            qos::Liveliness::Unspecified => None,
        },
        liveliness_lease_duration_ns: q.liveliness_lease_duration_ns,
    }
}

fn qos_to(q: &Qos) -> proto::Qos {
    use proto::qos;
    let mut out = proto::Qos {
        depth: q.depth,
        deadline_ns: q.deadline_ns,
        lifespan_ns: q.lifespan_ns,
        liveliness_lease_duration_ns: q.liveliness_lease_duration_ns,
        ..proto::Qos::default()
    };
    out.set_reliability(match q.reliability {
        Some(Reliability::Reliable) => qos::Reliability::Reliable,
        Some(Reliability::BestEffort) => qos::Reliability::BestEffort,
        None => qos::Reliability::Unspecified,
    });
    out.set_durability(match q.durability {
        Some(Durability::Volatile) => qos::Durability::Volatile,
        Some(Durability::TransientLocal) => qos::Durability::TransientLocal,
        None => qos::Durability::Unspecified,
    });
    out.set_history(match q.history {
        Some(History::KeepLast) => qos::History::KeepLast,
        Some(History::KeepAll) => qos::History::KeepAll,
        None => qos::History::Unspecified,
    });
    out.set_liveliness(match q.liveliness {
        Some(Liveliness::Automatic) => qos::Liveliness::Automatic,
        Some(Liveliness::ManualByTopic) => qos::Liveliness::ManualByTopic,
        None => qos::Liveliness::Unspecified,
    });
    out
}

fn node(n: proto::Node) -> GraphNode {
    GraphNode { name: n.name, instances: n.instances }
}

fn endpoint(e: proto::Endpoint) -> Endpoint {
    Endpoint { node: e.node, type_name: e.r#type, qos: e.qos.map(qos_from), gid: e.gid }
}

fn topic(t: proto::Topic) -> GraphTopic {
    GraphTopic {
        name: t.name,
        types: t.types,
        publishers: t.publishers.into_iter().map(endpoint).collect(),
        subscribers: t.subscribers.into_iter().map(endpoint).collect(),
    }
}

fn service(s: proto::Service) -> GraphRosService {
    GraphRosService { name: s.name, types: s.types, servers: s.servers, clients: s.clients }
}

fn action(a: proto::Action) -> GraphAction {
    GraphAction { name: a.name, types: a.types, servers: a.servers, clients: a.clients }
}

pub(crate) fn graph(g: proto::Graph) -> GraphSnapshot {
    GraphSnapshot {
        cursor: g.cursor,
        nodes: g.nodes.into_iter().map(node).collect(),
        topics: g.topics.into_iter().map(topic).collect(),
        services: g.services.into_iter().map(service).collect(),
        actions: g.actions.into_iter().map(action).collect(),
    }
}

pub(crate) fn graph_delta(d: proto::GraphDelta) -> GraphDelta {
    GraphDelta {
        cursor: d.cursor,
        nodes_changed: d.nodes_changed.into_iter().map(node).collect(),
        nodes_removed: d.nodes_removed,
        topics_changed: d.topics_changed.into_iter().map(topic).collect(),
        topics_removed: d.topics_removed,
        services_changed: d.services_changed.into_iter().map(service).collect(),
        services_removed: d.services_removed,
        actions_changed: d.actions_changed.into_iter().map(action).collect(),
        actions_removed: d.actions_removed,
    }
}

/// A definition in an encoding this Studio reads; `None` for any other.
fn definition(d: proto::TypeDefinition) -> Option<TypeDefinition> {
    let encoding = match d.encoding.as_str() {
        "ros2msg" => DefinitionEncoding::Ros2Msg,
        "ros2idl" => DefinitionEncoding::Ros2Idl,
        _ => return None,
    };
    Some(TypeDefinition { type_name: d.r#type, encoding, text: d.text })
}

pub(crate) fn type_definition(d: proto::TypeDefinition) -> Result<TypeDefinition, LinkError> {
    definition(d).ok_or(LinkError::Protocol)
}

fn transform_to(t: &TransformSpec) -> proto::TransformSpec {
    proto::TransformSpec { name: t.name.clone(), options: t.options.clone() }
}

pub(crate) fn subscribe_request(r: &SubscribeRequest) -> proto::SubscribeRequest {
    proto::SubscribeRequest {
        header: None,
        topic: r.topic.clone(),
        r#type: r.type_name.clone().unwrap_or_default(),
        qos: r.qos.as_ref().map(qos_to),
        max_rate_hz: r.max_rate_hz.unwrap_or(0.0),
        max_message_bytes: r.max_message_bytes.unwrap_or(0),
        transform: r.transform.as_ref().map(transform_to),
    }
}

/// Turns the events of one Subscribe stream into Port events.
///
/// The CDR payloads of a batch are slices of the buffer tonic received the batch in
/// ([`cdr::retain`](ros2studio_domain::cdr::retain) decides which stay slices). tonic keeps
/// one receive buffer per stream and puts the following messages into its free tail, so a
/// slice pins the buffer of the largest batch so far rather than its own: that is the buffer
/// size the policy is given. (The buffer grows by doubling, so it may be up to twice that.)
#[derive(Default)]
pub(crate) struct SubscribeEvents {
    subscribed: bool,
    largest_batch: usize,
}

impl SubscribeEvents {
    pub(crate) fn convert(&mut self, event: proto::SubscribeEvent) -> Result<SubscriptionEvent, LinkError> {
        use proto::subscribe_event::Event;
        match event.event {
            // Exactly one `Subscribed`, first.
            Some(Event::Subscribed(s)) if !self.subscribed => {
                self.subscribed = true;
                Ok(SubscriptionEvent::Subscribed {
                    type_name: s.r#type,
                    qos: s.qos.map(qos_from),
                    definition: s.definition.and_then(definition),
                })
            }
            Some(Event::Batch(batch)) if self.subscribed => Ok(SubscriptionEvent::Batch(self.batch(batch))),
            _ => Err(LinkError::Protocol),
        }
    }

    fn batch(&mut self, batch: proto::MessageBatch) -> MessageBatch {
        self.largest_batch = self.largest_batch.max(batch.encoded_len());
        let buffer_len = self.largest_batch;
        MessageBatch {
            messages: batch.messages.into_iter().map(|m| raw_message(m, buffer_len)).collect(),
            dropped_since_last: batch.dropped_since_last,
            rate_limited_since_last: batch.rate_limited_since_last,
            transform_applied: batch.transform_applied.map(|t| TransformSpec { name: t.name, options: t.options }),
        }
    }
}

fn raw_message(m: proto::RawMessage, buffer_len: usize) -> RawMessage {
    let cdr = if m.cdr.is_empty() { Bytes::new() } else { retain(m.cdr, buffer_len) };
    RawMessage {
        receive_time_ns: m.receive_time_ns,
        publish_time_ns: m.publish_time_ns,
        sequence: m.sequence,
        cdr,
        size: m.size,
        omitted: m.omitted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn welcome_dto() -> proto::Welcome {
        proto::Welcome {
            session_id: "s".into(),
            agent_version: "0.1.0".into(),
            protocol_version: Some(proto::ProtocolVersion { major: 1, minor: 2 }),
            ros_distro: "jazzy".into(),
            rmw: "rmw_fastrtps_cpp".into(),
            domain_id: 3,
            robot_id: "r1".into(),
            capabilities: vec!["graph".into()],
            permissions: Some(proto::Permissions { access: proto::Access::ReadWrite as i32, record: true }),
            heartbeat_interval_ms: 500,
            limits: Some(proto::AgentLimits {
                max_subscriptions: 4,
                max_message_bytes: 0,
                max_rate_hz: f64::NAN,
                max_publish_rate_hz: 10.0,
            }),
        }
    }

    #[test]
    fn welcome_maps_limits_and_rejects_malformed_replies() {
        let w = welcome(welcome_dto()).unwrap();
        assert_eq!(w.protocol_version, ProtocolVersion { major: 1, minor: 2 });
        assert_eq!(w.permissions, Permissions { access: Access::ReadWrite, record: true });
        assert_eq!(w.heartbeat_interval, Duration::from_millis(500));
        assert_eq!(
            w.limits,
            AgentLimits { max_subscriptions: Some(4), max_message_bytes: None, max_rate_hz: None, max_publish_rate_hz: Some(10.0) }
        );
        // Unknown access values read as the least access.
        let mut dto = welcome_dto();
        dto.permissions = Some(proto::Permissions { access: 9, record: false });
        assert_eq!(welcome(dto).unwrap().permissions.access, Access::Read);
        for broken in [
            proto::Welcome { protocol_version: None, ..welcome_dto() },
            proto::Welcome { heartbeat_interval_ms: 0, ..welcome_dto() },
            proto::Welcome { session_id: String::new(), ..welcome_dto() },
            proto::Welcome { robot_id: String::new(), ..welcome_dto() },
        ] {
            assert_eq!(welcome(broken), Err(LinkError::Protocol));
        }
    }

    #[test]
    fn qos_round_trips() {
        let q = Qos {
            reliability: Some(Reliability::BestEffort),
            durability: Some(Durability::TransientLocal),
            history: Some(History::KeepLast),
            depth: 7,
            deadline_ns: Some(i64::MAX),
            lifespan_ns: None,
            liveliness: Some(Liveliness::ManualByTopic),
            liveliness_lease_duration_ns: Some(5),
        };
        assert_eq!(qos_from(qos_to(&q)), q);
        assert_eq!(qos_from(qos_to(&Qos::default())), Qos::default());
    }

    #[test]
    fn subscribe_request_leaves_defaults_unset() {
        let r = subscribe_request(&SubscribeRequest { topic: "/a".into(), ..SubscribeRequest::default() });
        assert_eq!((r.r#type.as_str(), r.qos, r.max_rate_hz, r.max_message_bytes, r.transform), ("", None, 0.0, 0, None));
        let mut options = std::collections::BTreeMap::new();
        options.insert("k".to_owned(), "v".to_owned());
        let r = subscribe_request(&SubscribeRequest {
            topic: "/a".into(),
            type_name: Some("std_msgs/msg/String".into()),
            max_rate_hz: Some(5.0),
            max_message_bytes: Some(10),
            transform: Some(TransformSpec { name: "t".into(), options }),
            ..SubscribeRequest::default()
        });
        assert_eq!((r.r#type.as_str(), r.max_rate_hz, r.max_message_bytes), ("std_msgs/msg/String", 5.0, 10));
        assert_eq!(r.transform.unwrap().options["k"], "v");
    }

    fn subscribed(encoding: &str) -> proto::SubscribeEvent {
        proto::SubscribeEvent {
            event: Some(proto::subscribe_event::Event::Subscribed(proto::Subscribed {
                subscription_id: 1,
                r#type: "std_msgs/msg/String".into(),
                qos: None,
                definition: Some(proto::TypeDefinition {
                    r#type: "std_msgs/msg/String".into(),
                    encoding: encoding.into(),
                    text: "string data\n".into(),
                }),
            })),
        }
    }

    fn batch(messages: Vec<proto::RawMessage>, dropped: u64) -> proto::SubscribeEvent {
        proto::SubscribeEvent {
            event: Some(proto::subscribe_event::Event::Batch(proto::MessageBatch {
                subscription_id: 1,
                messages,
                dropped_since_last: dropped,
                transform_applied: None,
                rate_limited_since_last: 2,
            })),
        }
    }

    #[test]
    fn subscribed_comes_first_and_once() {
        let mut events = SubscribeEvents::default();
        assert_eq!(events.convert(batch(vec![], 0)), Err(LinkError::Protocol));
        let mut events = SubscribeEvents::default();
        let SubscriptionEvent::Subscribed { definition, .. } = events.convert(subscribed("ros2msg")).unwrap() else { panic!() };
        assert_eq!(definition.unwrap().encoding, DefinitionEncoding::Ros2Msg);
        assert_eq!(events.convert(subscribed("ros2msg")), Err(LinkError::Protocol));
        assert_eq!(events.convert(proto::SubscribeEvent { event: None }), Err(LinkError::Protocol));
        // A definition in an unknown encoding is as good as none: sizes only (§6.8).
        let mut events = SubscribeEvents::default();
        let SubscriptionEvent::Subscribed { definition, .. } = events.convert(subscribed("jsonschema")).unwrap() else { panic!() };
        assert_eq!(definition, None);
    }

    #[test]
    fn a_batch_of_counters_only_is_passed_on() {
        let mut events = SubscribeEvents::default();
        events.convert(subscribed("ros2msg")).unwrap();
        let SubscriptionEvent::Batch(b) = events.convert(batch(vec![], 5)).unwrap() else { panic!() };
        assert!(b.messages.is_empty());
        assert_eq!((b.dropped_since_last, b.rate_limited_since_last), (5, 2));
    }
}
