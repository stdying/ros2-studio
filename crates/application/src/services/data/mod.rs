//! The Data Engine's live path (spec §8.1–§8.3, §8.8): Data Source Manager, Schema
//! Registry, Message Pipeline, Message Cache and the topic streams it hands out.
//!
//! ConnectionService owns the Agent sessions; for every subscription this service opens
//! one topic link there ([`ConnectionService::open_topic`]) whose sink is the
//! subscription's [`pipe`]: the data goes from the link's tokio task to the decode pool and
//! on to the consumers' bounded streams, never through the UI thread. On the UI thread are
//! only the bookkeeping (who consumes what, at which rate), the sources' states, and the
//! per-frame [`tick`](DataEngine::tick).

mod cache;
mod pipe;
mod schema;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ros2studio_domain::msgdef::MessageType;

use crate::broker::{Caller, Event, Interface, Operation, Service, ServiceContext, ServiceDescriptor, ServiceRef, StreamHandle};
use crate::clock::Clock;
use crate::error::{ErrorCode, ErrorInfo};
use crate::interfaces::connection::{ConnectionInfo, ConnectionRemoved, ConnectionService, ConnectionStateChanged, TopicLinkRequest};
use crate::interfaces::data::{
    DataEngine, DataError, DataMsg, DataSourceChanged, DataSourceState, FileOpener, FileState, MemoryBudgetExceeded, MemoryUsage,
    MessageDropped, StreamRequest, StreamStatus, SubscriptionCreated, SubscriptionInfo, SubscriptionRemoved, SubscriptionStats,
};
use crate::model::{
    Capability, ClockDomainId, DataSourceInfo, IdAllocator, MessageEnvelope, OpId, Provider, ServiceId, SourceCapability, SourceId,
    SourceKind, StreamId, SubscriptionId, TopicLinkId,
};
use crate::pool::{execute_once, Executor};
use crate::port::{Access, DataSource, SourceError};
use crate::task::Poster;
use pipe::{Consumer, Pipe};
use schema::SchemaRegistry;

pub use cache::{CacheLimits, MESSAGE_OVERHEAD};

/// How often rates and latencies are measured.
pub const METRICS_PERIOD: Duration = Duration::from_secs(1);

/// The Data Engine's bounds (spec §8.8; `CLAUDE.md`: every queue and cache is bounded).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DataLimits {
    pub subscriptions: usize,
    /// Messages a subscription queues for decoding before dropping the oldest.
    pub input_queue: usize,
    pub cache: CacheLimits,
    /// All caches together; beyond it the largest are trimmed.
    pub memory_budget: u64,
    /// Type definitions kept by the Schema Registry.
    pub schemas: usize,
}

impl Default for DataLimits {
    fn default() -> DataLimits {
        DataLimits { subscriptions: 1024, input_queue: 4096, cache: CacheLimits::default(), memory_budget: 1 << 30, schemas: 4096 }
    }
}

/// What the service needs from the app.
#[derive(Clone)]
pub struct DataDeps {
    pub clock: Arc<dyn Clock>,
    /// The decode pool (`pool::ThreadPool`).
    pub decode: Arc<dyn Executor>,
    pub limits: DataLimits,
    /// To open File sources; without it [`DataEngine::open_file`] fails with `NoFiles`.
    pub files: Option<FileDeps>,
}

/// What opening files needs (spec §7.2: file I/O on the file pool).
#[derive(Clone)]
pub struct FileDeps {
    /// The file pool (`pool::ThreadPool`).
    pub pool: Arc<dyn Executor>,
    pub open: FileOpener,
    pub post: Poster<DataMsg>,
}

/// Background results (see [`DataMsg`]).
pub(crate) enum Msg {
    Opened { op: Operation, result: Result<OpenedFile, ErrorInfo> },
}

/// A file opened on the file pool, not yet a source.
pub(crate) struct OpenedFile {
    /// Absolute, symbolic links resolved: the file that was read.
    path: PathBuf,
    source: Arc<dyn DataSource>,
    /// Its type definitions, parsed: `(type, text, tree)`.
    schemas: Vec<(String, String, Arc<MessageType>)>,
}

/// `path` made absolute and without `.` and `..`, without touching the file system.
fn normalize(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn fs_read(path: &Path) -> Capability {
    Capability::FsRead(path.to_string_lossy().into_owned())
}

/// On the file pool: opens the file at `path` as `file:<absolute path>` and parses its type
/// definitions.
fn open_file(open: &FileOpener, path: &Path) -> Result<OpenedFile, ErrorInfo> {
    let absolute = std::fs::canonicalize(path).map_err(|e| {
        ErrorInfo::from(DataError::File(match e.kind() {
            std::io::ErrorKind::NotFound => SourceError::NotFound,
            kind => SourceError::Io { kind },
        }))
    })?;
    let id = SourceId::new(format!("file:{}", absolute.display()));
    let source = open(&absolute, id).map_err(|e| ErrorInfo::from(DataError::File(e)))?;
    let schemas = source
        .channels()
        .iter()
        .filter_map(|c| {
            let definition = c.definition.as_ref()?;
            Some((c.type_name.clone(), definition.text.clone(), schema::parse(&c.type_name, definition)?))
        })
        .collect();
    Ok(OpenedFile { path: absolute, source, schemas })
}

/// The descriptor to register [`DataEngineImpl`] under.
pub fn descriptor() -> ServiceDescriptor {
    ServiceDescriptor {
        id: ServiceId::new("data"),
        interface: <dyn DataEngine>::id(),
        provider: Provider::Builtin,
        requires: vec![],
        depends_on: vec![<dyn ConnectionService>::id()],
    }
}

pub struct DataEngineImpl {
    deps: DataDeps,
    ctx: Option<ServiceContext>,
    connections: Option<ServiceRef<dyn ConnectionService>>,
    sources: BTreeMap<SourceId, DataSourceState>,
    /// The File sources among `sources`.
    files: BTreeMap<SourceId, Arc<dyn DataSource>>,
    /// Who opens which file: `fs.read` is checked again on the file the path led to.
    opening: BTreeMap<OpId, Caller>,
    subscriptions: BTreeMap<SubscriptionId, Subscription>,
    ids: IdAllocator<SubscriptionId>,
    schemas: Arc<SchemaRegistry>,
    /// Bytes held by all caches.
    cache_bytes: Arc<AtomicU64>,
    over_budget: bool,
    /// When rates were last measured.
    measured_at: Option<Duration>,
}

struct Subscription {
    source: SourceId,
    topic: String,
    pipe: Arc<Pipe>,
    link: TopicLinkId,
    /// Asked of the Agent.
    max_rate_hz: Option<f64>,
    rate_hz: f64,
    latency: (Duration, Duration),
    /// `received` at the last measurement.
    measured_received: u64,
    /// Drops already reported in `data.message_dropped`.
    reported: (u64, u64),
}

/// The rate to ask of the Agent for consumers asking `rates`: the highest; unlimited if any
/// is unlimited.
fn combined_rate(rates: &[Option<f64>]) -> Option<f64> {
    rates.iter().try_fold(0.0_f64, |max, rate| rate.map(|r| max.max(r)))
}

/// Loopback addresses (and in-process fake Agents) are Live sources, the rest Remote
/// (spec §8.2).
fn kind_of(address: &str) -> SourceKind {
    if address.starts_with("fake:") {
        return SourceKind::Live;
    }
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = match rest.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => rest.split([':', '/']).next().unwrap_or_default(),
    };
    let loopback = host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if loopback {
        SourceKind::Live
    } else {
        SourceKind::Remote
    }
}

fn source_state(info: &ConnectionInfo) -> DataSourceState {
    let mut capabilities = [SourceCapability::Subscribe, SourceCapability::RateLimit, SourceCapability::Qos].into_iter().collect();
    if let Some(welcome) = &info.welcome {
        let offers = |name: &str| welcome.capabilities.iter().any(|c| c == name);
        let capabilities: &mut std::collections::BTreeSet<_> = &mut capabilities;
        if welcome.permissions.access == Access::ReadWrite {
            capabilities.insert(SourceCapability::Write);
        }
        if welcome.permissions.record && offers("record") {
            capabilities.insert(SourceCapability::Record);
        }
        if offers("metrics") {
            capabilities.insert(SourceCapability::Metrics);
        }
    }
    DataSourceState {
        info: DataSourceInfo {
            id: info.source_id.clone(),
            kind: kind_of(&info.address),
            robot_id: info.welcome.as_ref().map(|w| w.robot_id.clone()),
            clock_domain: ClockDomainId::new(info.source_id.as_str()),
            capabilities,
        },
        online: info.state.has_session(),
        connection: Some(info.state),
        file: None,
    }
}

impl DataEngineImpl {
    pub fn new(deps: DataDeps) -> DataEngineImpl {
        let schemas = Arc::new(SchemaRegistry::new(deps.limits.schemas));
        DataEngineImpl {
            deps,
            ctx: None,
            connections: None,
            sources: BTreeMap::new(),
            files: BTreeMap::new(),
            opening: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
            ids: IdAllocator::new(),
            schemas,
            cache_bytes: Arc::default(),
            over_budget: false,
            measured_at: None,
        }
    }

    fn emit(&self, data: impl crate::broker::EventData) {
        if let Some(ctx) = &self.ctx {
            ctx.emit(data);
        }
    }

    /// Reads the connection's state again.
    fn sync_source(&mut self, source: &SourceId) {
        let Some(connections) = &self.connections else { return };
        let Ok(info) = connections.call(|c, _| c.connection(source)) else { return };
        let state = info.as_ref().map(source_state);
        if self.sources.get(source) == state.as_ref() {
            return;
        }
        match &state {
            Some(state) => {
                self.sources.insert(source.clone(), state.clone());
            }
            None => self.remove_source(source),
        }
        self.emit(DataSourceChanged { source: source.clone(), state });
    }

    /// The connection is gone, and with it its topic links: its subscriptions end (their
    /// consumers get nothing more) and its type definitions are forgotten.
    fn remove_source(&mut self, source: &SourceId) {
        self.sources.remove(source);
        let gone: Vec<SubscriptionId> = self.subscriptions.iter().filter(|(_, s)| s.source == *source).map(|(id, _)| *id).collect();
        for id in gone {
            self.release(id);
        }
        self.schemas.remove_source(source);
    }

    /// Ends a subscription: cancels its network stream and closes the streams of consumers
    /// still holding one (the source went away, the engine stops).
    fn release(&mut self, id: SubscriptionId) {
        let Some(sub) = self.subscriptions.remove(&id) else { return };
        sub.pipe.close_consumers();
        if let Some(connections) = &self.connections {
            let _ = connections.call(|c, _| c.close_topic(sub.link));
        }
        self.emit(SubscriptionRemoved { subscription: id, source: sub.source, topic: sub.topic });
    }

    /// Applies the consumers' rates to the link; releases the subscription without consumers.
    fn refresh(&mut self, id: SubscriptionId) {
        let Some(sub) = self.subscriptions.get_mut(&id) else { return };
        let rates = sub.pipe.prune();
        if rates.is_empty() {
            return self.release(id);
        }
        let rate = combined_rate(&rates);
        if rate != sub.max_rate_hz {
            sub.max_rate_hz = rate;
            if let Some(connections) = &self.connections {
                let _ = connections.call(|c, _| c.set_topic_rate(sub.link, rate));
            }
        }
    }

    /// A file finished opening: it becomes a source, unless the operation ended meanwhile,
    /// the caller may not read the file the path led to (a link, `..`), or the file is
    /// open already.
    fn opened(&mut self, op: Operation, result: Result<OpenedFile, ErrorInfo>) {
        let caller = self.opening.remove(&op.id);
        let Some(ctx) = self.ctx.clone() else { return };
        let opened = match result {
            Ok(opened) => opened,
            Err(error) => {
                ctx.finish_op::<SourceId>(op.id, Err(error));
                return;
            }
        };
        if let Some(Err(denied)) = caller.map(|c| c.require(&fs_read(&opened.path))) {
            ctx.finish_op::<SourceId>(op.id, Err(DataError::Broker(denied).into()));
            return;
        }
        let OpenedFile { path, source, schemas } = opened;
        let id = source.info().id.clone();
        if self.sources.contains_key(&id) {
            ctx.finish_op::<SourceId>(op.id, Err(DataError::AlreadyOpen(id).into()));
            return;
        }
        if op.cancel.is_cancelled() {
            return;
        }
        // Into the Schema Registry only now that it is a source: nothing to undo otherwise.
        for (type_name, text, ty) in schemas {
            self.schemas.insert(&id, &type_name, text, ty);
        }
        let file = FileState { path, channels: source.channels().into(), time_range: source.time_range() };
        let state = DataSourceState { info: source.info().clone(), online: true, connection: None, file: Some(file) };
        self.sources.insert(id.clone(), state.clone());
        self.files.insert(id.clone(), source);
        self.emit(DataSourceChanged { source: id.clone(), state: Some(state) });
        ctx.finish_op(op.id, Ok(id));
    }

    fn find(&self, source: &SourceId, topic: &str) -> Option<SubscriptionId> {
        self.subscriptions.iter().find(|(_, s)| s.source == *source && s.topic == topic).map(|(id, _)| *id)
    }

    fn stats(sub: &Subscription) -> SubscriptionStats {
        SubscriptionStats {
            rate_hz: sub.rate_hz,
            decode_latency_mean: sub.latency.0,
            decode_latency_max: sub.latency.1,
            ..sub.pipe.stats()
        }
    }

    /// The link's failure, if it is stopped: `(error, retrying)`.
    fn link_error(&self, link: TopicLinkId) -> (Option<ErrorInfo>, bool) {
        let status = self.connections.as_ref().and_then(|c| c.call(|c, _| c.topic_status(link)).ok().flatten());
        status.map_or((None, false), |s| (s.error, s.retrying))
    }

    fn measure(&mut self) {
        let now = self.deps.clock.now();
        let elapsed = match self.measured_at {
            Some(at) if now.saturating_sub(at) < METRICS_PERIOD => return,
            Some(at) => now.saturating_sub(at),
            None => {
                self.measured_at = Some(now);
                return;
            }
        };
        self.measured_at = Some(now);
        for sub in self.subscriptions.values_mut() {
            let received = sub.pipe.stats().received;
            sub.rate_hz = (received - sub.measured_received) as f64 / elapsed.as_secs_f64();
            sub.measured_received = received;
            sub.latency = sub.pipe.take_latency().map_or((Duration::ZERO, Duration::ZERO), |l| (l.mean, l.max));
        }
    }

    fn report_drops(&mut self) {
        let mut events = Vec::new();
        for (id, sub) in &mut self.subscriptions {
            let stats = sub.pipe.stats();
            let (agent, studio) = (stats.agent_dropped, stats.studio_dropped);
            if (agent, studio) != sub.reported {
                events.push(MessageDropped {
                    subscription: *id,
                    source: sub.source.clone(),
                    topic: sub.topic.clone(),
                    agent: agent - sub.reported.0,
                    studio: studio - sub.reported.1,
                });
                sub.reported = (agent, studio);
            }
        }
        events.into_iter().for_each(|e| self.emit(e));
    }

    /// Keeps the caches within the memory budget (spec §8.8): beyond it the largest caches
    /// shrink first, and stay shrunk until usage is back under half the budget.
    fn enforce_budget(&mut self) {
        let budget = self.deps.limits.memory_budget;
        let used = self.cache_bytes.load(Ordering::Relaxed);
        if used > budget {
            if !self.over_budget {
                self.over_budget = true;
                self.emit(MemoryBudgetExceeded { used_bytes: used, budget_bytes: budget });
            }
            let mut pipes: Vec<&Arc<Pipe>> = self.subscriptions.values().map(|s| &s.pipe).collect();
            pipes.sort_by_key(|p| std::cmp::Reverse(p.cache_bytes()));
            let mut excess = used - budget;
            for pipe in pipes {
                if excess == 0 {
                    break;
                }
                // Each takes its share of what is left over, the largest first.
                excess = excess.saturating_sub(pipe.shrink_cache(excess));
            }
        } else if self.over_budget && used < budget / 2 {
            self.over_budget = false;
            self.subscriptions.values().for_each(|s| s.pipe.relax_cache());
        }
    }
}

impl Service for DataEngineImpl {
    fn start(&mut self, ctx: &ServiceContext) -> Result<(), ErrorInfo> {
        let connections: ServiceRef<dyn ConnectionService> = ctx.get(&<dyn ConnectionService>::id()).map_err(ErrorInfo::from)?;
        for pattern in ["connection.state_changed", "connection.removed"] {
            ctx.subscribe(pattern);
        }
        let existing: Vec<SourceId> =
            connections.call(|c, _| c.connections().into_iter().map(|i| i.source_id).collect()).map_err(ErrorInfo::from)?;
        self.ctx = Some(ctx.clone());
        self.connections = Some(connections);
        for source in existing {
            self.sync_source(&source);
        }
        Ok(())
    }

    fn stop(&mut self) {
        let ids: Vec<SubscriptionId> = self.subscriptions.keys().copied().collect();
        ids.into_iter().for_each(|id| self.release(id));
        self.connections = None;
        for id in std::mem::take(&mut self.files).into_keys() {
            self.sources.remove(&id);
            self.schemas.remove_source(&id);
        }
    }

    fn on_event(&mut self, event: &Event) {
        if let Some(e) = event.data::<ConnectionStateChanged>() {
            self.sync_source(&e.source.clone());
        } else if let Some(e) = event.data::<ConnectionRemoved>() {
            self.sync_source(&e.source.clone());
        }
    }
}

impl DataEngine for DataEngineImpl {
    fn sources(&self) -> Vec<DataSourceState> {
        self.sources.values().cloned().collect()
    }

    fn source(&self, source: &SourceId) -> Option<DataSourceState> {
        self.sources.get(source).cloned()
    }

    fn open_file(&mut self, caller: &Caller, path: PathBuf) -> Result<OpId, DataError> {
        // Checked on the path as written (made absolute, `..` folded) and again, once
        // opened, on the file it led to.
        caller.require(&fs_read(&normalize(&path))).map_err(DataError::Broker)?;
        let (Some(files), Some(ctx)) = (self.deps.files.clone(), self.ctx.as_ref()) else { return Err(DataError::NoFiles) };
        let op = ctx.begin_op(caller, None).map_err(DataError::Broker)?;
        self.opening.insert(op.id, caller.clone());
        let (id, job_op) = (op.id, op);
        execute_once(files.pool.as_ref(), move || {
            // A reader bug only fails this operation.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| open_file(&files.open, &path)))
                .unwrap_or_else(|_| Err(ErrorInfo::new(ErrorCode::Internal, "the file could not be read")));
            (files.post)(DataMsg(Box::new(Msg::Opened { op: job_op, result })));
        });
        Ok(id)
    }

    fn close_source(&mut self, source: &SourceId) -> Result<(), DataError> {
        if self.files.remove(source).is_none() {
            let known = self.sources.contains_key(source);
            return Err(if known { DataError::NotAFile(source.clone()) } else { DataError::UnknownSource(source.clone()) });
        }
        self.remove_source(source);
        self.emit(DataSourceChanged { source: source.clone(), state: None });
        Ok(())
    }

    fn handle(&mut self, msg: DataMsg) {
        match *msg.0 {
            Msg::Opened { op, result } => self.opened(op, result),
        }
    }

    fn subscribe(&mut self, caller: &Caller, request: StreamRequest) -> Result<StreamHandle<Arc<MessageEnvelope>>, DataError> {
        if !self.sources.contains_key(&request.source) {
            return Err(DataError::UnknownSource(request.source));
        }
        if self.files.contains_key(&request.source) {
            return Err(DataError::NotLive(request.source));
        }
        if request.max_rate_hz.is_some_and(|r| !(r.is_finite() && r > 0.0)) {
            return Err(DataError::InvalidRate);
        }
        let existing = self.find(&request.source, &request.topic);
        if let Some(id) = existing {
            // Consumers that went away do not count (nor keep the rate up).
            self.refresh(id);
        }
        let existing = existing.filter(|id| self.subscriptions.contains_key(id));
        if existing.is_none() && self.subscriptions.len() >= self.deps.limits.subscriptions {
            return Err(DataError::TooManySubscriptions);
        }
        let ctx = self.ctx.as_ref().ok_or_else(|| DataError::UnknownSource(request.source.clone()))?;
        let wake = Arc::clone(&request.wake);
        let (handle, sender) = ctx.open_stream(caller, &request.topic, request.capacity, move || wake()).map_err(DataError::Broker)?;
        let consumer = Consumer { stream: handle.id(), sender, max_rate_hz: request.max_rate_hz, dropped: 0 };
        let id = match existing {
            Some(id) => id,
            None => {
                let limits = self.deps.limits;
                let pipe = Pipe::new(
                    request.source.clone(),
                    request.topic.clone(),
                    Arc::clone(&self.deps.decode),
                    Arc::clone(&self.schemas),
                    limits.input_queue,
                    limits.cache,
                    Arc::clone(&self.cache_bytes),
                );
                let link_request = TopicLinkRequest {
                    source: request.source.clone(),
                    topic: request.topic.clone(),
                    max_rate_hz: consumer.max_rate_hz,
                    sink: pipe.sink(),
                };
                let connections = self.connections.as_ref().ok_or_else(|| DataError::UnknownSource(request.source.clone()))?;
                let link = connections
                    .call(|c, caller| c.open_topic(caller, link_request))
                    .map_err(DataError::Broker)?
                    .map_err(DataError::Connection)?;
                let id = self.ids.allocate();
                self.subscriptions.insert(
                    id,
                    Subscription {
                        source: request.source.clone(),
                        topic: request.topic.clone(),
                        pipe,
                        link,
                        max_rate_hz: consumer.max_rate_hz,
                        rate_hz: 0.0,
                        latency: (Duration::ZERO, Duration::ZERO),
                        measured_received: 0,
                        reported: (0, 0),
                    },
                );
                self.emit(SubscriptionCreated { subscription: id, source: request.source, topic: request.topic });
                id
            }
        };
        self.subscriptions[&id].pipe.add_consumer(consumer);
        self.refresh(id);
        Ok(handle)
    }

    fn stream_status(&self, stream: StreamId) -> Option<StreamStatus> {
        let (id, sub, dropped) = self.subscriptions.iter().find_map(|(id, s)| s.pipe.consumer_dropped(stream).map(|d| (*id, s, d)))?;
        let (error, retrying) = self.link_error(sub.link);
        Some(StreamStatus {
            subscription: id,
            source: sub.source.clone(),
            topic: sub.topic.clone(),
            dropped,
            stats: DataEngineImpl::stats(sub),
            error,
            retrying,
        })
    }

    fn subscriptions(&self) -> Vec<SubscriptionInfo> {
        self.subscriptions
            .iter()
            .map(|(id, sub)| SubscriptionInfo {
                id: *id,
                source: sub.source.clone(),
                topic: sub.topic.clone(),
                consumers: sub.pipe.consumer_count(),
                max_rate_hz: sub.max_rate_hz,
                type_name: sub.pipe.type_name(),
                stats: DataEngineImpl::stats(sub),
                error: self.link_error(sub.link).0,
            })
            .collect()
    }

    fn schema(&self, source: &SourceId, type_name: &str) -> Option<Arc<MessageType>> {
        self.schemas.get(source, type_name)
    }

    fn cached(&self, source: &SourceId, topic: &str) -> Vec<Arc<MessageEnvelope>> {
        self.find(source, topic).map(|id| self.subscriptions[&id].pipe.cached()).unwrap_or_default()
    }

    fn memory(&self) -> MemoryUsage {
        MemoryUsage {
            used_bytes: self.cache_bytes.load(Ordering::Relaxed),
            budget_bytes: self.deps.limits.memory_budget,
            over_budget: self.over_budget,
        }
    }

    fn tick(&mut self) {
        let ids: Vec<SubscriptionId> = self.subscriptions.keys().copied().collect();
        ids.into_iter().for_each(|id| self.refresh(id));
        self.measure();
        self.report_drops();
        self.enforce_budget();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_rate_wins_and_unlimited_beats_all() {
        assert_eq!(combined_rate(&[Some(10.0), Some(50.0)]), Some(50.0));
        assert_eq!(combined_rate(&[Some(10.0), None]), None);
        assert_eq!(combined_rate(&[]), Some(0.0));
    }

    #[test]
    fn loopback_addresses_are_live_sources() {
        for live in ["http://127.0.0.1:50151", "localhost", "https://[::1]:1", "127.0.0.2", "fake:robot1.json"] {
            assert_eq!(kind_of(live), SourceKind::Live, "{live}");
        }
        for remote in ["http://10.0.0.5:50151", "robot.local", "https://[fe80::1]:1", "r1"] {
            assert_eq!(kind_of(remote), SourceKind::Remote, "{remote}");
        }
    }
}
