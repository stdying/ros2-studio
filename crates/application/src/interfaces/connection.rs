//! `ros2studio:connection@1`: connections to Agents (spec §13.4, §6.2).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::broker::{BrokerError, Caller, EventData, Interface, Service, StreamHandle};
use crate::error::{CodedError, ErrorCode, ErrorInfo};
use crate::model::{MessageEnvelope, Secret, SourceId, StreamId};
use crate::port::{GraphSnapshot, HeartbeatSample, LinkError, RosLink, Welcome};
use crate::task::Stamp;

/// Agent connections, one data source each (spec §13.4). Every connection runs its own
/// state machine:
///
/// `Disconnected → Connecting → Syncing → Live`; a failure or a lost stream goes to
/// `Reconnecting`, which retries with exponential backoff (a new connection generation
/// each time); `RESYNC_REQUIRED` goes back to `Syncing`; another protocol major version
/// or a rejected token end in `Incompatible` / `Unauthorized`, without retrying.
pub trait ConnectionService: Service {
    /// Adds a connection and starts connecting. Fails if the source exists or no link can
    /// be made for the address.
    fn connect(&mut self, target: ConnectionTarget) -> Result<(), ConnectionError>;

    /// Connects again now, from any state (the user's retry after `Incompatible`,
    /// `Unauthorized` or `Disconnected`).
    fn reconnect(&mut self, source: &SourceId) -> Result<(), ConnectionError>;

    /// Closes the connection (`Disconnected`); its data and topic streams are kept.
    fn disconnect(&mut self, source: &SourceId) -> Result<(), ConnectionError>;

    /// Closes and forgets the connection; its topic streams close.
    fn remove(&mut self, source: &SourceId) -> Result<(), ConnectionError>;

    fn connections(&self) -> Vec<ConnectionInfo>;

    fn connection(&self, source: &SourceId) -> Option<ConnectionInfo>;

    /// The last Graph of the source (kept while disconnected); `connection.graph_changed`
    /// tells when it changed. Do not keep it: the next change would have to copy it.
    fn graph(&self, source: &SourceId) -> Option<Arc<GraphSnapshot>>;

    /// Decoded messages of a topic. The caller needs `data.read(<topic>)`. The stream
    /// survives reconnects (it is subscribed again in `Syncing`) and never carries
    /// messages of an earlier connection generation.
    fn subscribe(&mut self, caller: &Caller, request: TopicRequest) -> Result<StreamHandle<Arc<MessageEnvelope>>, ConnectionError>;

    fn stream_status(&self, stream: StreamId) -> Option<TopicStreamStatus>;

    /// A message from the service's background work (see [`ConnectionMsg`]).
    fn handle(&mut self, msg: ConnectionMsg);
}

impl Interface for dyn ConnectionService {
    const NAME: &'static str = "ros2studio:connection";
    const MAJOR: u32 = 1;
}

/// Where to connect.
#[derive(Clone, Debug)]
pub struct ConnectionTarget {
    pub source_id: SourceId,
    /// Passed to the [`LinkFactory`] (`https://host:port`, a fake Agent's name, ...).
    pub address: String,
    pub token: Option<Secret>,
}

/// Makes the `RosLink` for a target; the app injects it (agent-client, fake-agent, ...).
pub type LinkFactory = Arc<dyn Fn(&ConnectionTarget) -> Result<Arc<dyn RosLink>, LinkError> + Send + Sync>;

/// Spec §13.4.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Syncing,
    Live,
    Reconnecting,
    /// The Agent speaks another major protocol version; not retried.
    Incompatible,
    /// The token was rejected; not retried.
    Unauthorized,
}

impl ConnectionState {
    /// `Syncing` or `Live`: a session is open.
    pub fn has_session(self) -> bool {
        matches!(self, ConnectionState::Syncing | ConnectionState::Live)
    }

    /// `Incompatible` or `Unauthorized`: only the user can retry.
    pub fn needs_user(self) -> bool {
        matches!(self, ConnectionState::Incompatible | ConnectionState::Unauthorized)
    }
}

impl fmt::Display for ConnectionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConnectionState::Disconnected => "disconnected",
            ConnectionState::Connecting => "connecting",
            ConnectionState::Syncing => "syncing",
            ConnectionState::Live => "live",
            ConnectionState::Reconnecting => "reconnecting",
            ConnectionState::Incompatible => "incompatible",
            ConnectionState::Unauthorized => "unauthorized",
        })
    }
}

/// A connection as the UI shows it.
#[derive(Clone, PartialEq, Debug)]
pub struct ConnectionInfo {
    pub source_id: SourceId,
    pub address: String,
    pub state: ConnectionState,
    /// The last session's Welcome (kept while disconnected).
    pub welcome: Option<Welcome>,
    /// Why the connection is not live.
    pub last_error: Option<ErrorInfo>,
    /// Failed attempts in a row.
    pub attempts: u32,
    /// In `Reconnecting`: the delay before the next attempt.
    pub retry_in: Option<Duration>,
    /// Agent clock minus Studio clock, from the last heartbeat.
    pub clock_offset_ns: Option<i64>,
    /// The connection generation (one per attempt).
    pub generation: u64,
}

/// What [`ConnectionService::subscribe`] opens.
#[derive(Clone)]
pub struct TopicRequest {
    pub source: SourceId,
    pub topic: String,
    /// Messages the stream buffers before dropping the oldest.
    pub capacity: usize,
    /// Called (on any thread) when the stream becomes non-empty.
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl fmt::Debug for TopicRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TopicRequest").field("source", &self.source).field("topic", &self.topic).field("capacity", &self.capacity).finish()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct TopicStreamStatus {
    pub source: SourceId,
    pub topic: String,
    /// Messages that did not decode (bad CDR, unknown type).
    pub undecodable: u64,
    /// Set when the Agent refused the subscription (not retried).
    pub error: Option<ErrorInfo>,
}

/// `connection.state_changed`.
#[derive(Clone, PartialEq, Debug)]
pub struct ConnectionStateChanged {
    pub source: SourceId,
    pub previous: ConnectionState,
    pub state: ConnectionState,
    pub error: Option<ErrorInfo>,
}

impl EventData for ConnectionStateChanged {
    fn name(&self) -> &str {
        "connection.state_changed"
    }
}

/// `connection.graph_changed`: [`ConnectionService::graph`] of `source` changed (a new
/// snapshot, or the deltas that arrived since the last event). Emitted at most once per
/// batch of deltas, so it is not a high-frequency event.
#[derive(Clone, PartialEq, Debug)]
pub struct GraphChanged {
    pub source: SourceId,
    /// The Graph's cursor now.
    pub cursor: u64,
}

impl EventData for GraphChanged {
    fn name(&self) -> &str {
        "connection.graph_changed"
    }
}

/// `connection.removed`: the connection and its Graph are gone
/// ([`ConnectionService::remove`]).
#[derive(Clone, PartialEq, Debug)]
pub struct ConnectionRemoved {
    pub source: SourceId,
}

impl EventData for ConnectionRemoved {
    fn name(&self) -> &str {
        "connection.removed"
    }
}

/// `connection.subscription_failed`: the Agent refused or ended a topic stream.
#[derive(Clone, PartialEq, Debug)]
pub struct SubscriptionFailed {
    pub source: SourceId,
    pub stream: StreamId,
    pub topic: String,
    pub error: ErrorInfo,
    /// The stream is opened again after a backoff (a passing failure); otherwise it stays
    /// stopped until the next session or for good.
    pub retrying: bool,
}

impl EventData for SubscriptionFailed {
    fn name(&self) -> &str {
        "connection.subscription_failed"
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConnectionError {
    UnknownSource(SourceId),
    AlreadyExists(SourceId),
    /// No link could be made for the address.
    Link(LinkError),
    /// The stream was refused (`data.read`).
    Broker(BrokerError),
}

impl CodedError for ConnectionError {
    fn code(&self) -> ErrorCode {
        match self {
            ConnectionError::UnknownSource(_) => ErrorCode::NotFound,
            ConnectionError::AlreadyExists(_) => ErrorCode::AlreadyExists,
            ConnectionError::Link(e) => e.code(),
            ConnectionError::Broker(e) => e.code(),
        }
    }

    fn retryable(&self) -> bool {
        match self {
            ConnectionError::Link(e) => e.retryable(),
            ConnectionError::Broker(e) => e.retryable(),
            _ => false,
        }
    }
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectionError::UnknownSource(id) => write!(f, "no connection `{id}`"),
            ConnectionError::AlreadyExists(id) => write!(f, "connection `{id}` already exists"),
            ConnectionError::Link(e) => write!(f, "{e}"),
            ConnectionError::Broker(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ConnectionError {}

/// A result of the service's background work, posted to the UI thread; the adapter
/// passes it to [`ConnectionService::handle`].
#[derive(Debug)]
pub struct ConnectionMsg(pub(crate) Box<Msg>);

impl From<Msg> for ConnectionMsg {
    fn from(msg: Msg) -> ConnectionMsg {
        ConnectionMsg(Box::new(msg))
    }
}

#[derive(Debug)]
pub(crate) enum Msg {
    Hello {
        source: SourceId,
        stamp: Stamp,
        result: Result<Welcome, LinkError>,
    },
    Graph {
        source: SourceId,
        stamp: Stamp,
        result: Result<GraphSnapshot, LinkError>,
    },
    /// The Graph watch queued deltas (or its end) since the queue was last drained.
    GraphWake {
        source: SourceId,
        stamp: Stamp,
    },
    Heartbeat {
        source: SourceId,
        stamp: Stamp,
        result: Result<HeartbeatSample, LinkError>,
    },
    HeartbeatDue {
        source: SourceId,
        generation: u64,
    },
    Retry {
        source: SourceId,
        generation: u64,
    },
    StreamEnded {
        source: SourceId,
        stamp: Stamp,
        stream: StreamId,
        error: LinkError,
    },
    /// A stream that failed for a passing reason is due to be opened again.
    StreamRetry {
        source: SourceId,
        stamp: Stamp,
        stream: StreamId,
    },
}

impl Msg {
    pub(crate) fn source(&self) -> &SourceId {
        match self {
            Msg::Hello { source, .. }
            | Msg::Graph { source, .. }
            | Msg::GraphWake { source, .. }
            | Msg::Heartbeat { source, .. }
            | Msg::HeartbeatDue { source, .. }
            | Msg::Retry { source, .. }
            | Msg::StreamEnded { source, .. }
            | Msg::StreamRetry { source, .. } => source,
        }
    }
}
