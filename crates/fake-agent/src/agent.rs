//! The fake Agent: a `RosLink` backed by in-memory state that tests and scripts change
//! through a synchronous control API.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use ros2studio_application::clock::{Clock, SystemClock};
use ros2studio_application::model::{RobotId, Secret};
use ros2studio_application::port::{
    Access, AgentLimits, BoxFuture, BoxStream, DefinitionEncoding, Endpoint, EventStream, GraphAction, GraphDelta, GraphNode,
    GraphRosService, GraphSnapshot, GraphTopic, HeartbeatSample, Hello, LinkError, MessageBatch, Permissions, ProtocolVersion, RawMessage,
    RosLink, SubscribeRequest, SubscriptionEvent, TypeDefinition, Welcome, PROTOCOL_VERSION,
};
use ros2studio_domain::cdr::{encode, json};
use ros2studio_domain::msgdef::{TypeName, TypeRegistry};
use tokio::sync::mpsc;

use crate::FakeError;

/// Messages a subscription or Graph watch buffers before the oldest are dropped.
const STREAM_CAPACITY: usize = 1024;
/// Graph deltas kept for `watch_graph` from an older cursor.
const HISTORY: usize = 256;

/// A `RosLink` call, for [`FakeAgent::fail_next`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Call {
    Hello,
    Heartbeat,
    GetGraph,
    WatchGraph,
    GetTypeDefinition,
    Subscribe,
}

struct Subscription {
    topic: String,
    max_rate_hz: Option<f64>,
    sender: mpsc::Sender<Result<SubscriptionEvent, LinkError>>,
    /// Messages the full channel did not take since the last delivered batch.
    dropped: u64,
}

struct State {
    online: bool,
    robot_id: RobotId,
    protocol: ProtocolVersion,
    token: Option<String>,
    heartbeat_interval: Duration,
    /// Agent clock = Studio wall clock + offset + drift × (time since `epoch_ns`).
    clock_offset_ns: i64,
    clock_drift_ppm: f64,
    /// When the Agent started (Studio wall clock): drift accumulates from here.
    epoch_ns: i64,
    failures: BTreeMap<Call, Vec<LinkError>>,
    registry: TypeRegistry,
    /// Definition texts by `package/msg/Name`.
    definitions: BTreeMap<String, String>,
    graph: GraphSnapshot,
    /// Oldest cursor `watch_graph` accepts; older ones get `RESYNC_REQUIRED`.
    oldest_cursor: u64,
    history: Vec<GraphDelta>,
    watchers: Vec<mpsc::Sender<Result<GraphDelta, LinkError>>>,
    subscriptions: Vec<Subscription>,
    /// Streams whose connection the Agent considers gone, but the client still reads.
    detached: Vec<Subscription>,
    denied_topics: HashSet<String>,
    sequences: BTreeMap<String, u64>,
    sessions: u64,
    /// `Hello.previous_session` of each session opened, in order.
    previous_sessions: Vec<Option<String>>,
}

/// A scriptable fake Agent (spec §15.1 Integration). Cheap to clone; clones share state.
#[derive(Clone)]
pub struct FakeAgent {
    state: Arc<Mutex<State>>,
    clock: Arc<dyn Clock>,
}

impl FakeAgent {
    /// An online Agent for `robot_id` speaking this Studio's protocol, without a token,
    /// with an empty Graph. Times come from the system clock.
    pub fn new(robot_id: &str) -> FakeAgent {
        FakeAgent::with_clock(robot_id, Arc::new(SystemClock::new()))
    }

    /// Times (heartbeats, receive times) from `clock`, the Studio-side wall clock.
    pub fn with_clock(robot_id: &str, clock: Arc<dyn Clock>) -> FakeAgent {
        let state = State {
            online: true,
            robot_id: RobotId::new(robot_id),
            protocol: PROTOCOL_VERSION,
            token: None,
            heartbeat_interval: Duration::from_secs(1),
            clock_offset_ns: 0,
            clock_drift_ppm: 0.0,
            epoch_ns: clock.wall_ns(),
            failures: BTreeMap::new(),
            registry: TypeRegistry::new(),
            definitions: BTreeMap::new(),
            graph: GraphSnapshot { cursor: 1, ..GraphSnapshot::default() },
            oldest_cursor: 1,
            history: Vec::new(),
            watchers: Vec::new(),
            subscriptions: Vec::new(),
            detached: Vec::new(),
            denied_topics: HashSet::new(),
            sequences: BTreeMap::new(),
            sessions: 0,
            previous_sessions: Vec::new(),
        };
        FakeAgent { state: Arc::new(Mutex::new(state)), clock }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // --- Session ---

    /// The protocol version the Agent speaks (another major: `Incompatible`).
    pub fn set_protocol(&self, version: ProtocolVersion) {
        self.state().protocol = version;
    }

    /// The token `hello` must carry (`None`: no token needed).
    pub fn set_token(&self, token: Option<&str>) {
        self.state().token = token.map(str::to_owned);
    }

    pub fn set_heartbeat_interval(&self, interval: Duration) {
        self.state().heartbeat_interval = interval;
    }

    /// The Agent's clock relative to the Studio's: an offset, and a drift (parts per
    /// million) that accumulates from the Agent's start.
    pub fn set_clock(&self, offset_ns: i64, drift_ppm: f64) {
        let mut state = self.state();
        state.clock_offset_ns = offset_ns;
        state.clock_drift_ppm = drift_ppm;
    }

    /// Offline: every call fails with `UNAVAILABLE` and open streams end with it. Online
    /// again: calls work; streams have to be opened anew.
    pub fn set_online(&self, online: bool) {
        let mut state = self.state();
        state.online = online;
        if !online {
            state.end_streams(LinkError::Unavailable);
        }
    }

    pub fn is_online(&self) -> bool {
        self.state().online
    }

    /// The connection breaks (the Agent restarts, the network drops): open streams end
    /// with `UNAVAILABLE`; the Agent stays online.
    pub fn drop_connections(&self) {
        self.state().end_streams(LinkError::Unavailable);
    }

    /// A half-dead connection: the Agent forgets its streams, but the client still reads
    /// them and sees nothing. [`publish_detached`](Self::publish_detached) later sends
    /// through them, as a late packet of the old connection would.
    pub fn detach_streams(&self) {
        let mut state = self.state();
        let subscriptions = std::mem::take(&mut state.subscriptions);
        state.detached.extend(subscriptions);
        state.watchers.clear();
    }

    /// The next call of this kind fails with `error` (queued: several calls, several
    /// errors).
    pub fn fail_next(&self, call: Call, error: LinkError) {
        self.state().failures.entry(call).or_default().push(error);
    }

    /// `subscribe` to `topic` fails with `PERMISSION_DENIED`.
    pub fn deny_topic(&self, topic: &str) {
        self.state().denied_topics.insert(topic.to_owned());
    }

    /// Sessions opened so far.
    pub fn sessions(&self) -> u64 {
        self.state().sessions
    }

    /// The `previous_session` each opened session's Hello named, in order (session ids are
    /// `fake-1`, `fake-2`, ...).
    pub fn previous_sessions(&self) -> Vec<Option<String>> {
        self.state().previous_sessions.clone()
    }

    /// Open `watch_graph` streams.
    pub fn watcher_count(&self) -> usize {
        self.state().watchers.iter().filter(|w| !w.is_closed()).count()
    }

    pub fn subscriber_count(&self, topic: &str) -> usize {
        self.state().subscriptions.iter().filter(|s| s.topic == topic && !s.sender.is_closed()).count()
    }

    /// The `max_rate_hz` of each open subscription of `topic`.
    pub fn subscription_rates(&self, topic: &str) -> Vec<Option<f64>> {
        self.state().subscriptions.iter().filter(|s| s.topic == topic && !s.sender.is_closed()).map(|s| s.max_rate_hz).collect()
    }

    /// The Agent's send queues of `topic` drop `n` messages: the next batch reports them
    /// (`dropped_since_last`).
    pub fn drop_messages(&self, topic: &str, n: u64) {
        for sub in self.state().subscriptions.iter_mut().filter(|s| s.topic == topic) {
            sub.dropped += n;
        }
    }

    // --- Types and Graph ---

    /// Registers a type with its full definition text (dependencies appended as in
    /// rosbag2 / MCAP).
    pub fn add_type(&self, type_name: &str, text: &str) -> Result<(), FakeError> {
        let name = full_name(type_name)?;
        let mut state = self.state();
        state.registry.add_message(&name, text).map_err(FakeError::Definition)?;
        state.definitions.insert(name, text.to_owned());
        Ok(())
    }

    pub fn add_node(&self, name: &str) {
        self.add_node_instances(name, 1);
    }

    /// A node name shared by `instances` nodes (spec §10.1: flagged, not merged).
    pub fn add_node_instances(&self, name: &str, instances: u32) {
        let node = GraphNode { name: name.to_owned(), instances };
        self.state().change(|g, d| {
            g.nodes.retain(|n| n.name != node.name);
            g.nodes.push(node.clone());
            d.nodes_changed.push(node);
        });
    }

    pub fn remove_node(&self, name: &str) {
        self.state().change(|g, d| {
            g.nodes.retain(|n| n.name != name);
            d.nodes_removed.push(name.to_owned());
        });
    }

    /// Adds (or replaces) a topic of `type_name` published by `publishers`.
    pub fn add_topic(&self, name: &str, type_name: &str, publishers: &[&str]) -> Result<(), FakeError> {
        let type_name = full_name(type_name)?;
        let endpoint = |node: &&str| Endpoint { node: (*node).to_owned(), type_name: type_name.clone(), qos: None, gid: Vec::new() };
        let topic = GraphTopic {
            name: name.to_owned(),
            types: vec![type_name.clone()],
            publishers: publishers.iter().map(endpoint).collect(),
            subscribers: Vec::new(),
        };
        self.state().change(|g, d| {
            g.topics.retain(|t| t.name != topic.name);
            g.topics.push(topic.clone());
            d.topics_changed.push(topic);
        });
        Ok(())
    }

    /// Adds `node` as a subscriber of the existing topic `name`; `false` if there is none.
    pub fn add_subscriber(&self, name: &str, node: &str) -> bool {
        let mut state = self.state();
        let Some(mut topic) = state.graph.topics.iter().find(|t| t.name == name).cloned() else { return false };
        let type_name = topic.types.first().cloned().unwrap_or_default();
        topic.subscribers.push(Endpoint { node: node.to_owned(), type_name, qos: None, gid: Vec::new() });
        state.change(|g, d| {
            g.topics.retain(|t| t.name != topic.name);
            g.topics.push(topic.clone());
            d.topics_changed.push(topic);
        });
        true
    }

    /// Adds (or replaces) a ROS service of `type_name` with its server and client nodes.
    pub fn add_service(&self, name: &str, type_name: &str, servers: &[&str], clients: &[&str]) {
        let service = GraphRosService {
            name: name.to_owned(),
            types: vec![type_name.to_owned()],
            servers: servers.iter().map(|s| (*s).to_owned()).collect(),
            clients: clients.iter().map(|s| (*s).to_owned()).collect(),
        };
        self.state().change(|g, d| {
            g.services.retain(|s| s.name != service.name);
            g.services.push(service.clone());
            d.services_changed.push(service);
        });
    }

    /// Adds (or replaces) an action of `type_name` with its server and client nodes.
    pub fn add_action(&self, name: &str, type_name: &str, servers: &[&str], clients: &[&str]) {
        let action = GraphAction {
            name: name.to_owned(),
            types: vec![type_name.to_owned()],
            servers: servers.iter().map(|s| (*s).to_owned()).collect(),
            clients: clients.iter().map(|s| (*s).to_owned()).collect(),
        };
        self.state().change(|g, d| {
            g.actions.retain(|a| a.name != action.name);
            g.actions.push(action.clone());
            d.actions_changed.push(action);
        });
    }

    pub fn remove_topic(&self, name: &str) {
        self.state().change(|g, d| {
            g.topics.retain(|t| t.name != name);
            d.topics_removed.push(name.to_owned());
        });
    }

    /// The Agent loses its Graph history: watches end with `RESYNC_REQUIRED`, and only the
    /// cursor of a new snapshot is accepted.
    pub fn expire_graph_cursor(&self) {
        let mut state = self.state();
        state.graph.cursor += 1;
        state.oldest_cursor = state.graph.cursor;
        state.history.clear();
        for watcher in state.watchers.drain(..) {
            let _ = watcher.try_send(Err(LinkError::ResyncRequired));
        }
    }

    // --- Messages ---

    /// Publishes a message given as JSON (`cdr::json` form) on `topic`, encoded with the
    /// topic's type. Returns the number of subscriptions it was sent to.
    pub fn publish_json(&self, topic: &str, value: &serde_json::Value) -> Result<usize, FakeError> {
        let cdr = self.encode_json(topic, value)?;
        Ok(self.publish_cdr(topic, cdr))
    }

    /// Encodes a JSON message for `topic` without publishing it.
    pub fn encode_json(&self, topic: &str, value: &serde_json::Value) -> Result<Bytes, FakeError> {
        let state = self.state();
        let type_name = state.topic_type(topic).ok_or_else(|| FakeError::UnknownTopic(topic.to_owned()))?;
        let ty = state.registry.message(&type_name).ok_or_else(|| FakeError::UnknownType(type_name.clone()))?;
        let message = json::from_json(ty, value).map_err(FakeError::Json)?;
        Ok(Bytes::from(encode(&message).map_err(FakeError::Encode)?))
    }

    /// Publishes serialized bytes (valid or not) with the next sequence number.
    pub fn publish_cdr(&self, topic: &str, cdr: Bytes) -> usize {
        let sequence = {
            let mut state = self.state();
            let next = state.sequences.entry(topic.to_owned()).or_insert(0);
            *next += 1;
            *next
        };
        self.publish_raw(topic, self.raw(cdr, sequence))
    }

    /// Publishes with an explicit sequence number (out-of-order delivery).
    pub fn publish_with_sequence(&self, topic: &str, cdr: Bytes, sequence: u64) -> usize {
        self.publish_raw(topic, self.raw(cdr, sequence))
    }

    fn raw(&self, cdr: Bytes, sequence: u64) -> RawMessage {
        let now = self.agent_now_ns();
        RawMessage {
            receive_time_ns: now,
            publish_time_ns: Some(now),
            sequence: Some(sequence),
            size: cdr.len() as u64,
            cdr,
            omitted: false,
        }
    }

    pub fn publish_raw(&self, topic: &str, message: RawMessage) -> usize {
        let mut state = self.state();
        state.subscriptions.retain(|s| !s.sender.is_closed());
        deliver(&mut state.subscriptions, topic, &message)
    }

    /// Sends through the streams of [`detach_streams`](Self::detach_streams).
    pub fn publish_detached(&self, topic: &str, cdr: Bytes) -> usize {
        let message = self.raw(cdr, 0);
        deliver(&mut self.state().detached, topic, &message)
    }

    /// The Agent's wall clock now.
    pub fn agent_now_ns(&self) -> i64 {
        let state = self.state();
        state.agent_time(self.clock.wall_ns())
    }
}

fn deliver(subscriptions: &mut [Subscription], topic: &str, message: &RawMessage) -> usize {
    let mut sent = 0;
    for sub in subscriptions.iter_mut().filter(|s| s.topic == topic) {
        let batch = MessageBatch { messages: vec![message.clone()], dropped_since_last: sub.dropped, ..MessageBatch::default() };
        match sub.sender.try_send(Ok(SubscriptionEvent::Batch(batch))) {
            Ok(()) => {
                sub.dropped = 0;
                sent += 1;
            }
            Err(_) => sub.dropped += 1,
        }
    }
    sent
}

/// `package/Name` or `package/msg/Name` as `package/msg/Name`.
fn full_name(type_name: &str) -> Result<String, FakeError> {
    let name = TypeName::parse(type_name).ok_or_else(|| FakeError::UnknownType(type_name.to_owned()))?;
    Ok(format!("{}/msg/{}", name.package(), name.name()))
}

impl State {
    fn agent_time(&self, studio_ns: i64) -> i64 {
        let drift = ((studio_ns - self.epoch_ns) as f64 * self.clock_drift_ppm * 1e-6) as i64;
        studio_ns + drift + self.clock_offset_ns
    }

    fn take_failure(&mut self, call: Call) -> Result<(), LinkError> {
        if !self.online {
            return Err(LinkError::Unavailable);
        }
        match self.failures.get_mut(&call) {
            Some(queue) if !queue.is_empty() => Err(queue.remove(0)),
            _ => Ok(()),
        }
    }

    fn end_streams(&mut self, error: LinkError) {
        for sub in self.subscriptions.drain(..).chain(self.detached.drain(..)) {
            let _ = sub.sender.try_send(Err(error.clone()));
        }
        for watcher in self.watchers.drain(..) {
            let _ = watcher.try_send(Err(error.clone()));
        }
    }

    /// Applies a Graph change and sends it to the watchers.
    fn change(&mut self, apply: impl FnOnce(&mut GraphSnapshot, &mut GraphDelta)) {
        self.graph.cursor += 1;
        let mut delta = GraphDelta { cursor: self.graph.cursor, ..GraphDelta::default() };
        apply(&mut self.graph, &mut delta);
        self.watchers.retain(|w| w.try_send(Ok(delta.clone())).is_ok());
        self.history.push(delta);
        if self.history.len() > HISTORY {
            let removed = self.history.remove(0);
            self.oldest_cursor = removed.cursor;
        }
    }

    fn topic_type(&self, topic: &str) -> Option<String> {
        self.graph.topics.iter().find(|t| t.name == topic).and_then(|t| t.types.first().cloned())
    }
}

/// A stream fed by a channel; ends when the Agent drops the sender.
struct ChannelStream<T>(mpsc::Receiver<T>);

impl<T: Send> EventStream<T> for ChannelStream<T> {
    fn next(&mut self) -> BoxFuture<'_, Option<T>> {
        Box::pin(self.0.recv())
    }
}

impl RosLink for FakeAgent {
    fn hello(&self, hello: Hello) -> BoxFuture<'_, Result<Welcome, LinkError>> {
        let result = (|| {
            let mut state = self.state();
            state.take_failure(Call::Hello)?;
            if hello.protocol_version.major != state.protocol.major {
                return Err(LinkError::Incompatible { agent: state.protocol });
            }
            if let Some(expected) = &state.token {
                if hello.token.as_ref().map(Secret::expose) != Some(expected.as_str()) {
                    return Err(LinkError::Unauthenticated);
                }
            }
            state.sessions += 1;
            state.previous_sessions.push(hello.previous_session.clone());
            Ok(Welcome {
                session_id: format!("fake-{}", state.sessions),
                agent_version: "fake".into(),
                protocol_version: state.protocol,
                ros_distro: "jazzy".into(),
                rmw: "fake".into(),
                domain_id: 0,
                robot_id: state.robot_id.clone(),
                capabilities: vec!["graph".into(), "subscribe".into()],
                permissions: Permissions { access: Access::Read, record: false },
                heartbeat_interval: state.heartbeat_interval,
                limits: AgentLimits::default(),
            })
        })();
        Box::pin(async move { result })
    }

    fn heartbeat(&self) -> BoxFuture<'_, Result<HeartbeatSample, LinkError>> {
        let result = (|| {
            let mut state = self.state();
            state.take_failure(Call::Heartbeat)?;
            let client_send_ns = self.clock.wall_ns();
            let agent_ns = state.agent_time(client_send_ns);
            Ok(HeartbeatSample {
                client_send_ns,
                agent_receive_ns: agent_ns,
                agent_send_ns: agent_ns,
                client_receive_ns: self.clock.wall_ns(),
                agent_ros_time_ns: None,
                use_sim_time: false,
                agent_steady_ns: None,
            })
        })();
        Box::pin(async move { result })
    }

    fn get_graph(&self) -> BoxFuture<'_, Result<GraphSnapshot, LinkError>> {
        let result = (|| {
            let mut state = self.state();
            state.take_failure(Call::GetGraph)?;
            Ok(state.graph.clone())
        })();
        Box::pin(async move { result })
    }

    fn watch_graph(&self, cursor: u64) -> BoxFuture<'_, Result<BoxStream<Result<GraphDelta, LinkError>>, LinkError>> {
        let result = (|| {
            let mut state = self.state();
            state.take_failure(Call::WatchGraph)?;
            if cursor < state.oldest_cursor || cursor > state.graph.cursor {
                return Err(LinkError::ResyncRequired);
            }
            let (sender, receiver) = mpsc::channel(STREAM_CAPACITY);
            for delta in state.history.iter().filter(|d| d.cursor > cursor) {
                let _ = sender.try_send(Ok(delta.clone()));
            }
            state.watchers.push(sender);
            Ok(Box::new(ChannelStream(receiver)) as BoxStream<_>)
        })();
        Box::pin(async move { result })
    }

    fn get_type_definition(&self, type_name: String) -> BoxFuture<'_, Result<TypeDefinition, LinkError>> {
        let result = (|| {
            let mut state = self.state();
            state.take_failure(Call::GetTypeDefinition)?;
            let name = full_name(&type_name).map_err(|_| LinkError::InvalidArgument)?;
            let text = state.definitions.get(&name).ok_or(LinkError::NotFound)?;
            Ok(TypeDefinition { type_name: name, encoding: DefinitionEncoding::Ros2Msg, text: text.clone() })
        })();
        Box::pin(async move { result })
    }

    fn subscribe(&self, request: SubscribeRequest) -> BoxFuture<'_, Result<BoxStream<Result<SubscriptionEvent, LinkError>>, LinkError>> {
        let result = (|| {
            let mut state = self.state();
            state.take_failure(Call::Subscribe)?;
            if state.denied_topics.contains(&request.topic) {
                return Err(LinkError::PermissionDenied);
            }
            // As the Agent: with a type given, the topic need not be known (yet).
            let type_name = match &request.type_name {
                Some(given) => full_name(given).map_err(|_| LinkError::InvalidArgument)?,
                None => state.topic_type(&request.topic).ok_or(LinkError::NotFound)?,
            };
            let definition = state.definitions.get(&type_name).map(|text| TypeDefinition {
                type_name: type_name.clone(),
                encoding: DefinitionEncoding::Ros2Msg,
                text: text.clone(),
            });
            let (sender, receiver) = mpsc::channel(STREAM_CAPACITY);
            let _ = sender.try_send(Ok(SubscriptionEvent::Subscribed { type_name, qos: None, definition }));
            state.subscriptions.push(Subscription { topic: request.topic, max_rate_hz: request.max_rate_hz, sender, dropped: 0 });
            Ok(Box::new(ChannelStream(receiver)) as BoxStream<_>)
        })();
        Box::pin(async move { result })
    }
}
