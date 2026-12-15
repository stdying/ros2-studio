//! GraphService and the Node / Topic list services with fake Agents (spec §10.1, §13.3;
//! P3-02): snapshot plus deltas, several robots, lists merged per frame, kept and marked
//! while disconnected, restored from the next snapshot without duplicates or leftovers,
//! and the bounded delta queue.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ros2studio_application::broker::{Broker, BrokerMsg, Interface, ServiceRef};
use ros2studio_application::interfaces::connection::{
    ConnectionMsg, ConnectionService, ConnectionState, ConnectionStateChanged, ConnectionTarget, GraphChanged,
};
use ros2studio_application::interfaces::graph::{GraphService, NodeEntry, NodeKey, TopicEntry, TopicKey};
use ros2studio_application::model::{Principal, SourceId};
use ros2studio_application::port::{
    BoxFuture, BoxStream, EventStream, GraphDelta, GraphNode, GraphSnapshot, HeartbeatSample, Hello, LinkError, RosLink, SubscribeRequest,
    SubscriptionEvent, TypeDefinition, Welcome,
};
use ros2studio_application::services::connection::{self, ConnectionDeps, ConnectionList, ConnectionServiceImpl, DELTA_QUEUE, MAX_RESYNCS};
use ros2studio_application::services::graph::{
    self, GraphFilter, GraphServiceImpl, NodeListService, NodeSort, SortOrder, TopicListService, TopicSort,
};
use ros2studio_application::task::Poster;
use ros2studio_application::testing::{StrictList, VirtualClock};
use ros2studio_fake_agent::FakeAgent;

use ConnectionState::{Connecting, Live, Reconnecting, Syncing};

enum AppMsg {
    Broker(BrokerMsg),
    Connection(ConnectionMsg),
}

fn poster<M: Send + 'static>(tx: &mpsc::Sender<AppMsg>, wrap: fn(M) -> AppMsg) -> Poster<M> {
    let tx = Mutex::new(tx.clone());
    Arc::new(move |m| {
        let _ = tx.lock().unwrap().send(wrap(m));
    })
}

type Links = Arc<Mutex<HashMap<String, Arc<dyn RosLink>>>>;

struct Harness {
    _runtime: tokio::runtime::Runtime,
    clock: Arc<VirtualClock>,
    broker: Broker,
    connections: ServiceRef<dyn ConnectionService>,
    graph: ServiceRef<dyn GraphService>,
    rx: Receiver<AppMsg>,
    links: Links,
    transitions: Rc<RefCell<Vec<(String, ConnectionState)>>>,
    graph_events: Rc<RefCell<usize>>,
}

fn harness() -> Harness {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).build().unwrap();
    let clock = Arc::new(VirtualClock::new(1_700_000_000_000_000_000));
    let (tx, rx) = mpsc::channel();
    let links: Links = Arc::default();
    let lookup = Arc::clone(&links);
    let deps = ConnectionDeps {
        runtime: runtime.handle().clone(),
        clock: clock.clone(),
        post: poster(&tx, AppMsg::Connection),
        links: Arc::new(move |target: &ConnectionTarget| lookup.lock().unwrap().get(&target.address).cloned().ok_or(LinkError::NotFound)),
        client_id: "test".into(),
    };
    let mut broker = Broker::new(clock.clone(), poster(&tx, AppMsg::Broker));
    // Registered before ConnectionService on purpose: `depends_on` orders the start.
    broker.register::<dyn GraphService>(graph::descriptor(), Box::new(GraphServiceImpl::new())).unwrap();
    broker.register::<dyn ConnectionService>(connection::descriptor(), Box::new(ConnectionServiceImpl::new(deps))).unwrap();
    broker.start_all();
    let test = Principal::Builtin("test".into());
    let connections = broker.get(&test, &<dyn ConnectionService>::id()).unwrap();
    let graph = broker.get(&test, &<dyn GraphService>::id()).unwrap();
    let transitions: Rc<RefCell<Vec<(String, ConnectionState)>>> = Rc::default();
    let sink = Rc::clone(&transitions);
    broker.subscribe("connection.state_changed", move |e| {
        let change = e.data::<ConnectionStateChanged>().unwrap();
        sink.borrow_mut().push((change.source.to_string(), change.state));
    });
    let graph_events: Rc<RefCell<usize>> = Rc::default();
    let count = Rc::clone(&graph_events);
    broker.subscribe("connection.graph_changed", move |e| {
        assert!(e.data::<GraphChanged>().is_some());
        *count.borrow_mut() += 1;
    });
    Harness { _runtime: runtime, clock, broker, connections, graph, rx, links, transitions, graph_events }
}

fn source(name: &str) -> SourceId {
    SourceId::new(format!("agent:{name}"))
}

fn node_names(rows: &[NodeEntry]) -> Vec<String> {
    rows.iter().map(|n| format!("{}{}", n.robot, n.key.name)).collect()
}

impl Harness {
    /// A fake Agent `name` with `/talker` publishing `/chatter`.
    fn agent(&self, name: &str) -> FakeAgent {
        let agent = FakeAgent::with_clock(name, self.clock.clone());
        agent.add_node("/talker");
        agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
        self.links.lock().unwrap().insert(name.to_owned(), Arc::new(agent.clone()));
        agent
    }

    fn connect(&mut self, name: &str) {
        let target = ConnectionTarget { source_id: source(name), address: name.into(), token: None };
        self.connections.call(|s, _| s.connect(target)).unwrap().unwrap();
        self.until_state(name, Live);
    }

    fn state(&self, name: &str) -> ConnectionState {
        self.connections.call(|s, _| s.connection(&source(name)).unwrap().state).unwrap()
    }

    fn handle(&mut self, msg: AppMsg) {
        match msg {
            AppMsg::Broker(m) => self.broker.handle(m),
            AppMsg::Connection(m) => self.connections.call(|s, _| s.handle(m)).unwrap(),
        }
    }

    fn pump_until(&mut self, what: &str, done: impl Fn(&Harness) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}; transitions {:?}", self.transitions.borrow());
            if let Ok(msg) = self.rx.recv_timeout(Duration::from_millis(5)) {
                self.handle(msg);
            }
        }
    }

    fn until_state(&mut self, name: &str, state: ConnectionState) {
        self.pump_until(&format!("{name} {state}"), |h| h.state(name) == state);
    }

    fn nodes(&self) -> Vec<NodeEntry> {
        self.graph.call(|g, _| g.nodes()).unwrap()
    }

    fn until_nodes(&mut self, expected: &[&str]) {
        self.pump_until(&format!("nodes {expected:?}"), |h| node_names(&h.nodes()) == expected);
    }

    fn took(&self, name: &str) -> Vec<ConnectionState> {
        let source = source(name).to_string();
        let mut transitions = self.transitions.borrow_mut();
        let (mine, rest): (Vec<_>, Vec<_>) = transitions.drain(..).partition(|(s, _)| *s == source);
        *transitions = rest;
        mine.into_iter().map(|(_, state)| state).collect()
    }

    fn node_list(&self) -> StrictList<NodeListService> {
        StrictList::new(NodeListService::new(self.graph.clone()), |l| l.len() as u64)
    }

    fn topic_list(&self) -> StrictList<TopicListService> {
        StrictList::new(TopicListService::new(self.graph.clone()), |l| l.len() as u64)
    }
}

/// One frame of a node list: the log of this tick.
fn tick_nodes(list: &mut StrictList<NodeListService>) -> Vec<String> {
    list.log.clear();
    NodeListService::tick(list);
    std::mem::take(&mut list.log)
}

fn tick_topics(list: &mut StrictList<TopicListService>) -> Vec<String> {
    list.log.clear();
    TopicListService::tick(list);
    std::mem::take(&mut list.log)
}

fn rows(list: &StrictList<NodeListService>) -> Vec<(String, bool)> {
    list.svc.rows().iter().map(|n| (n.key.name.clone(), n.connected)).collect()
}

#[test]
fn the_graph_follows_snapshot_and_deltas_with_relations() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1");
    h.until_nodes(&["r1/talker"]);
    let sources = h.graph.call(|g, _| g.sources()).unwrap();
    assert_eq!((sources.len(), sources[0].robot.as_str(), sources[0].state), (1, "r1", Live));

    // Deltas: a node and a topic it publishes.
    agent.add_node("/camera");
    agent.add_topic("/image", "sensor_msgs/msg/Image", &["/camera"]).unwrap();
    h.pump_until("the image topic", |h| h.graph.call(|g, _| g.topics().len()).unwrap() == 2);
    h.until_nodes(&["r1/camera", "r1/talker"]);
    let camera = h.graph.call(|g, _| g.node(&NodeKey { source: source("r1"), name: "/camera".into() })).unwrap().unwrap();
    assert_eq!(camera.publishes, [TopicKey { source: source("r1"), name: "/image".into(), type_name: "sensor_msgs/msg/Image".into() }]);
    let topics: Vec<TopicEntry> = h.graph.call(|g, _| g.topics()).unwrap();
    assert_eq!(topics.iter().map(|t| (t.key.name.as_str(), t.publishers)).collect::<Vec<_>>(), [("/chatter", 1), ("/image", 1)]);
    let detail = h.graph.call(|g, _| g.topic(&topics[1].key)).unwrap().unwrap();
    assert_eq!(detail.publishers[0].node, "/camera");

    // `RESYNC_REQUIRED`: the snapshot is fetched again; nothing doubles.
    h.pump_until("the Graph watch", |_| agent.watcher_count() == 1);
    h.took("r1");
    agent.expire_graph_cursor();
    agent.remove_node("/camera");
    h.pump_until("the resync", |h| h.took("r1").contains(&Syncing));
    h.until_state("r1", Live);
    h.until_nodes(&["r1/talker"]);

    // Removing the connection removes its Graph.
    h.connections.call(|s, _| s.remove(&source("r1"))).unwrap().unwrap();
    assert!(h.nodes().is_empty());
    assert!(h.graph.call(|g, _| g.sources()).unwrap().is_empty());
}

/// P3-02 acceptance: while disconnected the rows stay and are marked; the snapshot after
/// the reconnect restores them without duplicates or leftovers, and the view never sees
/// the list emptied.
#[test]
fn lists_keep_their_rows_while_disconnected_and_recover_from_the_snapshot() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.add_node("/a");
    agent.add_node("/b");
    h.connect("r1");
    let mut nodes = h.node_list();
    let mut topics = h.topic_list();
    assert_eq!(tick_nodes(&mut nodes), ["+0..2"]);
    assert_eq!(tick_topics(&mut topics), ["+0..0"]);
    assert!(tick_nodes(&mut nodes).is_empty(), "nothing changed: no commit");

    agent.set_online(false);
    h.until_state("r1", Reconnecting);
    // Marked, not removed.
    assert_eq!(tick_nodes(&mut nodes), ["~0..2"]);
    assert_eq!(rows(&nodes), [("/a".into(), false), ("/b".into(), false), ("/talker".into(), false)]);
    assert_eq!(tick_topics(&mut topics), ["~0..0"]);

    // The robot changes while we are away.
    agent.remove_node("/a");
    agent.add_node("/c");
    agent.add_topic("/odom", "nav_msgs/msg/Odometry", &["/c"]).unwrap();
    agent.set_online(true);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    let log = tick_nodes(&mut nodes);
    assert_eq!(rows(&nodes), [("/b".into(), true), ("/c".into(), true), ("/talker".into(), true)]);
    assert_eq!(log, ["-0..0", "+1..1", "~0..0", "~2..2"]);
    assert_eq!(tick_topics(&mut topics), ["+1..1", "~0..0"]);
    let names: Vec<&str> = topics.svc.rows().iter().map(|t| t.key.name.as_str()).collect();
    assert_eq!(names, ["/chatter", "/odom"]);
    for log in [&nodes.log, &topics.log] {
        assert!(!log.iter().any(|l| l == "reset"));
    }
}

/// P3-03 acceptance (the status bar and the side lists of the desktop, ticked per frame):
/// when the Agent drops the connection, the connection's row shows Reconnecting, then
/// (through a short Connecting) Syncing and Live; it is never removed and the node list
/// never empties.
#[test]
fn the_connection_list_follows_a_reconnect_and_the_lists_never_empty() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.add_node("/a");
    h.connect("r1");
    let mut connections = StrictList::new(ConnectionList::new(h.connections.clone()), |l| l.len() as u64);
    let mut nodes = h.node_list();
    ConnectionList::tick(&mut connections);
    assert_eq!(tick_nodes(&mut nodes), ["+0..1"]);
    assert_eq!(connections.log, ["+0..0"]);
    assert_eq!(connections.svc.rows()[0].state, Live);
    connections.log.clear();
    h.pump_until("the Graph watch", |_| agent.watcher_count() == 1);

    agent.drop_connections();
    // One frame per message (and per backoff step): what the status bar would show.
    let mut shown = vec![Live];
    let deadline = Instant::now() + Duration::from_secs(10);
    while shown.last() != Some(&Live) || shown.len() == 1 {
        assert!(Instant::now() < deadline, "timed out; shown {shown:?}");
        match h.rx.recv_timeout(Duration::from_millis(5)) {
            Ok(msg) => h.handle(msg),
            Err(_) => {
                h.clock.advance(Duration::from_millis(100));
            }
        }
        ConnectionList::tick(&mut connections);
        tick_nodes(&mut nodes);
        assert_eq!(connections.svc.len(), 1, "the connection's row stays");
        assert_eq!(nodes.svc.len(), 2, "the node list never empties");
        let state = connections.svc.rows()[0].state;
        if shown.last() != Some(&state) {
            shown.push(state);
        }
    }
    assert_eq!(shown, [Live, Reconnecting, Connecting, Syncing, Live]);
    // Only content changes of the one row; the node list only marks and unmarks.
    assert!(connections.log.iter().all(|l| l == "~0..0"), "{:?}", connections.log);
    assert!(nodes.log.iter().all(|l| l == "~0..1"), "{:?}", nodes.log);
    assert!(nodes.svc.rows().iter().all(|n| n.connected));
}

#[test]
fn filter_and_sort() {
    let mut h = harness();
    let agent = h.agent("r1");
    for name in ["/lidar", "/camera_front", "/camera_rear"] {
        agent.add_node(name);
    }
    agent.add_topic("/scan", "sensor_msgs/msg/LaserScan", &["/lidar"]).unwrap();
    agent.add_topic("/image", "sensor_msgs/msg/Image", &["/camera_front", "/camera_rear"]).unwrap();
    h.connect("r1");
    let mut nodes = h.node_list();
    tick_nodes(&mut nodes);

    // A longer query removes rows; the rest stay (no Reset).
    nodes.svc.set_filter(GraphFilter { text: "CAMERA".into(), source: None });
    assert_eq!(tick_nodes(&mut nodes), ["-2..3"]);
    assert_eq!(rows(&nodes), [("/camera_front".into(), true), ("/camera_rear".into(), true)]);
    nodes.svc.set_filter(GraphFilter::default());
    assert_eq!(tick_nodes(&mut nodes), ["+2..3"]);
    // Another order is a Reset.
    nodes.svc.set_sort(NodeSort::Name, SortOrder::Descending);
    assert_eq!(tick_nodes(&mut nodes), ["reset"]);
    assert_eq!(nodes.svc.rows()[0].key.name, "/talker");

    // Topics match the type too, and sort by publishers.
    let mut topics = h.topic_list();
    topics.svc.set_filter(GraphFilter { text: "sensor_msgs".into(), source: None });
    topics.svc.set_sort(TopicSort::Publishers, SortOrder::Descending);
    tick_topics(&mut topics);
    let names: Vec<(&str, u32)> = topics.svc.rows().iter().map(|t| (t.key.name.as_str(), t.publishers)).collect();
    assert_eq!(names, [("/image", 2), ("/scan", 1)]);
}

#[test]
fn every_robot_has_its_own_graph() {
    let mut h = harness();
    h.agent("r1");
    let r2 = h.agent("r2");
    r2.add_node("/arm");
    // The same node name on two robots: two entries, not a conflict.
    h.connect("r1");
    h.connect("r2");
    h.until_nodes(&["r1/talker", "r2/arm", "r2/talker"]);
    assert!(h.nodes().iter().all(|n| !n.conflict()));
    let mut nodes = h.node_list();
    nodes.svc.set_sort(NodeSort::Name, SortOrder::Ascending);
    tick_nodes(&mut nodes);
    assert_eq!(node_names(nodes.svc.rows()), ["r2/arm", "r1/talker", "r2/talker"]);
    nodes.svc.set_filter(GraphFilter { text: String::new(), source: Some(source("r2")) });
    assert_eq!(tick_nodes(&mut nodes), ["-1..1"]);
    assert_eq!(node_names(nodes.svc.rows()), ["r2/arm", "r2/talker"]);

    // One robot going down marks only its rows.
    r2.set_online(false);
    h.until_state("r2", Reconnecting);
    nodes.svc.set_filter(GraphFilter::default());
    tick_nodes(&mut nodes);
    let marks: Vec<(String, bool)> = nodes.svc.rows().iter().map(|n| (format!("{}{}", n.robot, n.key.name), n.connected)).collect();
    assert_eq!(marks, [("r2/arm".into(), false), ("r1/talker".into(), true), ("r2/talker".into(), false)]);
}

/// Nodes with one name on one robot are flagged, not merged.
#[test]
fn nodes_sharing_a_name_are_flagged() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1");
    agent.add_node_instances("/dup", 2);
    h.until_nodes(&["r1/dup", "r1/talker"]);
    let nodes = h.nodes();
    assert!(nodes[0].conflict() && !nodes[1].conflict());
    let mut list = h.node_list();
    list.svc.set_sort(NodeSort::Conflict, SortOrder::Ascending);
    tick_nodes(&mut list);
    assert_eq!(list.svc.rows()[0].key.name, "/dup");
}

/// A link whose first Graph watches each deliver a burst of deltas at once, then nothing;
/// `done` counts the bursts the watch task asked past, i.e. queued completely.
struct BurstLink {
    agent: FakeAgent,
    bursts: Mutex<VecDeque<Vec<GraphDelta>>>,
    done: Arc<AtomicUsize>,
}

struct BurstStream {
    items: std::vec::IntoIter<GraphDelta>,
    done: Arc<AtomicUsize>,
    counted: bool,
}

impl EventStream<Result<GraphDelta, LinkError>> for BurstStream {
    fn next(&mut self) -> BoxFuture<'_, Option<Result<GraphDelta, LinkError>>> {
        match self.items.next() {
            Some(delta) => Box::pin(async move { Some(Ok(delta)) }),
            None => {
                if !std::mem::replace(&mut self.counted, true) {
                    self.done.fetch_add(1, Ordering::AcqRel);
                }
                Box::pin(std::future::pending())
            }
        }
    }
}

impl RosLink for BurstLink {
    fn hello(&self, hello: Hello) -> BoxFuture<'_, Result<Welcome, LinkError>> {
        self.agent.hello(hello)
    }

    fn heartbeat(&self) -> BoxFuture<'_, Result<HeartbeatSample, LinkError>> {
        self.agent.heartbeat()
    }

    fn get_graph(&self) -> BoxFuture<'_, Result<GraphSnapshot, LinkError>> {
        self.agent.get_graph()
    }

    fn watch_graph(&self, cursor: u64) -> BoxFuture<'_, Result<BoxStream<Result<GraphDelta, LinkError>>, LinkError>> {
        match self.bursts.lock().unwrap().pop_front() {
            Some(burst) => {
                let stream = BurstStream { items: burst.into_iter(), done: Arc::clone(&self.done), counted: false };
                Box::pin(async move { Ok(Box::new(stream) as BoxStream<_>) })
            }
            None => self.agent.watch_graph(cursor),
        }
    }

    fn get_type_definition(&self, type_name: String) -> BoxFuture<'_, Result<TypeDefinition, LinkError>> {
        self.agent.get_type_definition(type_name)
    }

    fn subscribe(&self, request: SubscribeRequest) -> BoxFuture<'_, Result<BoxStream<Result<SubscriptionEvent, LinkError>>, LinkError>> {
        self.agent.subscribe(request)
    }
}

/// `n` deltas, each adding node `/burst<k>`.
fn burst(n: usize) -> Vec<GraphDelta> {
    (0..n)
        .map(|k| GraphDelta {
            cursor: 1_000 + k as u64,
            nodes_changed: vec![GraphNode { name: format!("/burst{k:03}"), instances: 1 }],
            ..GraphDelta::default()
        })
        .collect()
}

/// `bursts` bursts of `n` deltas each, for the first watches.
fn burst_harness(n: usize, bursts: usize) -> (Harness, FakeAgent, Arc<AtomicUsize>) {
    let h = harness();
    let agent = FakeAgent::with_clock("r1", h.clock.clone());
    agent.add_node("/talker");
    let done = Arc::new(AtomicUsize::new(0));
    let link = BurstLink { agent: agent.clone(), bursts: Mutex::new((0..bursts).map(|_| burst(n)).collect()), done: Arc::clone(&done) };
    h.links.lock().unwrap().insert("r1".into(), Arc::new(link));
    (h, agent, done)
}

/// Waits (without handling messages) until the watch task queued burst number `n`.
fn wait_queued(done: &AtomicUsize, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while done.load(Ordering::Acquire) < n {
        assert!(Instant::now() < deadline, "the burst was not queued");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn queued_deltas_are_applied_in_one_go() {
    let (mut h, _agent, done) = burst_harness(DELTA_QUEUE, 1);
    let target = ConnectionTarget { source_id: source("r1"), address: "r1".into(), token: None };
    h.connections.call(|s, _| s.connect(target)).unwrap().unwrap();
    // Up to the Graph snapshot, then stop handling messages until the burst is queued.
    h.pump_until("Live", |h| h.state("r1") == Live);
    let events = *h.graph_events.borrow();
    wait_queued(&done, 1);
    h.pump_until("the burst", |h| h.nodes().len() == DELTA_QUEUE + 1);
    // One wake, one batch, one event.
    assert_eq!(*h.graph_events.borrow(), events + 1);
    assert_eq!(h.took("r1"), [ConnectionState::Connecting, Syncing, Live]);
}

/// More deltas than the queue holds: the lost ones are not guessed at, the snapshot is
/// fetched again (as for `RESYNC_REQUIRED`).
#[test]
fn an_overflowing_delta_queue_refetches_the_snapshot() {
    let (mut h, agent, done) = burst_harness(DELTA_QUEUE + 10, 1);
    let target = ConnectionTarget { source_id: source("r1"), address: "r1".into(), token: None };
    h.connections.call(|s, _| s.connect(target)).unwrap().unwrap();
    h.pump_until("Live", |h| h.state("r1") == Live);
    agent.add_node("/late");
    wait_queued(&done, 1);
    h.pump_until("the resync", |h| h.transitions.borrow().iter().filter(|(_, s)| *s == Syncing).count() == 2);
    h.until_state("r1", Live);
    // The Agent's real Graph; none of the burst was applied.
    h.until_nodes(&["r1/late", "r1/talker"]);
    assert_eq!(h.took("r1"), [ConnectionState::Connecting, Syncing, Live, Syncing, Live]);
}

/// Overflows are Studio's own doing (a stalled UI thread): however many come in a row,
/// they do not count as `RESYNC_REQUIRED` answers and never fail the session.
#[test]
fn repeated_overflows_do_not_fail_the_session() {
    let rounds = MAX_RESYNCS as usize + 2;
    let (mut h, _agent, done) = burst_harness(DELTA_QUEUE + 1, rounds);
    let target = ConnectionTarget { source_id: source("r1"), address: "r1".into(), token: None };
    h.connections.call(|s, _| s.connect(target)).unwrap().unwrap();
    h.pump_until("Live", |h| h.state("r1") == Live);
    for round in 1..=rounds {
        wait_queued(&done, round);
        // Handles the wake (overflow, back to Syncing), then up to the new snapshot.
        h.pump_until("the refetch", |h| h.transitions.borrow().iter().filter(|(_, s)| *s == Syncing).count() == round + 1);
        h.until_state("r1", Live);
    }
    let took = h.took("r1");
    assert!(!took.contains(&Reconnecting), "{took:?}");
    assert_eq!(took.len(), 3 + 2 * rounds);
    h.until_nodes(&["r1/talker"]);
}
