//! `RosLink`: the connection to one Agent (or foxglove_bridge), spec §6, §7.3.
//!
//! The types mirror `contracts/proto/ros2studio/agent/v1` in Rust terms; protocol types
//! never appear here (spec §4.3-3). This covers the session, Graph, type definitions and
//! subscriptions; parameters and writes (P7-01), recording (P4-06), metrics (P6-01) and
//! assets (P8-02) extend the trait in their tasks.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use bytes::Bytes;

use super::{BoxFuture, BoxStream};
use crate::error::{CodedError, ErrorCode};
use crate::model::{RobotId, Secret};

/// The protocol version this Studio speaks (`ros2studio.agent.v1`).
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion { major: 1, minor: 0 };

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ProtocolVersion {
    pub major: u32,
    pub minor: u32,
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Opens a session (spec §6.2).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Hello {
    pub protocol_version: ProtocolVersion,
    pub client_id: String,
    pub token: Option<Secret>,
    /// The session this client had with the Agent before: the Agent ends it at once
    /// instead of keeping it until it expires (`HelloRequest.previous_session_id`).
    pub previous_session: Option<String>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Welcome {
    pub session_id: String,
    pub agent_version: String,
    pub protocol_version: ProtocolVersion,
    pub ros_distro: String,
    pub rmw: String,
    pub domain_id: u32,
    pub robot_id: RobotId,
    /// Operations actually available (`service_call`, `record`, `metrics`, `transform.*`).
    pub capabilities: Vec<String>,
    pub permissions: Permissions,
    pub heartbeat_interval: Duration,
    pub limits: AgentLimits,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Read,
    ReadWrite,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Permissions {
    pub access: Access,
    pub record: bool,
}

/// The Agent's limits for this session; `None` where it sets none.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct AgentLimits {
    pub max_subscriptions: Option<u32>,
    pub max_message_bytes: Option<u64>,
    pub max_rate_hz: Option<f64>,
    pub max_publish_rate_hz: Option<f64>,
}

/// One heartbeat round trip, for clock offset estimation (spec §8.5). Client times come
/// from the Studio's wall clock, Agent times from the Agent's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HeartbeatSample {
    pub client_send_ns: i64,
    pub agent_receive_ns: i64,
    pub agent_send_ns: i64,
    pub client_receive_ns: i64,
    /// The Agent node's ROS time, when it differs from its wall clock.
    pub agent_ros_time_ns: Option<i64>,
    pub use_sim_time: bool,
    /// The Agent's monotonic clock (arbitrary epoch) at `agent_send_ns`: tells a step of the
    /// robot's wall clock from drift. `None` when the Agent does not report it.
    pub agent_steady_ns: Option<i64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Reliability {
    Reliable,
    BestEffort,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Durability {
    Volatile,
    TransientLocal,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum History {
    KeepLast,
    KeepAll,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Liveliness {
    Automatic,
    ManualByTopic,
}

/// QoS of an endpoint or a subscription request; `None` is "unspecified / default".
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Qos {
    pub reliability: Option<Reliability>,
    pub durability: Option<Durability>,
    pub history: Option<History>,
    pub depth: u32,
    pub deadline_ns: Option<i64>,
    pub lifespan_ns: Option<i64>,
    pub liveliness: Option<Liveliness>,
    pub liveliness_lease_duration_ns: Option<i64>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GraphNode {
    /// Fully qualified name.
    pub name: String,
    /// More than 1 means several nodes share the name (spec §10.1: flagged, not merged).
    pub instances: u32,
}

/// A publisher or subscriber of a topic.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Endpoint {
    pub node: String,
    pub type_name: String,
    pub qos: Option<Qos>,
    pub gid: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GraphTopic {
    pub name: String,
    pub types: Vec<String>,
    pub publishers: Vec<Endpoint>,
    pub subscribers: Vec<Endpoint>,
}

/// A ROS service in the Graph (not to be confused with the `GraphService` interface).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GraphRosService {
    pub name: String,
    pub types: Vec<String>,
    pub servers: Vec<String>,
    pub clients: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GraphAction {
    pub name: String,
    pub types: Vec<String>,
    pub servers: Vec<String>,
    pub clients: Vec<String>,
}

/// A Graph snapshot; `cursor` is where [`RosLink::watch_graph`] continues from.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GraphSnapshot {
    pub cursor: u64,
    pub nodes: Vec<GraphNode>,
    pub topics: Vec<GraphTopic>,
    pub services: Vec<GraphRosService>,
    pub actions: Vec<GraphAction>,
}

/// Changes after a cursor. Changed entities are complete (replace, not patch).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GraphDelta {
    pub cursor: u64,
    pub nodes_changed: Vec<GraphNode>,
    pub nodes_removed: Vec<String>,
    pub topics_changed: Vec<GraphTopic>,
    pub topics_removed: Vec<String>,
    pub services_changed: Vec<GraphRosService>,
    pub services_removed: Vec<String>,
    pub actions_changed: Vec<GraphAction>,
    pub actions_removed: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DefinitionEncoding {
    /// `.msg` text with dependencies (MCAP `ros2msg`).
    Ros2Msg,
    /// IDL (MCAP `ros2idl`).
    Ros2Idl,
}

/// A full type definition (spec §6.8).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TypeDefinition {
    pub type_name: String,
    pub encoding: DefinitionEncoding,
    pub text: String,
}

/// An optional Agent-side transform (spec §6.5).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TransformSpec {
    pub name: String,
    pub options: BTreeMap<String, String>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct SubscribeRequest {
    pub topic: String,
    /// `None` takes the topic's only type.
    pub type_name: Option<String>,
    pub qos: Option<Qos>,
    pub max_rate_hz: Option<f64>,
    /// Larger messages arrive as metadata only ([`RawMessage::omitted`]).
    pub max_message_bytes: Option<u64>,
    pub transform: Option<TransformSpec>,
}

/// What a subscription stream delivers: first `Subscribed`, then batches.
#[derive(Clone, PartialEq, Debug)]
pub enum SubscriptionEvent {
    Subscribed {
        type_name: String,
        qos: Option<Qos>,
        /// `None` when the type is not installed on the robot: only sizes are shown (§6.8).
        definition: Option<TypeDefinition>,
    },
    Batch(MessageBatch),
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct MessageBatch {
    pub messages: Vec<RawMessage>,
    /// Dropped by the Agent's send queue since the previous batch.
    pub dropped_since_last: u64,
    /// Skipped by the rate limit since the previous batch.
    pub rate_limited_since_last: u64,
    pub transform_applied: Option<TransformSpec>,
}

/// One serialized message as the Agent forwards it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RawMessage {
    pub receive_time_ns: i64,
    pub publish_time_ns: Option<i64>,
    pub sequence: Option<u64>,
    /// Encapsulation header + CDR; empty when `omitted`.
    pub cdr: Bytes,
    /// Size of the original message.
    pub size: u64,
    /// Larger than `max_message_bytes`: only metadata was sent.
    pub omitted: bool,
}

/// The Agent connection: Graph, subscriptions and the session (spec §7.3).
///
/// Implementations: `agent-client`, `foxglove-client`, `fake-agent`. Dropping a returned
/// stream cancels it on the Agent.
pub trait RosLink: Send + Sync {
    /// Opens the session; fails with `Incompatible` or `Unauthenticated` (spec §6.2).
    fn hello(&self, hello: Hello) -> BoxFuture<'_, Result<Welcome, LinkError>>;
    fn heartbeat(&self) -> BoxFuture<'_, Result<HeartbeatSample, LinkError>>;
    fn get_graph(&self) -> BoxFuture<'_, Result<GraphSnapshot, LinkError>>;
    /// Graph changes after `cursor`; a stale cursor yields `ResyncRequired`.
    fn watch_graph(&self, cursor: u64) -> BoxFuture<'_, Result<BoxStream<Result<GraphDelta, LinkError>>, LinkError>>;
    fn get_type_definition(&self, type_name: String) -> BoxFuture<'_, Result<TypeDefinition, LinkError>>;
    fn subscribe(&self, request: SubscribeRequest) -> BoxFuture<'_, Result<BoxStream<Result<SubscriptionEvent, LinkError>>, LinkError>>;
}

/// A `RosLink` failure. Texts are fixed: nothing the peer sent is shown (spec §7.4).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LinkError {
    /// Not connected, connection lost, or the Agent is unreachable.
    Unavailable,
    /// The Agent speaks another major protocol version.
    Incompatible {
        agent: ProtocolVersion,
    },
    /// Missing or invalid token.
    Unauthenticated,
    PermissionDenied,
    /// Unknown topic, type or entity.
    NotFound,
    /// The Graph cursor expired; take a new snapshot.
    ResyncRequired,
    DeadlineExceeded,
    /// An Agent limit was hit (subscriptions, rate, size).
    ResourceExhausted,
    InvalidArgument,
    /// The Agent does not offer this operation.
    Unimplemented,
    /// The Agent's reply was malformed.
    Protocol,
    Internal,
}

impl CodedError for LinkError {
    fn code(&self) -> ErrorCode {
        match self {
            LinkError::Unavailable => ErrorCode::Unavailable,
            LinkError::Incompatible { .. } => ErrorCode::FailedPrecondition,
            LinkError::Unauthenticated => ErrorCode::Unauthenticated,
            LinkError::PermissionDenied => ErrorCode::PermissionDenied,
            LinkError::NotFound => ErrorCode::NotFound,
            LinkError::ResyncRequired => ErrorCode::ResyncRequired,
            LinkError::DeadlineExceeded => ErrorCode::DeadlineExceeded,
            LinkError::ResourceExhausted => ErrorCode::ResourceExhausted,
            LinkError::InvalidArgument => ErrorCode::InvalidArgument,
            LinkError::Unimplemented => ErrorCode::Unimplemented,
            LinkError::Protocol | LinkError::Internal => ErrorCode::Internal,
        }
    }

    /// Connection trouble and overload may pass; version, auth and argument errors do not
    /// (spec §13.4: `Incompatible` and `Unauthorized` are not retried).
    fn retryable(&self) -> bool {
        matches!(self, LinkError::Unavailable | LinkError::DeadlineExceeded | LinkError::ResourceExhausted | LinkError::ResyncRequired)
    }
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::Unavailable => f.write_str("the Agent is not reachable"),
            LinkError::Incompatible { agent } => write!(f, "the Agent speaks protocol {agent}, this Studio {PROTOCOL_VERSION}"),
            LinkError::Unauthenticated => f.write_str("the Agent rejected the token"),
            LinkError::PermissionDenied => f.write_str("the Agent does not permit this operation"),
            LinkError::NotFound => f.write_str("not found on the Agent"),
            LinkError::ResyncRequired => f.write_str("the Graph must be fetched again"),
            LinkError::DeadlineExceeded => f.write_str("the Agent did not answer in time"),
            LinkError::ResourceExhausted => f.write_str("an Agent limit was reached"),
            LinkError::InvalidArgument => f.write_str("the Agent rejected the request"),
            LinkError::Unimplemented => f.write_str("the Agent does not support this operation"),
            LinkError::Protocol => f.write_str("the Agent sent an invalid reply"),
            LinkError::Internal => f.write_str("internal error in the Agent connection"),
        }
    }
}

impl std::error::Error for LinkError {}
