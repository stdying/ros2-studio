//! `ros2studio:connection@1`: connections to Agents (spec §13.4, §6.2).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::broker::{BrokerError, Caller, EventData, Interface, Service};
use crate::error::{CodedError, ErrorCode, ErrorInfo};
use crate::model::{Secret, SourceId, TopicLinkId};
use crate::port::{GraphSnapshot, HeartbeatSample, LinkError, RosLink, SubscriptionEvent, Welcome};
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

    /// Closes the connection (`Disconnected`); its Graph and topic links are kept.
    fn disconnect(&mut self, source: &SourceId) -> Result<(), ConnectionError>;

    /// Closes and forgets the connection and its topic links.
    fn remove(&mut self, source: &SourceId) -> Result<(), ConnectionError>;

    fn connections(&self) -> Vec<ConnectionInfo>;

    fn connection(&self, source: &SourceId) -> Option<ConnectionInfo>;

    /// The last Graph of the source (kept while disconnected); `connection.graph_changed`
    /// tells when it changed. Do not keep it: the next change would have to copy it.
    fn graph(&self, source: &SourceId) -> Option<Arc<GraphSnapshot>>;

    /// Subscribes a topic on the Agent for the Data Engine (spec §8.1: it shares one link
    /// per topic among its consumers, decodes and caches). The caller needs
    /// `data.read(<topic>)`. The link lives until [`close_topic`](Self::close_topic): it is
    /// opened in every session once the clock offset is known, retried after passing
    /// failures, and what it receives goes straight from the tokio task to `request.sink`,
    /// never through this thread.
    fn open_topic(&mut self, caller: &Caller, request: TopicLinkRequest) -> Result<TopicLinkId, ConnectionError>;

    /// Changes the rate asked of the Agent; an open link is subscribed again.
    fn set_topic_rate(&mut self, link: TopicLinkId, max_rate_hz: Option<f64>) -> Result<(), ConnectionError>;

    /// Ends the link; once this returns, its sink gets nothing more.
    fn close_topic(&mut self, link: TopicLinkId);

    fn topic_status(&self, link: TopicLinkId) -> Option<TopicLinkStatus>;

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

/// What [`ConnectionService::open_topic`] opens.
#[derive(Clone)]
pub struct TopicLinkRequest {
    pub source: SourceId,
    pub topic: String,
    /// `None`: as fast as the Agent allows.
    pub max_rate_hz: Option<f64>,
    pub sink: Arc<dyn TopicSink>,
}

impl fmt::Debug for TopicLinkRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TopicLinkRequest")
            .field("source", &self.source)
            .field("topic", &self.topic)
            .field("max_rate_hz", &self.max_rate_hz)
            .finish()
    }
}

/// Receives what a topic link gets from the Agent, on a tokio thread: it must only hand
/// the data on (a bounded queue), never block.
pub trait TopicSink: Send + Sync {
    fn deliver(&self, delivery: TopicDelivery);
}

/// One event of a topic link.
#[derive(Clone, Debug)]
pub struct TopicDelivery {
    /// Increases every time the link is opened (a new session, a retry, a new rate); every
    /// stream starts with `Subscribed`. Nothing of an earlier epoch arrives once a later
    /// one started.
    pub epoch: u64,
    /// The session's clock offset (Agent clock minus Studio clock) when this arrived.
    pub clock_offset_ns: i64,
    pub event: SubscriptionEvent,
}

#[derive(Clone, PartialEq, Debug)]
pub struct TopicLinkStatus {
    pub source: SourceId,
    pub topic: String,
    pub max_rate_hz: Option<f64>,
    /// Why the link is stopped; `retrying` as in [`SubscriptionFailed`].
    pub error: Option<ErrorInfo>,
    pub retrying: bool,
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

/// `connection.subscription_failed`: the Agent refused or ended a topic link.
#[derive(Clone, PartialEq, Debug)]
pub struct SubscriptionFailed {
    pub source: SourceId,
    pub link: TopicLinkId,
    pub topic: String,
    pub error: ErrorInfo,
    /// The link is opened again after a backoff, or as soon as the topic shows up in the
    /// Graph (a passing failure); otherwise it stays stopped for good.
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
    UnknownLink(TopicLinkId),
    /// No link could be made for the address.
    Link(LinkError),
    /// The topic was refused (`data.read`).
    Broker(BrokerError),
}

impl CodedError for ConnectionError {
    fn code(&self) -> ErrorCode {
        match self {
            ConnectionError::UnknownSource(_) | ConnectionError::UnknownLink(_) => ErrorCode::NotFound,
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
            ConnectionError::UnknownLink(id) => write!(f, "no topic link `{id}`"),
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
        link: TopicLinkId,
        epoch: u64,
        error: LinkError,
    },
    /// A link that failed for a passing reason is due to be opened again.
    StreamRetry {
        source: SourceId,
        stamp: Stamp,
        link: TopicLinkId,
        /// The epoch that failed: a retry for an earlier failure is stale.
        epoch: u64,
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
