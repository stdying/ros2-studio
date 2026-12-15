//! ConnectionService: the Agent connections and their state machines (spec §13.4).
//!
//! Background work (`hello`, Graph, heartbeats, topic links) runs on the tokio runtime;
//! results come back as [`ConnectionMsg`]s, stamped with the connection and request
//! generations they were started under (spec §7.2), and are dropped when stale. Topic data
//! goes from the link's task straight to the Data Engine's sink ([`stream`]).

mod graph;
mod list;
mod stream;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::broker::{Caller, Interface, Service, ServiceContext, ServiceDescriptor};
use crate::clock::{post_after, Clock, TimerId};
use crate::error::{ErrorCode, ErrorInfo};
use crate::interfaces::connection::{
    ConnectionError, ConnectionInfo, ConnectionMsg, ConnectionRemoved, ConnectionService, ConnectionState, ConnectionStateChanged,
    ConnectionTarget, GraphChanged, LinkFactory, Msg, SubscriptionFailed, TopicLinkRequest, TopicLinkStatus,
};
use crate::model::{Capability, IdAllocator, Provider, ServiceId, SourceId, TopicLinkId};
use crate::port::{GraphSnapshot, HeartbeatSample, Hello, LinkError, RosLink, Welcome, PROTOCOL_VERSION};
use crate::task::{spawn_async, ConnectionGeneration, Poster, RequestGeneration, Stamp};
use crate::wake::WakeQueue;
use graph::WatchItem;
use stream::{Gate, StreamTask};

pub use graph::DELTA_QUEUE;
pub use list::ConnectionList;

/// The first retry delay; doubled per failed attempt up to [`BACKOFF_MAX`].
pub const BACKOFF_START: Duration = Duration::from_secs(1);
pub const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// `RESYNC_REQUIRED` answers in a row (without a Graph delta applied in between) after
/// which the session counts as failed and backs off, instead of refetching forever.
pub const MAX_RESYNCS: u32 = 3;

/// What the service needs from the app.
#[derive(Clone)]
pub struct ConnectionDeps {
    pub runtime: tokio::runtime::Handle,
    pub clock: Arc<dyn Clock>,
    pub post: Poster<ConnectionMsg>,
    pub links: LinkFactory,
    /// Sent in `Hello`.
    pub client_id: String,
}

/// The descriptor to register [`ConnectionServiceImpl`] under.
pub fn descriptor() -> ServiceDescriptor {
    ServiceDescriptor {
        id: ServiceId::new("connection"),
        interface: <dyn ConnectionService>::id(),
        provider: Provider::Builtin,
        requires: vec![],
        depends_on: vec![],
    }
}

/// The delay before retry number `attempt` (1-based).
pub fn backoff(attempt: u32) -> Duration {
    BACKOFF_START.saturating_mul(1u32 << attempt.saturating_sub(1).min(16)).min(BACKOFF_MAX)
}

pub struct ConnectionServiceImpl {
    deps: ConnectionDeps,
    ctx: Option<ServiceContext>,
    connections: BTreeMap<SourceId, Connection>,
    links: BTreeMap<TopicLinkId, TopicLink>,
    link_ids: IdAllocator<TopicLinkId>,
}

struct Connection {
    target: ConnectionTarget,
    link: Arc<dyn RosLink>,
    state: ConnectionState,
    welcome: Option<Welcome>,
    last_error: Option<ErrorInfo>,
    attempts: u32,
    retry_in: Option<Duration>,
    generation: ConnectionGeneration,
    hello: RequestGeneration,
    /// The Graph snapshot and its watch.
    graph_request: RequestGeneration,
    graph_stamp: Option<Stamp>,
    heartbeat: RequestGeneration,
    /// The topic links' streams of this session.
    streams: RequestGeneration,
    streams_stamp: Option<Stamp>,
    /// The retry or the next heartbeat.
    timer: Option<TimerId>,
    /// Shared with readers of [`ConnectionService::graph`]; deltas copy it only if one
    /// still holds it.
    graph: Option<Arc<GraphSnapshot>>,
    /// Deltas of the current Graph watch (see [`graph`]).
    graph_queue: Option<WakeQueue<WatchItem>>,
    clock_offset_ns: Arc<AtomicI64>,
    /// Set by the session's first heartbeat; the topic streams start then, so that no
    /// message is mapped onto the timeline with a made-up offset (spec §8.3).
    clock_offset_known: bool,
    /// `RESYNC_REQUIRED` answers since the last applied delta (see [`MAX_RESYNCS`]).
    resyncs: u32,
    /// The last session failed on resyncs: a Graph snapshot alone does not prove the next
    /// one healthy, so the backoff only starts over once a delta is applied.
    resync_failed: bool,
}

struct TopicLink {
    source: SourceId,
    topic: String,
    max_rate_hz: Option<f64>,
    gate: Arc<Gate>,
    /// Counts the streams opened (see `TopicDelivery::epoch`).
    epoch: u64,
    /// Cancels the running stream.
    cancel: Option<CancellationToken>,
    /// Why the link stopped. A refusal (permission, unknown topic) stays; a passing
    /// failure (`transient`) is retried within the session and cleared by the next one.
    error: Option<ErrorInfo>,
    transient: bool,
    /// Passing failures in a row, for the retry backoff.
    failures: u32,
    /// A session subscribed the topic before (see `StreamTask::subscribed_once`).
    subscribed_once: Arc<AtomicBool>,
}

impl TopicLink {
    /// Stops the running stream, if any; its sink gets nothing more from it.
    fn stop(&mut self) {
        self.gate.close();
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
    }
}

impl ConnectionServiceImpl {
    pub fn new(deps: ConnectionDeps) -> ConnectionServiceImpl {
        ConnectionServiceImpl { deps, ctx: None, connections: BTreeMap::new(), links: BTreeMap::new(), link_ids: IdAllocator::new() }
    }

    fn info(connection: &Connection) -> ConnectionInfo {
        ConnectionInfo {
            source_id: connection.target.source_id.clone(),
            address: connection.target.address.clone(),
            state: connection.state,
            welcome: connection.welcome.clone(),
            last_error: connection.last_error.clone(),
            attempts: connection.attempts,
            retry_in: connection.retry_in,
            clock_offset_ns: connection.clock_offset_known.then(|| connection.clock_offset_ns.load(Ordering::Relaxed)),
            generation: connection.generation.current(),
        }
    }
}

/// The service's operations on one connection, with what they need besides it.
struct Machine<'a> {
    deps: &'a ConnectionDeps,
    ctx: Option<&'a ServiceContext>,
    links: &'a mut BTreeMap<TopicLinkId, TopicLink>,
}

impl Machine<'_> {
    fn transition(&self, c: &mut Connection, state: ConnectionState, error: Option<ErrorInfo>) {
        let previous = c.state;
        c.state = state;
        if error.is_some() || state == ConnectionState::Live {
            c.last_error = error.clone();
        }
        if previous != state {
            if let Some(ctx) = self.ctx {
                ctx.emit(ConnectionStateChanged { source: c.target.source_id.clone(), previous, state, error });
            }
        }
    }

    fn cancel_timer(&self, c: &mut Connection) {
        if let Some(timer) = c.timer.take() {
            self.deps.clock.cancel(timer);
        }
    }

    /// Ends the session's work without a new generation: requests are cancelled and the
    /// topic links let nothing through until the next session opens them.
    fn end_session(&mut self, c: &mut Connection) {
        self.cancel_timer(c);
        c.hello.cancel();
        c.graph_request.cancel();
        c.graph_stamp = None;
        c.graph_queue = None;
        c.heartbeat.cancel();
        c.streams.cancel();
        c.streams_stamp = None;
        for link in self.links.values_mut().filter(|l| l.source == c.target.source_id) {
            link.stop();
        }
        // The offset belongs to the session: none is known until the next one measures it.
        c.clock_offset_known = false;
    }

    /// `Connecting` under a new connection generation.
    fn attempt(&mut self, c: &mut Connection) {
        self.end_session(c);
        c.generation.bump();
        c.retry_in = None;
        c.resyncs = 0;
        self.transition(c, ConnectionState::Connecting, None);
        let stamp = c.hello.bump(&c.generation);
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            client_id: self.deps.client_id.clone(),
            token: c.target.token.clone(),
            previous_session: c.welcome.as_ref().map(|w| w.session_id.clone()),
        };
        let (link, source) = (Arc::clone(&c.link), c.target.source_id.clone());
        spawn_async(
            &self.deps.runtime,
            c.hello.token().clone(),
            Arc::clone(&self.deps.post),
            async move { link.hello(hello).await },
            move |result| ConnectionMsg::from(Msg::Hello { source, stamp, result }),
        );
    }

    /// A session failed or broke: `Incompatible` / `Unauthorized`, or `Reconnecting` with
    /// the next backoff delay.
    fn fail(&mut self, c: &mut Connection, error: LinkError) {
        self.end_session(c);
        let info = ErrorInfo::from(error.clone());
        match error {
            LinkError::Incompatible { .. } => self.transition(c, ConnectionState::Incompatible, Some(info)),
            LinkError::Unauthenticated | LinkError::PermissionDenied => self.transition(c, ConnectionState::Unauthorized, Some(info)),
            _ => {
                c.attempts += 1;
                let delay = backoff(c.attempts);
                c.retry_in = Some(delay);
                let msg = ConnectionMsg::from(Msg::Retry { source: c.target.source_id.clone(), generation: c.generation.current() });
                c.timer = Some(post_after(self.deps.clock.as_ref(), delay, Arc::clone(&self.deps.post), msg));
                self.transition(c, ConnectionState::Reconnecting, Some(info));
            }
        }
    }

    fn welcomed(&mut self, c: &mut Connection, welcome: Welcome) {
        if welcome.protocol_version.major != PROTOCOL_VERSION.major {
            return self.fail(c, LinkError::Incompatible { agent: welcome.protocol_version });
        }
        c.welcome = Some(welcome);
        self.transition(c, ConnectionState::Syncing, None);
        self.fetch_graph(c);
        self.heartbeat(c);
        c.streams_stamp = Some(c.streams.bump(&c.generation));
        // The topic links start with the first heartbeat (`heartbeat_received`).
    }

    /// Opens the session's topic links, skipping those refused for good.
    fn start_streams(&mut self, c: &Connection) {
        let source = &c.target.source_id;
        let ids: Vec<TopicLinkId> = self.links.iter().filter(|(_, l)| l.source == *source).map(|(id, _)| *id).collect();
        for id in ids {
            let link = self.links.get_mut(&id).expect("listed above");
            // A new session tries again what failed for a passing reason.
            if link.transient {
                (link.error, link.transient, link.failures) = (None, false, 0);
            }
            if link.error.is_none() {
                self.start_stream(c, id);
            }
        }
    }

    /// Links that failed because the Agent did not know their topic (yet: it restarted) and
    /// whose topic is in the Graph now are opened at once instead of after their backoff.
    /// Other passing failures (limits, deadlines) keep their backoff.
    fn retry_appeared(&mut self, c: &Connection, appeared: &BTreeSet<&str>) {
        if c.streams_stamp.is_none() || !c.clock_offset_known {
            return;
        }
        let source = &c.target.source_id;
        let due: Vec<TopicLinkId> = self
            .links
            .iter()
            .filter(|(_, l)| {
                let not_found = l.error.as_ref().is_some_and(|e| e.code == ErrorCode::NotFound);
                l.source == *source && l.transient && not_found && appeared.contains(l.topic.as_str())
            })
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.stream_retry(c, id, None);
        }
    }

    /// The Agent asked for a new snapshot; after too many times in a row the session fails.
    fn resync(&mut self, c: &mut Connection) {
        c.resyncs += 1;
        if c.resyncs > MAX_RESYNCS {
            c.resync_failed = true;
            return self.fail(c, LinkError::ResyncRequired);
        }
        self.refetch(c);
    }

    /// Back to `Syncing` for a new snapshot. Not counted as a resync when Studio lost the
    /// deltas itself (the queue overflowed): that is no fault of the Agent's.
    fn refetch(&mut self, c: &mut Connection) {
        self.transition(c, ConnectionState::Syncing, None);
        self.fetch_graph(c);
    }

    fn fetch_graph(&self, c: &mut Connection) {
        let stamp = c.graph_request.bump(&c.generation);
        c.graph_stamp = Some(stamp);
        c.graph_queue = None;
        let (link, source) = (Arc::clone(&c.link), c.target.source_id.clone());
        spawn_async(
            &self.deps.runtime,
            c.graph_request.token().clone(),
            Arc::clone(&self.deps.post),
            async move { link.get_graph().await },
            move |result| ConnectionMsg::from(Msg::Graph { source, stamp, result }),
        );
    }

    /// `Live` once the snapshot is in; Graph changes follow from its cursor, through a
    /// bounded queue that wakes the service once ([`graph`]).
    fn graph_received(&mut self, c: &mut Connection, snapshot: GraphSnapshot) {
        let cursor = snapshot.cursor;
        let present: BTreeSet<&str> = snapshot.topics.iter().map(|t| t.name.as_str()).collect();
        self.retry_appeared(c, &present);
        c.graph = Some(Arc::new(snapshot));
        let Some(stamp) = c.graph_stamp else { return };
        let (post, source) = (Arc::clone(&self.deps.post), c.target.source_id.clone());
        let queue = WakeQueue::new(DELTA_QUEUE, move || post(ConnectionMsg::from(Msg::GraphWake { source: source.clone(), stamp })));
        c.graph_queue = Some(queue.clone());
        let (token, link) = (c.graph_request.token().clone(), Arc::clone(&c.link));
        self.deps.runtime.spawn(async move {
            let watch = async {
                let mut stream = match link.watch_graph(cursor).await {
                    Ok(stream) => stream,
                    Err(error) => return queue.push(WatchItem::Failed(error)),
                };
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(delta) => queue.push(WatchItem::Delta(delta)),
                        Err(error) => return queue.push(WatchItem::Failed(error)),
                    }
                }
                queue.push(WatchItem::Ended);
            };
            token.run_until_cancelled(watch).await;
        });
        if !c.resync_failed {
            c.attempts = 0;
        }
        self.graph_changed(c);
        self.transition(c, ConnectionState::Live, None);
    }

    fn graph_changed(&self, c: &Connection) {
        if let (Some(ctx), Some(graph)) = (self.ctx, c.graph.as_ref()) {
            ctx.emit(GraphChanged { source: c.target.source_id.clone(), cursor: graph.cursor });
        }
    }

    /// Applies the queued deltas. Lost ones (the queue overflowed) make the snapshot be
    /// fetched again; the end of the watch fails the session (or resyncs).
    ///
    /// Drained here in `handle`, not in a per-frame `tick()` as topic data is: Graph deltas
    /// are control data, coalesced by the Agent (50 ms) and few, and the connection state
    /// depends on them; the queue only bounds them (spec §8.8).
    fn graph_woken(&mut self, c: &mut Connection) {
        let Some(drained) = c.graph_queue.as_ref().map(WakeQueue::drain) else { return };
        let (mut applied, mut end) = (false, None);
        let mut appeared = BTreeSet::new();
        for item in drained.items {
            match item {
                WatchItem::Delta(delta) => {
                    if let (0, Some(graph)) = (drained.dropped, c.graph.as_mut()) {
                        appeared.extend(delta.topics_changed.iter().map(|t| t.name.clone()));
                        graph::apply(Arc::make_mut(graph), delta);
                        applied = true;
                    }
                }
                WatchItem::Failed(error) => {
                    end = Some(error);
                    break;
                }
                WatchItem::Ended => {
                    end = Some(LinkError::Unavailable);
                    break;
                }
            }
        }
        if applied {
            c.resyncs = 0;
            if c.resync_failed {
                (c.resync_failed, c.attempts) = (false, 0);
            }
            self.graph_changed(c);
            self.retry_appeared(c, &appeared.iter().map(String::as_str).collect());
        }
        match end {
            Some(LinkError::ResyncRequired) => self.resync(c),
            Some(error) => self.fail(c, error),
            None if drained.dropped > 0 => self.refetch(c),
            None => {}
        }
    }

    fn heartbeat(&self, c: &mut Connection) {
        let stamp = c.heartbeat.bump(&c.generation);
        let (link, source) = (Arc::clone(&c.link), c.target.source_id.clone());
        spawn_async(
            &self.deps.runtime,
            c.heartbeat.token().clone(),
            Arc::clone(&self.deps.post),
            async move { link.heartbeat().await },
            move |result| ConnectionMsg::from(Msg::Heartbeat { source, stamp, result }),
        );
    }

    fn heartbeat_received(&mut self, c: &mut Connection, sample: HeartbeatSample) {
        // NTP-style: the Agent's clock minus ours, assuming symmetric delays.
        let offset = ((sample.agent_receive_ns - sample.client_send_ns) + (sample.agent_send_ns - sample.client_receive_ns)) / 2;
        c.clock_offset_ns.store(offset, Ordering::Relaxed);
        if !c.clock_offset_known {
            c.clock_offset_known = true;
            self.start_streams(c);
        }
        let interval = c.welcome.as_ref().map_or(Duration::from_secs(1), |w| w.heartbeat_interval);
        let msg = ConnectionMsg::from(Msg::HeartbeatDue { source: c.target.source_id.clone(), generation: c.generation.current() });
        self.cancel_timer(c);
        c.timer = Some(post_after(self.deps.clock.as_ref(), interval, Arc::clone(&self.deps.post), msg));
    }

    /// Opens (or reopens) topic link `id` on the session, as a new epoch.
    fn start_stream(&mut self, c: &Connection, id: TopicLinkId) {
        let Some(stamp) = c.streams_stamp else { return };
        let Some(link) = self.links.get_mut(&id) else { return };
        link.stop();
        link.epoch += 1;
        let epoch = link.epoch;
        link.gate.open(stamp, epoch);
        let token = c.streams.token().child_token();
        link.cancel = Some(token.clone());
        let task = StreamTask {
            link: Arc::clone(&c.link),
            topic: link.topic.clone(),
            max_rate_hz: link.max_rate_hz,
            stamp,
            epoch,
            gate: Arc::clone(&link.gate),
            clock_offset_ns: Arc::clone(&c.clock_offset_ns),
            subscribed_once: Arc::clone(&link.subscribed_once),
        };
        let (post, source) = (Arc::clone(&self.deps.post), c.target.source_id.clone());
        self.deps.runtime.spawn(async move {
            if let Some(error) = token.run_until_cancelled(task.run()).await {
                post(ConnectionMsg::from(Msg::StreamEnded { source, stamp, link: id, epoch, error }));
            }
        });
    }

    fn stream_ended(&mut self, c: &mut Connection, id: TopicLinkId, epoch: u64, error: LinkError) {
        // The end of a stream already replaced (a new rate, a retry) changes nothing.
        if self.links.get(&id).is_none_or(|l| l.epoch != epoch || l.cancel.is_none()) {
            return;
        }
        // The connection or session is gone: the whole connection fails and retries.
        if matches!(error, LinkError::Unavailable | LinkError::Unauthenticated | LinkError::Incompatible { .. }) {
            return self.fail(c, error);
        }
        // Otherwise only this stream stops; the connection goes on (retrying the whole
        // connection would subscribe everything again and hit the same refusal). A refusal
        // (permission, unknown topic, bad request) stays; anything else (a limit such as the
        // number of subscriptions, a deadline, an Agent error) is retried with backoff.
        let Some(stamp) = c.streams_stamp else { return };
        if let Some(s) = self.links.get_mut(&id) {
            // A topic subscribed before and now unknown: the Agent most likely restarted and has
            // not discovered it again yet, so it is retried as well.
            let refused = match error {
                LinkError::NotFound => !s.subscribed_once.load(Ordering::Relaxed),
                LinkError::PermissionDenied | LinkError::InvalidArgument | LinkError::Unimplemented => true,
                _ => false,
            };
            let transient = !refused;
            let info = ErrorInfo::from(error);
            s.stop();
            s.error = Some(info.clone());
            s.transient = transient;
            if transient {
                s.failures += 1;
                let msg = ConnectionMsg::from(Msg::StreamRetry { source: c.target.source_id.clone(), stamp, link: id, epoch });
                // Not cancelled: a retry of an ended session is dropped by its stamp, one of an
                // earlier failure by its epoch.
                let _ = post_after(self.deps.clock.as_ref(), backoff(s.failures), Arc::clone(&self.deps.post), msg);
            }
            if let Some(ctx) = self.ctx {
                ctx.emit(SubscriptionFailed {
                    source: s.source.clone(),
                    link: id,
                    topic: s.topic.clone(),
                    error: info,
                    retrying: transient,
                });
            }
        }
    }

    /// A transiently failed link is due: open it again if the session is still the same and
    /// it has not been reopened since `epoch` failed (`None`: reopen now).
    fn stream_retry(&mut self, c: &Connection, id: TopicLinkId, epoch: Option<u64>) {
        let Some(link) = self.links.get_mut(&id).filter(|l| l.transient && epoch.is_none_or(|e| e == l.epoch)) else { return };
        (link.error, link.transient) = (None, false);
        self.start_stream(c, id);
    }
}

impl Service for ConnectionServiceImpl {
    fn start(&mut self, ctx: &ServiceContext) -> Result<(), ErrorInfo> {
        self.ctx = Some(ctx.clone());
        Ok(())
    }

    fn stop(&mut self) {
        let sources: Vec<SourceId> = self.connections.keys().cloned().collect();
        for source in sources {
            let _ = self.disconnect(&source);
        }
    }
}

impl ConnectionService for ConnectionServiceImpl {
    fn connect(&mut self, target: ConnectionTarget) -> Result<(), ConnectionError> {
        if self.connections.contains_key(&target.source_id) {
            return Err(ConnectionError::AlreadyExists(target.source_id));
        }
        let link = (self.deps.links)(&target).map_err(ConnectionError::Link)?;
        let source = target.source_id.clone();
        let connection = Connection {
            target,
            link,
            state: ConnectionState::Disconnected,
            welcome: None,
            last_error: None,
            attempts: 0,
            retry_in: None,
            generation: ConnectionGeneration::default(),
            hello: RequestGeneration::default(),
            graph_request: RequestGeneration::default(),
            graph_stamp: None,
            heartbeat: RequestGeneration::default(),
            streams: RequestGeneration::default(),
            streams_stamp: None,
            timer: None,
            graph: None,
            graph_queue: None,
            clock_offset_ns: Arc::new(AtomicI64::new(0)),
            clock_offset_known: false,
            resyncs: 0,
            resync_failed: false,
        };
        self.connections.insert(source.clone(), connection);
        self.reconnect(&source)
    }

    fn reconnect(&mut self, source: &SourceId) -> Result<(), ConnectionError> {
        let Self { deps, ctx, connections, links, .. } = self;
        let c = connections.get_mut(source).ok_or_else(|| ConnectionError::UnknownSource(source.clone()))?;
        (c.attempts, c.resync_failed) = (0, false);
        Machine { deps, ctx: ctx.as_ref(), links }.attempt(c);
        Ok(())
    }

    fn disconnect(&mut self, source: &SourceId) -> Result<(), ConnectionError> {
        let Self { deps, ctx, connections, links, .. } = self;
        let c = connections.get_mut(source).ok_or_else(|| ConnectionError::UnknownSource(source.clone()))?;
        let mut machine = Machine { deps, ctx: ctx.as_ref(), links };
        machine.end_session(c);
        c.retry_in = None;
        machine.transition(c, ConnectionState::Disconnected, None);
        Ok(())
    }

    fn remove(&mut self, source: &SourceId) -> Result<(), ConnectionError> {
        self.disconnect(source)?;
        self.connections.remove(source);
        self.links.retain(|_, l| l.source != *source);
        if let Some(ctx) = &self.ctx {
            ctx.emit(ConnectionRemoved { source: source.clone() });
        }
        Ok(())
    }

    fn connections(&self) -> Vec<ConnectionInfo> {
        self.connections.values().map(ConnectionServiceImpl::info).collect()
    }

    fn connection(&self, source: &SourceId) -> Option<ConnectionInfo> {
        self.connections.get(source).map(ConnectionServiceImpl::info)
    }

    fn graph(&self, source: &SourceId) -> Option<Arc<GraphSnapshot>> {
        self.connections.get(source)?.graph.clone()
    }

    fn open_topic(&mut self, caller: &Caller, request: TopicLinkRequest) -> Result<TopicLinkId, ConnectionError> {
        if !self.connections.contains_key(&request.source) {
            return Err(ConnectionError::UnknownSource(request.source));
        }
        caller.require(&Capability::DataRead(request.topic.clone())).map_err(ConnectionError::Broker)?;
        let id = self.link_ids.allocate();
        self.links.insert(
            id,
            TopicLink {
                source: request.source.clone(),
                topic: request.topic,
                max_rate_hz: request.max_rate_hz,
                gate: Arc::new(Gate::new(request.sink)),
                epoch: 0,
                cancel: None,
                error: None,
                transient: false,
                failures: 0,
                subscribed_once: Arc::new(AtomicBool::new(false)),
            },
        );
        let Self { deps, ctx, connections, links, .. } = self;
        let c = &connections[&request.source];
        if c.state.has_session() && c.clock_offset_known {
            Machine { deps, ctx: ctx.as_ref(), links }.start_stream(c, id);
        }
        Ok(id)
    }

    fn set_topic_rate(&mut self, id: TopicLinkId, max_rate_hz: Option<f64>) -> Result<(), ConnectionError> {
        let link = self.links.get_mut(&id).ok_or(ConnectionError::UnknownLink(id))?;
        if link.max_rate_hz == max_rate_hz {
            return Ok(());
        }
        link.max_rate_hz = max_rate_hz;
        // Only a running stream is subscribed again; a stopped one takes the rate when it opens.
        if link.cancel.is_none() {
            return Ok(());
        }
        let source = link.source.clone();
        let Self { deps, ctx, connections, links, .. } = self;
        if let Some(c) = connections.get(&source) {
            Machine { deps, ctx: ctx.as_ref(), links }.start_stream(c, id);
        }
        Ok(())
    }

    fn close_topic(&mut self, id: TopicLinkId) {
        if let Some(mut link) = self.links.remove(&id) {
            link.stop();
        }
    }

    fn topic_status(&self, id: TopicLinkId) -> Option<TopicLinkStatus> {
        let link = self.links.get(&id)?;
        Some(TopicLinkStatus {
            source: link.source.clone(),
            topic: link.topic.clone(),
            max_rate_hz: link.max_rate_hz,
            error: link.error.clone(),
            retrying: link.transient,
        })
    }

    fn handle(&mut self, msg: ConnectionMsg) {
        let msg = *msg.0;
        let Self { deps, ctx, connections, links, .. } = self;
        let Some(c) = connections.get_mut(msg.source()) else { return };
        let mut machine = Machine { deps, ctx: ctx.as_ref(), links };
        match msg {
            Msg::Hello { stamp, result, .. } => {
                if !c.hello.is_current(&c.generation, stamp) || c.state != ConnectionState::Connecting {
                    return;
                }
                match result {
                    Ok(welcome) => machine.welcomed(c, welcome),
                    Err(error) => machine.fail(c, error),
                }
            }
            Msg::Graph { stamp, result, .. } => {
                if !c.graph_request.is_current(&c.generation, stamp) || c.state != ConnectionState::Syncing {
                    return;
                }
                match result {
                    Ok(snapshot) => machine.graph_received(c, snapshot),
                    Err(LinkError::ResyncRequired) => machine.resync(c),
                    Err(error) => machine.fail(c, error),
                }
            }
            Msg::GraphWake { stamp, .. } => {
                if !c.graph_request.is_current(&c.generation, stamp) {
                    return;
                }
                if c.state == ConnectionState::Live {
                    machine.graph_woken(c);
                } else if let Some(queue) = &c.graph_queue {
                    // Drained all the same, so that the queue wakes again.
                    queue.drain();
                }
            }
            Msg::Heartbeat { stamp, result, .. } => {
                if !c.heartbeat.is_current(&c.generation, stamp) || !c.state.has_session() {
                    return;
                }
                match result {
                    Ok(sample) => machine.heartbeat_received(c, sample),
                    Err(error) => machine.fail(c, error),
                }
            }
            Msg::HeartbeatDue { generation, .. } => {
                if generation == c.generation.current() && c.state.has_session() {
                    c.timer = None;
                    machine.heartbeat(c);
                }
            }
            Msg::Retry { generation, .. } => {
                if generation == c.generation.current() && c.state == ConnectionState::Reconnecting {
                    c.timer = None;
                    machine.attempt(c);
                }
            }
            Msg::StreamEnded { stamp, link, epoch, error, .. } => {
                if c.streams_stamp == Some(stamp) && c.state.has_session() {
                    machine.stream_ended(c, link, epoch, error);
                }
            }
            Msg::StreamRetry { stamp, link, epoch, .. } => {
                if c.streams_stamp == Some(stamp) && c.state.has_session() {
                    machine.stream_retry(c, link, Some(epoch));
                }
            }
        }
    }
}
