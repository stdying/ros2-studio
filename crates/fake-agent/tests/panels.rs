//! The Topic and Graph Panels with fake Agents (spec §11.3, §13.3; P3-04): a 1 kHz topic
//! shown with one commit per frame in bounded memory, pause and resume, an Agent restart
//! without messages of the old session, and the Graph as a tree list.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ros2studio_application::broker::{Broker, BrokerMsg, Interface, ServiceRef};
use ros2studio_application::interfaces::connection::{
    ConnectionMsg, ConnectionService, ConnectionState, ConnectionStateChanged, ConnectionTarget,
};
use ros2studio_application::interfaces::data::{DataEngine, DataError, StreamRequest};
use ros2studio_application::interfaces::graph::GraphService;
use ros2studio_application::model::{Principal, SourceId};
use ros2studio_application::pool::ThreadPool;
use ros2studio_application::port::{LinkError, RosLink};
use ros2studio_application::services::connection::{self, ConnectionDeps, ConnectionServiceImpl};
use ros2studio_application::services::data::{self, DataDeps, DataEngineImpl, DataLimits};
use ros2studio_application::services::graph::{self, GraphServiceImpl};
use ros2studio_application::services::panels::{GraphPanelService, GraphView, TopicPanelLimits, TopicPanelService, ValueTree};
use ros2studio_application::task::Poster;
use ros2studio_application::testing::{StrictList, VirtualClock};
use ros2studio_application::ErrorCode;
use ros2studio_fake_agent::FakeAgent;
use serde_json::json;

use ConnectionState::{Live, Reconnecting};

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

struct Harness {
    _runtime: tokio::runtime::Runtime,
    clock: Arc<VirtualClock>,
    broker: Broker,
    connections: ServiceRef<dyn ConnectionService>,
    data: ServiceRef<dyn DataEngine>,
    graph: ServiceRef<dyn GraphService>,
    rx: Receiver<AppMsg>,
    agents: Arc<Mutex<HashMap<String, FakeAgent>>>,
    states: Rc<RefCell<Vec<(String, ConnectionState)>>>,
}

fn harness() -> Harness {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).build().unwrap();
    let clock = Arc::new(VirtualClock::new(1_700_000_000_000_000_000));
    let (tx, rx) = mpsc::channel();
    let agents: Arc<Mutex<HashMap<String, FakeAgent>>> = Arc::default();
    let lookup = Arc::clone(&agents);
    let deps = ConnectionDeps {
        runtime: runtime.handle().clone(),
        clock: clock.clone(),
        post: poster(&tx, AppMsg::Connection),
        links: Arc::new(move |target: &ConnectionTarget| {
            let agent = lookup.lock().unwrap().get(&target.address).cloned().ok_or(LinkError::NotFound)?;
            Ok(Arc::new(agent) as Arc<dyn RosLink>)
        }),
        client_id: "test".into(),
    };
    let mut broker = Broker::new(clock.clone(), poster(&tx, AppMsg::Broker));
    let decode = Arc::new(ThreadPool::new("decode", 2).unwrap());
    let data_deps = DataDeps { clock: clock.clone(), decode, limits: DataLimits::default(), files: None };
    broker.register::<dyn ConnectionService>(connection::descriptor(), Box::new(ConnectionServiceImpl::new(deps))).unwrap();
    broker.register::<dyn DataEngine>(data::descriptor(), Box::new(DataEngineImpl::new(data_deps))).unwrap();
    broker.register::<dyn GraphService>(graph::descriptor(), Box::new(GraphServiceImpl::new())).unwrap();
    broker.start_all();
    let test = Principal::Builtin("test".into());
    let connections = broker.get(&test, &<dyn ConnectionService>::id()).unwrap();
    let data = broker.get(&test, &<dyn DataEngine>::id()).unwrap();
    let graph = broker.get(&test, &<dyn GraphService>::id()).unwrap();
    let states: Rc<RefCell<Vec<(String, ConnectionState)>>> = Rc::default();
    let sink = Rc::clone(&states);
    broker.subscribe("connection.state_changed", move |e| {
        let change = e.data::<ConnectionStateChanged>().unwrap();
        sink.borrow_mut().push((change.source.to_string(), change.state));
    });
    Harness { _runtime: runtime, clock, broker, connections, data, graph, rx, agents, states }
}

fn source(name: &str) -> SourceId {
    SourceId::new(format!("agent:{name}"))
}

type TopicView = StrictList<TopicPanelService>;
type GraphViewList = StrictList<GraphPanelService>;

impl Harness {
    /// A fake Agent `name`: `/talker` publishes `/chatter` (`std_msgs/String`).
    fn agent(&self, name: &str) -> FakeAgent {
        let agent = FakeAgent::with_clock(name, self.clock.clone());
        agent.add_type("std_msgs/msg/String", "string data").unwrap();
        agent.add_node("/talker");
        agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
        self.agents.lock().unwrap().insert(name.to_owned(), agent.clone());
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

    fn topic_panel(&self, limits: TopicPanelLimits) -> TopicView {
        let panel = TopicPanelService::new(self.data.clone(), Arc::new(|| {}), limits);
        StrictList::new(panel, |p| p.len() as u64)
    }

    fn graph_panel(&self) -> GraphViewList {
        StrictList::new(GraphPanelService::new(self.graph.clone()), |p| p.len() as u64)
    }

    /// Handles what the services posted within 5 ms, then a Data Engine tick.
    fn step(&mut self) {
        if let Ok(msg) = self.rx.recv_timeout(Duration::from_millis(5)) {
            match msg {
                AppMsg::Broker(m) => self.broker.handle(m),
                AppMsg::Connection(m) => self.connections.call(|s, _| s.handle(m)).unwrap(),
            }
        }
        self.data.call(|s, _| s.tick()).unwrap();
    }

    fn pump_until(&mut self, what: &str, mut done: impl FnMut(&mut Harness) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}; states {:?}", self.states.borrow());
            self.step();
        }
    }

    fn until_state(&mut self, name: &str, state: ConnectionState) {
        self.pump_until(&format!("{name} {state}"), |h| h.state(name) == state);
    }

    fn until_subscribed(&mut self, agent: &FakeAgent) {
        let agent = agent.clone();
        self.pump_until("the Agent subscription", move |_| agent.subscriber_count("/chatter") == 1);
    }

    /// Frames until the panel shows `rows` (and nothing else arrives for 50 ms).
    fn until_rows(&mut self, panel: &mut TopicView, rows: &[&str]) {
        self.pump_until(&format!("rows {rows:?}"), |_| {
            TopicPanelService::tick(panel);
            texts(panel) == rows
        });
        let settle = Instant::now() + Duration::from_millis(50);
        while Instant::now() < settle {
            self.step();
            TopicPanelService::tick(panel);
        }
        assert_eq!(texts(panel), rows);
    }
}

/// The rows' summaries.
fn texts(panel: &TopicView) -> Vec<String> {
    (0..panel.svc.len()).map(|i| panel.svc.row(i).unwrap().summary()).collect()
}

/// A frame of the panel; its list changes.
fn frame(panel: &mut TopicView) -> Vec<String> {
    panel.log.clear();
    TopicPanelService::tick(panel);
    std::mem::take(&mut panel.log)
}

#[test]
fn a_kilohertz_topic_is_shown_with_one_commit_per_frame_in_bounded_memory() {
    const RATE: usize = 1000;
    const FRAME: Duration = Duration::from_millis(16);
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1");
    // About 2 KB per message: the byte limit binds before the row limit.
    let limits = TopicPanelLimits { rows: 300, bytes: 200 * 1024, ..TopicPanelLimits::default() };
    let mut panel = h.topic_panel(limits);
    panel.svc.bind(source("r1"), "/chatter".into()).unwrap();
    h.until_subscribed(&agent);

    let padding = "x".repeat(2000);
    let publisher = {
        let agent = agent.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            for i in 0..RATE {
                agent.publish_json("/chatter", &json!({"data": format!("m{i} {padding}")})).unwrap();
                let due = start + Duration::from_millis(i as u64 + 1);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
        })
    };
    let (mut frames, mut busy, mut heaviest, mut longest) = (0, 0, 0, 0);
    let mut next_frame = Instant::now() + FRAME;
    let check = |panel: &mut TopicView| {
        let log = frame(panel);
        match log.as_slice() {
            [] => {}
            [one] => assert!(one.starts_with('+') || one == "reset", "{one}"),
            [remove, insert] => assert!(remove.starts_with("-0..") && insert.starts_with('+'), "{remove} {insert}"),
            more => panic!("more than one commit in a frame: {more:?}"),
        }
        (usize::from(!log.is_empty()), panel.svc.bytes(), panel.svc.len())
    };
    while !publisher.is_finished() {
        h.step();
        if Instant::now() >= next_frame {
            next_frame += FRAME;
            let (changed, bytes, rows) = check(&mut panel);
            frames += 1;
            busy += changed;
            heaviest = heaviest.max(bytes);
            longest = longest.max(rows);
        }
    }
    publisher.join().unwrap();
    agent.publish_json("/chatter", &json!({"data": "last"})).unwrap();
    h.pump_until("the last message", |_| {
        check(&mut panel);
        panel.svc.status().received == RATE as u64 + 1
    });

    // Every message arrived and was shown; nothing was dropped on either side.
    let status = panel.svc.status().clone();
    assert_eq!((status.agent_dropped, status.studio_dropped), (0, 0), "{status:?}");
    assert_eq!(status.type_name.as_deref(), Some("std_msgs/msg/String"));
    assert!(status.online && status.open && status.error.is_none());
    // Bounded: the newest rows within the byte limit, numbered without gaps.
    assert!(heaviest <= limits.bytes && longest <= limits.rows, "{heaviest} bytes, {longest} rows");
    let n = panel.svc.len();
    assert!(n > 50 && n < limits.rows, "{n} rows");
    let numbers: Vec<u64> = (0..n).map(|i| panel.svc.row(i).unwrap().number).collect();
    assert_eq!(numbers, ((RATE as u64 + 2 - n as u64)..=RATE as u64 + 1).collect::<Vec<_>>());
    assert_eq!(texts(&panel).last().unwrap(), "data: \"last\"");
    assert!(busy > frames / 2, "{busy} of {frames} frames changed the rows");
    // The rate is measured per second of the clock.
    h.clock.advance(Duration::from_secs(1));
    h.step();
    frame(&mut panel);
    assert!(panel.svc.status().rate_hz > 0.0);

    // The value tree shows the newest message until a row is selected.
    let mut tree = StrictList::new(ValueTree::new(16), |t| t.len() as u64);
    tree.svc.set_message(panel.svc.shown().map(|m| Arc::clone(&m.value)));
    ValueTree::tick(&mut tree);
    assert_eq!(tree.svc.row(0).unwrap().data.value, "\"last\"");
    panel.svc.select(Some(0));
    let first = panel.svc.row(0).unwrap().message.clone();
    assert!(Arc::ptr_eq(panel.svc.shown().unwrap(), &first));
    tree.svc.set_message(panel.svc.shown().map(|m| Arc::clone(&m.value)));
    tree.log.clear();
    ValueTree::tick(&mut tree);
    assert_eq!(tree.log, ["~0..0"]);
    // The selected message stays shown after its row went.
    for i in 0..(n + 10) {
        agent.publish_json("/chatter", &json!({"data": format!("more {i} {}", "y".repeat(2000))})).unwrap();
    }
    h.pump_until("the selected row to go", |_| {
        frame(&mut panel);
        panel.svc.row(0).is_some_and(|r| !Arc::ptr_eq(&r.message, &first))
    });
    assert!(Arc::ptr_eq(panel.svc.shown().unwrap(), &first));
    panel.svc.select(None);
    assert!(!Arc::ptr_eq(panel.svc.shown().unwrap(), &first));
    println!("{frames} frames, {busy} changed; at most {heaviest} bytes in {longest} rows");
}

#[test]
fn pausing_freezes_the_rows_and_resuming_shows_the_newest() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1");
    let mut panel = h.topic_panel(TopicPanelLimits { rows: 4, ..TopicPanelLimits::default() });
    panel.svc.bind(source("r1"), "/chatter".into()).unwrap();
    h.until_subscribed(&agent);
    // Another consumer of the same subscription that never reads: its drops are not this
    // panel's.
    let request = StreamRequest { source: source("r1"), topic: "/chatter".into(), max_rate_hz: None, capacity: 1, wake: Arc::new(|| {}) };
    let idle = h.data.call(|d, caller| d.subscribe(caller, request)).unwrap().unwrap();
    agent.publish_json("/chatter", &json!({"data": "a"})).unwrap();
    h.until_rows(&mut panel, &["data: \"a\""]);
    // Not a source: refused, and the panel keeps its topic and rows.
    let refused = panel.svc.bind(source("nobody"), "/chatter".into()).unwrap_err();
    assert_eq!(refused, DataError::UnknownSource(source("nobody")));
    assert_eq!(panel.svc.binding().map(|b| b.source.clone()), Some(source("r1")));
    assert!(frame(&mut panel).is_empty());
    assert_eq!(texts(&panel), ["data: \"a\""]);
    panel.svc.pause();
    for text in ["b", "c", "d", "e", "f", "g"] {
        agent.publish_json("/chatter", &json!({"data": text})).unwrap();
    }
    h.pump_until("every message received", |_| {
        assert!(frame(&mut panel).is_empty(), "paused rows do not move");
        panel.svc.status().received == 7
    });
    assert_eq!(texts(&panel), ["data: \"a\""]);
    // Six waited, four fit: two dropped in the Studio (the idle consumer's five are not
    // counted).
    panel.svc.resume();
    assert_eq!(frame(&mut panel), ["reset"]);
    assert_eq!(texts(&panel), ["data: \"d\"", "data: \"e\"", "data: \"f\"", "data: \"g\""]);
    assert_eq!(panel.svc.status().studio_dropped, 2);

    // Clearing keeps the stream; binding the same topic again changes nothing.
    panel.svc.clear();
    assert_eq!(frame(&mut panel), ["reset"]);
    panel.svc.bind(source("r1"), "/chatter".into()).unwrap();
    agent.publish_json("/chatter", &json!({"data": "h"})).unwrap();
    h.until_rows(&mut panel, &["data: \"h\""]);
    assert_eq!(panel.svc.status().received, 8);
    // Unbinding releases the subscription (once the idle consumer is gone too).
    drop(idle);
    panel.svc.unbind();
    assert_eq!(frame(&mut panel), ["reset"]);
    h.pump_until("the subscription released", |_| agent.subscriber_count("/chatter") == 0);
}

#[test]
fn after_an_agent_restart_the_panel_resumes_without_messages_of_the_old_session() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1");
    let mut panel = h.topic_panel(TopicPanelLimits::default());
    panel.svc.bind(source("r1"), "/chatter".into()).unwrap();
    h.until_subscribed(&agent);
    agent.publish_json("/chatter", &json!({"data": "one"})).unwrap();
    h.until_rows(&mut panel, &["data: \"one\""]);

    // A half-dead connection: the old stream still delivers after the reconnect. Meanwhile
    // the rows stay, marked offline.
    agent.detach_streams();
    h.until_state("r1", Reconnecting);
    frame(&mut panel);
    assert!(!panel.svc.status().online && panel.svc.status().open);
    assert_eq!(texts(&panel), ["data: \"one\""]);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    h.until_subscribed(&agent);
    let stale = agent.encode_json("/chatter", &json!({"data": "stale"})).unwrap();
    agent.publish_detached("/chatter", stale);
    agent.publish_json("/chatter", &json!({"data": "two"})).unwrap();
    h.until_rows(&mut panel, &["data: \"one\"", "data: \"two\""]);
    assert!(panel.svc.status().online);

    // The Agent restarts: it does not know the topic for a while (the subscription fails
    // and is retried), then the talker is back.
    agent.remove_topic("/chatter");
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    h.pump_until("the failed subscription", |_| {
        frame(&mut panel);
        panel.svc.status().error.is_some()
    });
    let status = panel.svc.status().clone();
    assert_eq!((status.error.unwrap().code, status.retrying), (ErrorCode::NotFound, true));
    agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
    h.clock.advance(Duration::from_secs(1));
    h.until_subscribed(&agent);
    agent.publish_json("/chatter", &json!({"data": "three"})).unwrap();
    h.until_rows(&mut panel, &["data: \"one\"", "data: \"two\"", "data: \"three\""]);
    let status = panel.svc.status();
    assert!(status.online && status.error.is_none(), "{status:?}");
    assert_eq!(status.received, 3);

    // The connection is removed: the stream closes, the rows stay.
    h.connections.call(|s, _| s.remove(&source("r1"))).unwrap().unwrap();
    frame(&mut panel);
    assert!(!panel.svc.status().open && !panel.svc.status().online);
    assert_eq!(panel.svc.len(), 3);
    // Added again, the same topic binds again (a closed stream is not kept).
    h.connect("r1");
    panel.svc.bind(source("r1"), "/chatter".into()).unwrap();
    assert!(panel.svc.status().open);
    h.until_subscribed(&agent);
    agent.publish_json("/chatter", &json!({"data": "four"})).unwrap();
    h.until_rows(&mut panel, &["data: \"four\""]);
}

/// Rows as `depth+label detail`, `+` / `-` for collapsed / expanded, `~` when disconnected.
fn tree(panel: &GraphViewList) -> Vec<String> {
    panel
        .svc
        .rows()
        .iter()
        .map(|r| {
            let mark = if !r.expandable {
                " "
            } else if r.expanded {
                "-"
            } else {
                "+"
            };
            let offline = if r.data.connected { "" } else { " ~" };
            format!("{}{mark}{} {}{offline}", "  ".repeat(r.depth()), r.data.label, r.data.detail).trim_end().to_owned()
        })
        .collect()
}

fn graph_frame(panel: &mut GraphViewList) -> Vec<String> {
    panel.log.clear();
    GraphPanelService::tick(panel);
    std::mem::take(&mut panel.log)
}

/// Toggles the row labelled `label` and shows the change.
fn toggle(panel: &mut GraphViewList, label: &str) -> Vec<String> {
    let index = panel.svc.rows().iter().position(|r| r.data.label == label).unwrap_or_else(|| panic!("no row {label}"));
    assert!(panel.svc.toggle(index));
    graph_frame(panel)
}

#[test]
fn the_graph_panel_shows_the_relations_as_a_tree() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.add_node("/listener");
    agent.add_subscriber("/chatter", "/listener");
    agent.add_node("/server");
    agent.add_service("/add_two_ints", "example_interfaces/srv/AddTwoInts", &["/server"], &["/talker"]);
    agent.add_action("/fibonacci", "example_interfaces/action/Fibonacci", &["/server"], &[]);
    h.connect("r1");
    let mut panel = h.graph_panel();
    h.pump_until("the nodes", |_| {
        graph_frame(&mut panel);
        panel.svc.len() == 3
    });
    assert_eq!(
        tree(&panel),
        ["+/listener 0 pub · 1 sub · 0 srv · 0 cli", "+/server 0 pub · 0 sub · 2 srv · 0 cli", "+/talker 1 pub · 0 sub · 0 srv · 1 cli"]
    );

    // Node → its relations, by group.
    assert_eq!(toggle(&mut panel, "/talker"), ["+3..4", "~2..2"]);
    toggle(&mut panel, "Publishes");
    toggle(&mut panel, "Service clients");
    toggle(&mut panel, "/server");
    toggle(&mut panel, "Action servers");
    assert_eq!(
        tree(&panel),
        [
            "+/listener 0 pub · 1 sub · 0 srv · 0 cli",
            "-/server 0 pub · 0 sub · 2 srv · 0 cli",
            "  +Service servers 1",
            "  -Action servers 1",
            "     /fibonacci",
            "-/talker 1 pub · 0 sub · 0 srv · 1 cli",
            "  -Publishes 1",
            "     /chatter std_msgs/msg/String",
            "  -Service clients 1",
            "     /add_two_ints",
        ]
    );

    // A Graph change shows as the rows it touches; the expansion stays.
    agent.add_node("/logger");
    h.pump_until("the new node", |_| graph_frame(&mut panel) == ["+1..1"]);
    assert_eq!(tree(&panel)[1], " /logger 0 pub · 0 sub · 0 srv · 0 cli");
    assert_eq!(panel.svc.len(), 11);

    // Topic → publishers and subscribers.
    panel.svc.set_view(GraphView::Topics);
    assert_eq!(graph_frame(&mut panel), ["reset"]);
    toggle(&mut panel, "/chatter");
    toggle(&mut panel, "Publishers");
    toggle(&mut panel, "Subscribers");
    assert_eq!(tree(&panel), ["-/chatter std_msgs/msg/String", "  -Publishers 1", "     /talker", "  -Subscribers 1", "     /listener"]);

    // Services and actions → servers and clients.
    panel.svc.set_view(GraphView::Services);
    graph_frame(&mut panel);
    panel.svc.expand_all();
    graph_frame(&mut panel);
    assert_eq!(
        tree(&panel),
        ["-/add_two_ints example_interfaces/srv/AddTwoInts", "  -Servers 1", "     /server", "  -Clients 1", "     /talker"]
    );
    panel.svc.set_view(GraphView::Actions);
    graph_frame(&mut panel);
    assert_eq!(tree(&panel), ["+/fibonacci example_interfaces/action/Fibonacci"]);

    // A second robot; the filter and the source narrow the roots.
    let other = h.agent("r2");
    other.add_node("/camera");
    h.connect("r2");
    panel.svc.set_view(GraphView::Nodes);
    h.pump_until("both robots", |_| {
        graph_frame(&mut panel);
        panel.svc.rows().iter().filter(|r| r.depth() == 0).count() == 6
    });
    // A root hidden by the filter keeps its expansion.
    toggle(&mut panel, "/listener");
    panel.svc.set_filter("talk");
    graph_frame(&mut panel);
    panel.svc.set_filter("");
    graph_frame(&mut panel);
    assert_eq!(tree(&panel)[1..3], ["-/listener 0 pub · 1 sub · 0 srv · 0 cli", "  +Subscribes 1"]);
    panel.svc.set_filter("TALK");
    graph_frame(&mut panel);
    let roots: Vec<String> =
        panel.svc.rows().iter().filter(|r| r.depth() == 0).map(|r| format!("{} {}", r.data.robot, r.data.label)).collect();
    assert_eq!(roots, ["r1 /talker", "r2 /talker"]);
    panel.svc.set_source(Some(source("r2")));
    graph_frame(&mut panel);
    assert_eq!(tree(&panel), ["+/talker 1 pub · 0 sub · 0 srv · 0 cli"]);

    // A disconnected robot's rows stay, marked; only their contents change.
    h.connections.call(|s, _| s.disconnect(&source("r2"))).unwrap().unwrap();
    h.pump_until("r2 marked", |_| graph_frame(&mut panel) == ["~0..0"]);
    assert_eq!(tree(&panel), ["+/talker 1 pub · 0 sub · 0 srv · 0 cli ~"]);
}
