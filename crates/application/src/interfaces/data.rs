//! `ros2studio:data@1`: the Data Engine's live path (spec §8.1–§8.3, §8.8, §5.3).

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ros2studio_domain::msgdef::MessageType;

use crate::broker::{BrokerError, Caller, EventData, Interface, Service, StreamHandle};
use crate::error::{CodedError, ErrorCode, ErrorInfo};
use crate::interfaces::connection::{ConnectionError, ConnectionState};
use crate::model::{DataSourceInfo, MessageEnvelope, OpId, SourceId, StreamId, SubscriptionId, TimeRange};
use crate::port::{ChannelInfo, DataSource, SourceError};

/// The Data Engine (spec §8.1): data sources, their type definitions, and decoded topic
/// streams.
///
/// - **Data Source Manager**: one Live (loopback) or Remote source per Agent connection,
///   with its state and capabilities; a disconnected source stays, marked offline, with
///   its cache. File sources (MCAP files, rosbag2 bags) next to them, as many as are
///   opened; their type definitions go to the same Schema Registry.
/// - **Subscriptions**: consumers of one topic of one source share a subscription; the
///   rate asked of the Agent is the highest any consumer asks (none: unlimited). When the
///   last consumer drops its [`StreamHandle`], the network stream is cancelled (at the
///   next [`tick`](Self::tick)).
/// - **Message Pipeline**: what the Agent sends is decoded on the decode pool, in order per
///   subscription, into [`MessageEnvelope`]s; a message that does not decode is counted and
///   only that one is lost. Each subscription's input and each consumer's stream are
///   bounded queues that drop the oldest; Agent-side and Studio-side drops are counted
///   apart. Nothing of an earlier stream (an ended session) reaches a consumer once the
///   next one started.
/// - **Schema Registry**: type definitions and type trees per source.
/// - **Message Cache**: each subscription keeps its recent messages within a count, byte
///   and time window; all caches together stay within the global memory budget.
pub trait DataEngine: Service {
    fn sources(&self) -> Vec<DataSourceState>;

    /// Opens a local MCAP file or rosbag2 bag as a File source (spec §8.2). The caller
    /// needs `fs.read(<path>)`. The file is opened and indexed on the file pool; the
    /// operation's result (`broker.operation_finished`) is the new source's [`SourceId`]
    /// (`file:<absolute path>`), announced by `data.source_changed` just before. The same
    /// file twice fails with `ALREADY_EXISTS`.
    fn open_file(&mut self, caller: &Caller, path: PathBuf) -> Result<OpId, DataError>;

    /// Closes a File source (Agent sources go with their connection).
    fn close_source(&mut self, source: &SourceId) -> Result<(), DataError>;

    /// A message from the service's background work (see [`DataMsg`]).
    fn handle(&mut self, msg: DataMsg);

    fn source(&self, source: &SourceId) -> Option<DataSourceState>;

    /// Decoded messages of a topic. The caller needs `data.read(<topic>)`. The stream
    /// survives reconnects; it starts with what arrives after the call, and closes
    /// ([`StreamHandle::is_open`]) when its source is removed. File sources have no live
    /// stream: their messages come with playback (P4-02).
    fn subscribe(&mut self, caller: &Caller, request: StreamRequest) -> Result<StreamHandle<Arc<MessageEnvelope>>, DataError>;

    fn stream_status(&self, stream: StreamId) -> Option<StreamStatus>;

    /// Every subscription with its statistics.
    fn subscriptions(&self) -> Vec<SubscriptionInfo>;

    /// The type tree of `type_name` as `source` defines it, once a subscription saw it.
    fn schema(&self, source: &SourceId, type_name: &str) -> Option<Arc<MessageType>>;

    /// The cached messages of a topic, oldest first.
    fn cached(&self, source: &SourceId, topic: &str) -> Vec<Arc<MessageEnvelope>>;

    fn memory(&self) -> MemoryUsage;

    /// Once per frame: releases subscriptions whose consumers are gone, updates the rates,
    /// keeps the caches within the memory budget, reports drops.
    fn tick(&mut self);
}

impl Interface for dyn DataEngine {
    const NAME: &'static str = "ros2studio:data";
    const MAJOR: u32 = 1;
}

/// A data source and what it is doing.
#[derive(Clone, PartialEq, Debug)]
pub struct DataSourceState {
    pub info: DataSourceInfo,
    /// Data is arriving (an Agent session is open); otherwise the cached data is the last
    /// seen.
    pub online: bool,
    /// For Agent connections.
    pub connection: Option<ConnectionState>,
    /// For File sources.
    pub file: Option<FileState>,
}

/// What a File source holds (spec §8.2).
#[derive(Clone, PartialEq, Debug)]
pub struct FileState {
    /// Absolute.
    pub path: PathBuf,
    /// Its topics, with type definitions and message counts where the file has them.
    pub channels: Arc<[ChannelInfo]>,
    /// The log-time span of its messages.
    pub time_range: Option<TimeRange>,
}

/// Opens a file as a [`DataSource`] with the given ID (`source-mcap` or `source-rosbag2`,
/// chosen by the app). Runs on the file pool.
pub type FileOpener = Arc<dyn Fn(&std::path::Path, SourceId) -> Result<Arc<dyn DataSource>, SourceError> + Send + Sync>;

/// A result of the service's background work, posted to the UI thread; the adapter
/// passes it to [`DataEngine::handle`].
pub struct DataMsg(pub(crate) Box<crate::services::data::Msg>);

impl fmt::Debug for DataMsg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DataMsg")
    }
}

/// What [`DataEngine::subscribe`] opens.
#[derive(Clone)]
pub struct StreamRequest {
    pub source: SourceId,
    pub topic: String,
    /// What this consumer needs, positive; `None`: every message.
    pub max_rate_hz: Option<f64>,
    /// Messages the stream buffers before dropping the oldest.
    pub capacity: usize,
    /// Called (on any thread) when the stream becomes non-empty.
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl fmt::Debug for StreamRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamRequest")
            .field("source", &self.source)
            .field("topic", &self.topic)
            .field("max_rate_hz", &self.max_rate_hz)
            .field("capacity", &self.capacity)
            .finish()
    }
}

/// One consumer's stream.
#[derive(Clone, PartialEq, Debug)]
pub struct StreamStatus {
    pub subscription: SubscriptionId,
    pub source: SourceId,
    pub topic: String,
    /// Dropped from this consumer's queue (it did not keep up).
    pub dropped: u64,
    /// The subscription's state, shared with the other consumers.
    pub stats: SubscriptionStats,
    /// Why the Agent subscription is stopped.
    pub error: Option<ErrorInfo>,
    /// The failure passes: the subscription is retried.
    pub retrying: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct SubscriptionInfo {
    pub id: SubscriptionId,
    pub source: SourceId,
    pub topic: String,
    pub consumers: usize,
    /// Asked of the Agent: the highest of the consumers' rates.
    pub max_rate_hz: Option<f64>,
    /// The type of the current stream.
    pub type_name: Option<String>,
    pub stats: SubscriptionStats,
    pub error: Option<ErrorInfo>,
}

/// A subscription's counters (since it was created) and metrics.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct SubscriptionStats {
    /// Messages received from the Agent.
    pub received: u64,
    /// Decoded and handed to the consumers.
    pub decoded: u64,
    /// Did not decode (bad CDR, type not installed on the robot) or arrived without data
    /// (larger than the size limit).
    pub undecodable: u64,
    /// Dropped by the Agent's send queue (reported in the batches).
    pub agent_dropped: u64,
    /// Skipped by the Agent's rate limit.
    pub rate_limited: u64,
    /// Dropped by the Studio: the subscription's input queue (decoding did not keep up) and
    /// every consumer's queue.
    pub studio_dropped: u64,
    /// The input queue's part of `studio_dropped` (shared by every consumer; a consumer's
    /// own drops are [`StreamStatus::dropped`]).
    pub input_dropped: u64,
    /// Belonged to a stream that had ended (an earlier session) by the time they were decoded.
    pub stale: u64,
    /// Messages received per second, over the last second or so.
    pub rate_hz: f64,
    /// Messages waiting: the input queue plus the fullest consumer queue.
    pub queue_depth: usize,
    /// Time from arrival to the consumers, mean and maximum over the last measuring period.
    pub decode_latency_mean: Duration,
    pub decode_latency_max: Duration,
    pub cached: usize,
    pub cached_bytes: u64,
}

/// The memory the Data Engine accounts for (spec §8.8): the caches, against the budget.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MemoryUsage {
    pub used_bytes: u64,
    pub budget_bytes: u64,
    /// The caches were trimmed below their own limits to stay within the budget.
    pub over_budget: bool,
}

/// `data.source_changed`: a source was added, changed state, or went away.
#[derive(Clone, PartialEq, Debug)]
pub struct DataSourceChanged {
    pub source: SourceId,
    /// `None`: the source was removed.
    pub state: Option<DataSourceState>,
}

impl EventData for DataSourceChanged {
    fn name(&self) -> &str {
        "data.source_changed"
    }
}

/// `data.subscription_created`.
#[derive(Clone, PartialEq, Debug)]
pub struct SubscriptionCreated {
    pub subscription: SubscriptionId,
    pub source: SourceId,
    pub topic: String,
}

impl EventData for SubscriptionCreated {
    fn name(&self) -> &str {
        "data.subscription_created"
    }
}

/// `data.subscription_removed`: its last consumer went away; the network stream is cancelled.
#[derive(Clone, PartialEq, Debug)]
pub struct SubscriptionRemoved {
    pub subscription: SubscriptionId,
    pub source: SourceId,
    pub topic: String,
}

impl EventData for SubscriptionRemoved {
    fn name(&self) -> &str {
        "data.subscription_removed"
    }
}

/// `data.message_dropped`: messages were dropped since the last report (at most one event
/// per subscription per tick).
#[derive(Clone, PartialEq, Debug)]
pub struct MessageDropped {
    pub subscription: SubscriptionId,
    pub source: SourceId,
    pub topic: String,
    pub agent: u64,
    pub studio: u64,
}

impl EventData for MessageDropped {
    fn name(&self) -> &str {
        "data.message_dropped"
    }
}

/// `data.memory_budget_exceeded`: the caches outgrew the budget and were trimmed. Emitted
/// when that starts, not on every trim.
#[derive(Clone, PartialEq, Debug)]
pub struct MemoryBudgetExceeded {
    pub used_bytes: u64,
    pub budget_bytes: u64,
}

impl EventData for MemoryBudgetExceeded {
    fn name(&self) -> &str {
        "data.memory_budget_exceeded"
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DataError {
    UnknownSource(SourceId),
    /// The operation needs a File source.
    NotAFile(SourceId),
    /// The operation needs an Agent source: a file's messages come with playback.
    NotLive(SourceId),
    /// The file is open already, as this source.
    AlreadyOpen(SourceId),
    /// The app gave the Data Engine no way to open files.
    NoFiles,
    /// The file could not be opened.
    File(SourceError),
    /// `max_rate_hz` is not a positive number.
    InvalidRate,
    /// [`DataLimits::subscriptions`](crate::services::data::DataLimits) reached.
    TooManySubscriptions,
    /// `data.read` refused, or the Data Engine is not running.
    Broker(BrokerError),
    Connection(ConnectionError),
}

impl CodedError for DataError {
    fn code(&self) -> ErrorCode {
        match self {
            DataError::UnknownSource(_) => ErrorCode::NotFound,
            DataError::NotAFile(_) | DataError::NotLive(_) => ErrorCode::FailedPrecondition,
            DataError::AlreadyOpen(_) => ErrorCode::AlreadyExists,
            DataError::NoFiles => ErrorCode::Unimplemented,
            DataError::File(e) => e.code(),
            DataError::InvalidRate => ErrorCode::InvalidArgument,
            DataError::TooManySubscriptions => ErrorCode::ResourceExhausted,
            DataError::Broker(e) => e.code(),
            DataError::Connection(e) => e.code(),
        }
    }

    fn retryable(&self) -> bool {
        match self {
            DataError::UnknownSource(_)
            | DataError::NotAFile(_)
            | DataError::NotLive(_)
            | DataError::AlreadyOpen(_)
            | DataError::NoFiles
            | DataError::InvalidRate => false,
            DataError::File(e) => e.retryable(),
            DataError::TooManySubscriptions => true,
            DataError::Broker(e) => e.retryable(),
            DataError::Connection(e) => e.retryable(),
        }
    }
}

impl fmt::Display for DataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DataError::UnknownSource(id) => write!(f, "no data source `{id}`"),
            DataError::NotAFile(id) => write!(f, "`{id}` is not a file"),
            DataError::NotLive(id) => write!(f, "`{id}` is a file: its messages come with playback"),
            DataError::AlreadyOpen(id) => write!(f, "the file is open already as `{id}`"),
            DataError::NoFiles => f.write_str("this app opens no files"),
            DataError::File(e) => write!(f, "{e}"),
            DataError::InvalidRate => f.write_str("the rate must be a positive number of messages per second"),
            DataError::TooManySubscriptions => f.write_str("too many subscriptions"),
            DataError::Broker(e) => write!(f, "{e}"),
            DataError::Connection(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for DataError {}
