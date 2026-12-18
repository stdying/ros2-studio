//! ConnectionService with fake Agents (spec §13.4, §15.1 Integration): every state
//! transition, backoff on a virtual clock, topic streams (through the Data Engine) across
//! reconnects, several Agents at once, and injected faults.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ros2studio_application::broker::{Broker, BrokerError, BrokerMsg, Interface, ServiceRef, StreamHandle};
use ros2studio_application::error::{CodedError, ErrorCode};
use ros2studio_application::interfaces::connection::{
    ConnectionError, ConnectionMsg, ConnectionService, ConnectionState, ConnectionStateChanged, ConnectionTarget, SubscriptionFailed,
};
use ros2studio_application::interfaces::data::{DataEngine, DataError, StreamRequest};
use ros2studio_application::model::{MessageEnvelope, NumericId, PanelInstanceId, Principal, Secret, SourceId};
use ros2studio_application::pool::ThreadPool;
use ros2studio_application::port::{LinkError, ProtocolVersion, RosLink};
use ros2studio_application::services::connection::{backoff, descriptor, ConnectionDeps, ConnectionServiceImpl};
use ros2studio_application::services::data::{self, DataDeps, DataEngineImpl, DataLimits};
use ros2studio_application::task::Poster;
use ros2studio_application::testing::VirtualClock;
use ros2studio_domain::cdr::DecodedValue;
use ros2studio_fake_agent::{Call, FakeAgent};
use serde_json::json;

use ConnectionState::{Connecting, Disconnected, Incompatible, Live, Reconnecting, Syncing, Unauthorized};

enum AppMsg {
    Broker(BrokerMsg),
    Connection(ConnectionMsg),
    Wake,
}

struct Harness {
    _runtime: tokio::runtime::Runtime,
    clock: Arc<VirtualClock>,
    broker: Broker,
    service: ServiceRef<dyn ConnectionService>,
    data: ServiceRef<dyn DataEngine>,
    rx: Receiver<AppMsg>,
    post_wake: Arc<dyn Fn() + Send + Sync>,
    agents: Arc<Mutex<HashMap<String, FakeAgent>>>,
    /// `(source, state)` as `connection.state_changed` reported them.
    transitions: Rc<RefCell<Vec<(String, ConnectionState)>>>,
    streams: Vec<StreamHandle<Arc<MessageEnvelope>>>,
    received: Vec<Arc<MessageEnvelope>>,
}

fn poster<M: Send + 'static>(tx: &mpsc::Sender<AppMsg>, wrap: fn(M) -> AppMsg) -> Poster<M> {
    let tx = Mutex::new(tx.clone());
    Arc::new(move |m| {
        let _ = tx.lock().unwrap().send(wrap(m));
    })
}

const STRING: &str = "string data";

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
    broker.register::<dyn ConnectionService>(descriptor(), Box::new(ConnectionServiceImpl::new(deps))).unwrap();
    let decode = Arc::new(ThreadPool::new("decode", 2).unwrap());
    let data_deps = DataDeps { clock: clock.clone(), decode, limits: DataLimits::default(), files: None };
    broker.register::<dyn DataEngine>(data::descriptor(), Box::new(DataEngineImpl::new(data_deps))).unwrap();
    broker.start_all();
    let service = broker.get(&Principal::Builtin("test".into()), &<dyn ConnectionService>::id()).unwrap();
    let data = broker.get(&Principal::Builtin("test".into()), &<dyn DataEngine>::id()).unwrap();
    let transitions: Rc<RefCell<Vec<(String, ConnectionState)>>> = Rc::default();
    let sink = Rc::clone(&transitions);
    broker.subscribe("connection.state_changed", move |e| {
        let change = e.data::<ConnectionStateChanged>().unwrap();
        sink.borrow_mut().push((change.source.to_string(), change.state));
    });
    let wake_tx = Mutex::new(tx);
    let post_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.lock().unwrap().send(AppMsg::Wake);
    });
    Harness {
        _runtime: runtime,
        clock,
        broker,
        service,
        data,
        rx,
        post_wake,
        agents,
        transitions,
        streams: Vec::new(),
        received: Vec::new(),
    }
}

fn source(name: &str) -> SourceId {
    SourceId::new(format!("agent:{name}"))
}

impl Harness {
    /// A fake Agent `name` with `/chatter` (`std_msgs/String`) published by `/talker`.
    fn agent(&self, name: &str) -> FakeAgent {
        let agent = FakeAgent::with_clock(name, self.clock.clone());
        agent.add_type("std_msgs/msg/String", STRING).unwrap();
        agent.add_node("/talker");
        agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
        self.agents.lock().unwrap().insert(name.to_owned(), agent.clone());
        agent
    }

    fn connect(&self, name: &str, token: Option<&str>) {
        let target = ConnectionTarget { source_id: source(name), address: name.into(), token: token.map(Secret::new) };
        self.service.call(|s, _| s.connect(target)).unwrap().unwrap();
    }

    fn state(&self, name: &str) -> ConnectionState {
        self.service.call(|s, _| s.connection(&source(name)).unwrap().state).unwrap()
    }

    fn info(&self, name: &str) -> ros2studio_application::interfaces::connection::ConnectionInfo {
        self.service.call(|s, _| s.connection(&source(name)).unwrap()).unwrap()
    }

    fn handle(&mut self, msg: AppMsg) {
        match msg {
            AppMsg::Broker(m) => self.broker.handle(m),
            AppMsg::Connection(m) => self.service.call(|s, _| s.handle(m)).unwrap(),
            AppMsg::Wake => {
                for stream in &self.streams {
                    self.received.extend(stream.drain().items);
                }
            }
        }
        // A frame.
        self.data.call(|s, _| s.tick()).unwrap();
    }

    /// Handles messages until `done` holds; fails after 10 s.
    fn pump_until(&mut self, what: &str, done: impl Fn(&Harness) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}; transitions {:?}", self.transitions.borrow());
            if let Ok(msg) = self.rx.recv_timeout(Duration::from_millis(5)) {
                self.handle(msg);
            }
        }
    }

    /// Handles whatever arrives within `quiet` of the last message.
    fn settle(&mut self) {
        while let Ok(msg) = self.rx.recv_timeout(Duration::from_millis(100)) {
            self.handle(msg);
        }
    }

    fn until_state(&mut self, name: &str, state: ConnectionState) {
        self.pump_until(&format!("{name} {state}"), |h| h.state(name) == state);
    }

    /// The states `name` went through since the last call.
    fn took(&self, name: &str) -> Vec<ConnectionState> {
        let mut transitions = self.transitions.borrow_mut();
        let source = source(name).to_string();
        let (mine, rest): (Vec<_>, Vec<_>) = transitions.drain(..).partition(|(s, _)| *s == source);
        *transitions = rest;
        mine.into_iter().map(|(_, state)| state).collect()
    }

    fn subscribe(&mut self, caller: &Principal, name: &str) -> Result<StreamHandle<Arc<MessageEnvelope>>, DataError> {
        let service: ServiceRef<dyn DataEngine> = self.broker.get(caller, &<dyn DataEngine>::id()).unwrap();
        let request = StreamRequest {
            source: source(name),
            topic: "/chatter".into(),
            max_rate_hz: None,
            capacity: 64,
            wake: Arc::clone(&self.post_wake),
        };
        service.call(|s, caller| s.subscribe(caller, request)).unwrap()
    }

    fn echo(&mut self, name: &str) {
        let handle = self.subscribe(&Principal::Builtin("cli".into()), name).unwrap();
        self.streams.push(handle);
    }

    /// The `data` of the messages received so far, as `source: data`.
    fn texts(&mut self) -> Vec<String> {
        self.received
            .drain(..)
            .map(|m| match m.value.field("data") {
                Some(DecodedValue::String(s)) => format!("{}: {s}", m.source_id),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }
}

fn wait_for_subscriber(h: &mut Harness, agent: &FakeAgent) {
    h.pump_until("the Agent-side subscription", |_| agent.subscriber_count("/chatter") == 1);
    wait_for_watch(h, agent);
}

/// The next heartbeat is scheduled (after the session's first one came back): advancing
/// the clock by the interval fires it.
fn wait_for_heartbeat_timer(h: &mut Harness) {
    h.pump_until("the heartbeat timer", |h| h.clock.pending() == 1);
}

/// `Live` comes with the Graph snapshot; the watch opens right after, in the background.
/// Faults injected before it is open would miss it.
fn wait_for_watch(h: &mut Harness, agent: &FakeAgent) {
    h.pump_until("the Graph watch", |_| agent.watcher_count() == 1);
}

#[test]
fn connecting_goes_through_syncing_to_live() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.set_clock(5_000_000, 0.0);
    h.connect("r1", None);
    h.until_state("r1", Live);
    assert_eq!(h.took("r1"), [Connecting, Syncing, Live]);
    let info = h.info("r1");
    assert_eq!(info.welcome.as_ref().unwrap().robot_id.as_str(), "r1");
    assert_eq!((info.generation, info.attempts, info.last_error), (1, 0, None));
    let graph = h.service.call(|s, _| s.graph(&source("r1"))).unwrap().unwrap();
    assert_eq!(graph.topics[0].name, "/chatter");
    // The heartbeat estimated the Agent's clock offset.
    h.pump_until("the clock offset", |h| h.info("r1").clock_offset_ns.is_some());
    assert_eq!(h.info("r1").clock_offset_ns, Some(5_000_000));
    // A drifting Agent clock: the periodic heartbeat follows it (1000 ppm over 1 s = 1 ms).
    agent.set_clock(5_000_000, 1000.0);
    wait_for_heartbeat_timer(&mut h);
    h.clock.advance(Duration::from_secs(1));
    h.pump_until("the drifted offset", |h| h.info("r1").clock_offset_ns == Some(6_000_000));

    // Graph changes after the snapshot arrive as deltas.
    agent.add_node("/listener");
    h.pump_until("the new node", |h| h.service.call(|s, _| s.graph(&source("r1")).unwrap().nodes.len()).unwrap() == 2);
}

#[test]
fn incompatible_versions_are_not_retried() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.set_protocol(ProtocolVersion { major: 2, minor: 0 });
    h.connect("r1", None);
    h.until_state("r1", Incompatible);
    assert_eq!(h.took("r1"), [Connecting, Incompatible]);
    let error = h.info("r1").last_error.unwrap();
    assert_eq!(error.code, ErrorCode::FailedPrecondition);
    assert_eq!(error.message, "the Agent speaks protocol 2.0, this Studio 1.0");
    // No retry is scheduled, however long we wait.
    assert_eq!(h.clock.pending(), 0);
    h.clock.advance(Duration::from_secs(600));
    h.settle();
    assert_eq!((h.state("r1"), agent.sessions()), (Incompatible, 0));

    // The user retries after the Agent is updated.
    agent.set_protocol(ProtocolVersion { major: 1, minor: 3 });
    h.service.call(|s, _| s.reconnect(&source("r1"))).unwrap().unwrap();
    h.until_state("r1", Live);
}

#[test]
fn rejected_tokens_are_not_retried() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.set_token(Some("s3cret"));
    h.connect("r1", Some("wrong"));
    h.until_state("r1", Unauthorized);
    assert_eq!(h.took("r1"), [Connecting, Unauthorized]);
    assert_eq!(h.info("r1").last_error.unwrap().code, ErrorCode::Unauthenticated);
    assert_eq!(h.clock.pending(), 0);
    h.clock.advance(Duration::from_secs(600));
    h.settle();
    assert_eq!(h.state("r1"), Unauthorized);

    // A missing token too; the right one connects.
    h.agent("r2").set_token(Some("x"));
    h.connect("r2", None);
    h.until_state("r2", Unauthorized);
    let target = ConnectionTarget { source_id: source("r3"), address: "r1".into(), token: Some(Secret::new("s3cret")) };
    h.service.call(|s, _| s.connect(target)).unwrap().unwrap();
    h.until_state("r3", Live);
}

#[test]
fn failures_back_off_exponentially_with_a_new_generation_per_attempt() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.set_online(false);
    h.connect("r1", None);
    h.until_state("r1", Reconnecting);
    assert_eq!(h.took("r1"), [Connecting, Reconnecting]);
    let info = h.info("r1");
    assert_eq!((info.retry_in, info.attempts, info.generation), (Some(Duration::from_secs(1)), 1, 1));
    assert_eq!(info.last_error.unwrap().code, ErrorCode::Unavailable);

    // Nothing before the delay; then a new attempt under generation 2.
    h.clock.advance(Duration::from_millis(999));
    h.settle();
    assert_eq!(h.state("r1"), Reconnecting);
    h.clock.advance(Duration::from_millis(1));
    h.pump_until("the second attempt", |h| h.info("r1").attempts == 2);
    assert_eq!(h.took("r1"), [Connecting, Reconnecting]);
    assert_eq!((h.info("r1").retry_in, h.info("r1").generation), (Some(Duration::from_secs(2)), 2));
    h.clock.advance(Duration::from_secs(2));
    h.pump_until("the third attempt", |h| h.info("r1").attempts == 3);
    assert_eq!(h.info("r1").retry_in, Some(Duration::from_secs(4)));

    // The Agent comes back: the next attempt succeeds and the backoff starts over.
    agent.set_online(true);
    h.clock.advance(Duration::from_secs(4));
    h.until_state("r1", Live);
    assert_eq!(h.took("r1"), [Connecting, Reconnecting, Connecting, Syncing, Live]);
    assert_eq!((h.info("r1").attempts, h.info("r1").generation), (0, 4));
    wait_for_watch(&mut h, &agent);
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    assert_eq!(h.info("r1").retry_in, Some(Duration::from_secs(1)));

    assert_eq!([backoff(1), backoff(3), backoff(6), backoff(40)], [1, 4, 30, 30].map(Duration::from_secs));
}

#[test]
fn failures_while_syncing_and_live_reconnect() {
    let mut h = harness();
    let agent = h.agent("r1");
    // Syncing → Reconnecting: the Graph snapshot fails.
    agent.fail_next(Call::GetGraph, LinkError::Unavailable);
    h.connect("r1", None);
    h.until_state("r1", Reconnecting);
    assert_eq!(h.took("r1"), [Connecting, Syncing, Reconnecting]);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    h.took("r1");

    // Live → Reconnecting: a heartbeat fails (heartbeats run every second).
    wait_for_heartbeat_timer(&mut h);
    agent.fail_next(Call::Heartbeat, LinkError::DeadlineExceeded);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Reconnecting);
    assert_eq!(h.info("r1").last_error.unwrap().code, ErrorCode::DeadlineExceeded);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    h.took("r1");

    // Live → Reconnecting: the streams end.
    wait_for_watch(&mut h, &agent);
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    assert_eq!(h.took("r1"), [Reconnecting]);
}

#[test]
fn resync_required_goes_back_to_syncing() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1", None);
    h.until_state("r1", Live);
    h.took("r1");
    agent.expire_graph_cursor();
    agent.add_node("/late");
    h.pump_until("the resync", |h| h.took_peek("r1").len() >= 2);
    assert_eq!(h.took("r1"), [Syncing, Live]);
    // The new snapshot has the node; the session is the same.
    let graph = h.service.call(|s, _| s.graph(&source("r1"))).unwrap().unwrap();
    assert!(graph.nodes.iter().any(|n| n.name == "/late"));
    assert_eq!((agent.sessions(), h.info("r1").generation), (1, 1));
}

impl Harness {
    fn took_peek(&self, name: &str) -> Vec<ConnectionState> {
        let source = source(name).to_string();
        self.transitions.borrow().iter().filter(|(s, _)| *s == source).map(|(_, state)| *state).collect()
    }
}

#[test]
fn disconnecting_stops_retries_and_drops_late_results() {
    let mut h = harness();
    h.agent("r1");
    // The Hello result arrives after the user disconnected: ignored.
    h.connect("r1", None);
    h.service.call(|s, _| s.disconnect(&source("r1"))).unwrap().unwrap();
    h.settle();
    assert_eq!(h.took("r1"), [Connecting, Disconnected]);

    h.service.call(|s, _| s.reconnect(&source("r1"))).unwrap().unwrap();
    h.until_state("r1", Live);
    h.service.call(|s, _| s.disconnect(&source("r1"))).unwrap().unwrap();
    h.clock.advance(Duration::from_secs(60));
    h.settle();
    assert_eq!(h.took("r1"), [Connecting, Syncing, Live, Disconnected]);
    // The last Graph is kept while disconnected.
    assert!(h.service.call(|s, _| s.graph(&source("r1"))).unwrap().is_some());

    h.service.call(|s, _| s.remove(&source("r1"))).unwrap().unwrap();
    assert!(h.service.call(|s, _| s.connections()).unwrap().is_empty());
    let err = h.service.call(|s, _| s.reconnect(&source("r1"))).unwrap().unwrap_err();
    assert_eq!(err.code(), ErrorCode::NotFound);
}

#[test]
fn echo_resumes_after_a_lost_stream_without_messages_of_the_old_connection() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    agent.publish_json("/chatter", &json!({"data": "one"})).unwrap();
    h.pump_until("one", |h| !h.received.is_empty());
    assert_eq!(h.texts(), ["agent:r1: one"]);

    // A half-dead connection: the client still holds the old streams. The Graph watch
    // ending makes it reconnect.
    agent.detach_streams();
    h.until_state("r1", Reconnecting);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    // A late message through the old stream, then a new one.
    let stale = agent.encode_json("/chatter", &json!({"data": "stale"})).unwrap();
    agent.publish_detached("/chatter", stale);
    agent.publish_json("/chatter", &json!({"data": "two"})).unwrap();
    h.pump_until("two", |h| !h.received.is_empty());
    h.settle();
    assert_eq!(h.texts(), ["agent:r1: two"]);

    // The streams end outright; echo goes on after the reconnect.
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    agent.publish_json("/chatter", &json!({"data": "three"})).unwrap();
    h.pump_until("three", |h| !h.received.is_empty());
    assert_eq!(h.texts(), ["agent:r1: three"]);
    assert_eq!(agent.sessions(), 3);
}

/// An Agent that just restarted has not discovered the topic yet and answers `NOT_FOUND`: a
/// topic subscribed before is retried until it is back (found by the P2-04 E2E). The request
/// still names no type, so the Agent follows the topic's current type and its publishers' QoS.
#[test]
fn after_an_agent_restart_echo_resumes_once_the_topic_is_rediscovered() {
    let mut h = harness();
    let agent = h.agent("r1");
    let failures = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&failures);
    h.broker.subscribe("connection.subscription_failed", move |e| sink.borrow_mut().push(e.data::<SubscriptionFailed>().unwrap().clone()));
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);

    // The restart: connections drop and the Graph is empty for a while.
    agent.remove_topic("/chatter");
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    h.pump_until("the NOT_FOUND", |_| !failures.borrow().is_empty());
    let failure = failures.borrow()[0].clone();
    assert_eq!((failure.error.code, failure.retrying), (ErrorCode::NotFound, true));

    // Discovered again: the retry after the backoff subscribes.
    agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
    h.clock.advance(Duration::from_secs(1));
    h.pump_until("the retried subscription", |_| agent.subscriber_count("/chatter") == 1);
    agent.publish_json("/chatter", &json!({"data": "back"})).unwrap();
    h.pump_until("back", |h| !h.received.is_empty());
    assert_eq!(h.texts(), ["agent:r1: back"]);
    let status = h.data.call(|s, _| s.stream_status(h.streams[0].id())).unwrap().unwrap();
    assert_eq!(status.error, None);
    assert_eq!(h.took("r1"), [Connecting, Syncing, Live, Reconnecting, Connecting, Syncing, Live]);
}

/// P2-04 leftover: a topic the Agent did not know after its restart is subscribed again as
/// soon as the Graph shows it, without waiting for the backoff.
#[test]
fn a_topic_that_shows_up_again_is_subscribed_at_once() {
    let mut h = harness();
    let agent = h.agent("r1");
    let failures = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&failures);
    h.broker.subscribe("connection.subscription_failed", move |e| sink.borrow_mut().push(e.data::<SubscriptionFailed>().unwrap().clone()));
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    agent.remove_topic("/chatter");
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    wait_for_watch(&mut h, &agent);
    h.pump_until("the NOT_FOUND", |_| !failures.borrow().is_empty());
    assert!(failures.borrow()[0].retrying);

    // The Graph delta announcing the topic opens the link; the clock does not move.
    agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
    h.pump_until("the subscription", |_| agent.subscriber_count("/chatter") == 1);
    agent.publish_json("/chatter", &json!({"data": "back at once"})).unwrap();
    h.pump_until("the message", |h| !h.received.is_empty());
    assert_eq!(h.texts(), ["agent:r1: back at once"]);
    // The backoff's retry, when it comes, leaves the open link alone.
    h.clock.advance(Duration::from_secs(1));
    h.settle();
    assert_eq!((agent.subscriber_count("/chatter"), failures.borrow().len()), (1, 1));
}

/// Only links the Agent did not know are retried when the Graph changes: one refused for a
/// limit keeps its backoff, however often its topic changes.
#[test]
fn graph_changes_do_not_skip_the_backoff_of_other_failures() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.fail_next(Call::Subscribe, LinkError::ResourceExhausted);
    let failures = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&failures);
    h.broker.subscribe("connection.subscription_failed", move |e| sink.borrow_mut().push(e.data::<SubscriptionFailed>().unwrap().clone()));
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    wait_for_watch(&mut h, &agent);
    h.pump_until("the refusal", |_| !failures.borrow().is_empty());
    agent.add_node("/talker2");
    agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker", "/talker2"]).unwrap();
    h.settle();
    assert_eq!(agent.subscriber_count("/chatter"), 0, "the topic changed, the backoff holds");
    h.clock.advance(Duration::from_secs(1));
    h.pump_until("the retry after the backoff", |_| agent.subscriber_count("/chatter") == 1);
}

/// A topic never subscribed is refused for good when unknown: a typo does not retry forever.
#[test]
fn an_unknown_topic_is_refused_for_good() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.remove_topic("/chatter");
    let failures = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&failures);
    h.broker.subscribe("connection.subscription_failed", move |e| sink.borrow_mut().push(e.data::<SubscriptionFailed>().unwrap().clone()));
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    h.pump_until("the refusal", |_| !failures.borrow().is_empty());
    let failure = failures.borrow()[0].clone();
    assert_eq!((failure.error.code, failure.retrying), (ErrorCode::NotFound, false));
    agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
    h.clock.advance(Duration::from_secs(60));
    h.settle();
    assert_eq!(agent.subscriber_count("/chatter"), 0);
}

#[test]
fn two_agents_at_once_are_told_apart_by_source() {
    let mut h = harness();
    let (r1, r2) = (h.agent("r1"), h.agent("r2"));
    r2.set_clock(-3_000_000, 0.0);
    h.connect("r1", None);
    h.connect("r2", None);
    h.echo("r1");
    h.echo("r2");
    h.until_state("r1", Live);
    h.until_state("r2", Live);
    wait_for_subscriber(&mut h, &r1);
    wait_for_subscriber(&mut h, &r2);
    h.pump_until("both clock offsets", |h| h.info("r2").clock_offset_ns.is_some());
    r1.publish_json("/chatter", &json!({"data": "a"})).unwrap();
    r2.publish_json("/chatter", &json!({"data": "b"})).unwrap();
    h.pump_until("both messages", |h| h.received.len() == 2);
    let mut texts = h.texts();
    texts.sort();
    assert_eq!(texts, ["agent:r1: a", "agent:r2: b"]);

    // One fails, the other stays live.
    r1.drop_connections();
    h.until_state("r1", Reconnecting);
    assert_eq!(h.state("r2"), Live);
    r2.publish_json("/chatter", &json!({"data": "c"})).unwrap();
    h.pump_until("c", |h| !h.received.is_empty());
    let message = h.received[0].clone();
    assert_eq!(h.texts(), ["agent:r2: c"]);
    // Times: the Agent's receive time, mapped onto the Studio's timeline by the offset.
    assert_eq!(message.receive_time_ns, Some(message.log_time_ns));
    assert_eq!(message.timeline_time_ns, message.log_time_ns + 3_000_000);
}

#[test]
fn bad_cdr_and_out_of_order_messages_do_not_stop_the_stream() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    agent.publish_cdr("/chatter", Bytes::from_static(&[0x00, 0x01, 0x00, 0x00, 0xff]));
    let late = agent.encode_json("/chatter", &json!({"data": "late"})).unwrap();
    agent.publish_with_sequence("/chatter", agent.encode_json("/chatter", &json!({"data": "new"})).unwrap(), 10);
    agent.publish_with_sequence("/chatter", late, 9);
    h.pump_until("two messages", |h| h.received.len() == 2);
    let sequences: Vec<_> = h.received.iter().map(|m| m.sequence).collect();
    assert_eq!(sequences, [Some(10), Some(9)], "delivered as received, in order per subscription");
    assert_eq!(h.texts(), ["agent:r1: new", "agent:r1: late"]);
    let status = h.data.call(|s, _| s.stream_status(h.streams[0].id())).unwrap().unwrap();
    assert_eq!((status.stats.undecodable, status.error), (1, None));
    assert_eq!(h.state("r1"), Live);
}

#[test]
fn refused_subscriptions() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.deny_topic("/chatter");
    let failures = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&failures);
    h.broker.subscribe("connection.subscription_failed", move |e| sink.borrow_mut().push(e.data::<SubscriptionFailed>().unwrap().clone()));
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    h.pump_until("the refusal", |_| !failures.borrow().is_empty());
    assert_eq!(failures.borrow()[0].error.code, ErrorCode::PermissionDenied);
    assert!(!failures.borrow()[0].retrying);
    let status = h.data.call(|s, _| s.stream_status(h.streams[0].id())).unwrap().unwrap();
    assert_eq!(status.error.unwrap().code, ErrorCode::PermissionDenied);
    // The connection is unaffected.
    h.settle();
    assert_eq!(h.state("r1"), Live);

    // The Broker refuses a Panel without `data.read` before anything reaches the Agent.
    let panel = Principal::Panel(PanelInstanceId::from_raw(1));
    let err = h.subscribe(&panel, "r1").unwrap_err();
    assert!(matches!(err, DataError::Broker(BrokerError::PermissionDenied { .. })), "{err:?}");
    // Unknown sources and duplicate connections.
    let err = h.service.call(|s, _| s.connect(ConnectionTarget { source_id: source("r1"), address: "r1".into(), token: None })).unwrap();
    assert!(matches!(err, Err(ConnectionError::AlreadyExists(_))));
    let target = ConnectionTarget { source_id: source("x"), address: "nowhere".into(), token: None };
    assert_eq!(h.service.call(|s, _| s.connect(target)).unwrap(), Err(ConnectionError::Link(LinkError::NotFound)));
}

#[test]
fn credentials_rejected_during_a_session_are_not_retried() {
    let mut h = harness();
    let agent = h.agent("r1");
    // Syncing → Unauthorized: the Graph snapshot is refused.
    agent.fail_next(Call::GetGraph, LinkError::PermissionDenied);
    h.connect("r1", None);
    h.until_state("r1", Unauthorized);
    assert_eq!(h.took("r1"), [Connecting, Syncing, Unauthorized]);

    // Live → Unauthorized: the token is revoked, the next heartbeat is rejected.
    h.service.call(|s, _| s.reconnect(&source("r1"))).unwrap().unwrap();
    h.until_state("r1", Live);
    wait_for_heartbeat_timer(&mut h);
    agent.fail_next(Call::Heartbeat, LinkError::Unauthenticated);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Unauthorized);
    assert_eq!(h.took("r1"), [Connecting, Syncing, Live, Unauthorized]);
    h.clock.advance(Duration::from_secs(600));
    h.settle();
    assert_eq!(h.state("r1"), Unauthorized);
}

#[test]
fn disconnecting_while_reconnecting_cancels_the_retry() {
    let mut h = harness();
    h.agent("r1").set_online(false);
    h.connect("r1", None);
    h.until_state("r1", Reconnecting);
    h.service.call(|s, _| s.disconnect(&source("r1"))).unwrap().unwrap();
    assert_eq!((h.clock.pending(), h.info("r1").retry_in), (0, None));
    h.clock.advance(Duration::from_secs(60));
    h.settle();
    assert_eq!(h.took("r1"), [Connecting, Reconnecting, Disconnected]);
}

#[test]
fn a_subscription_refused_for_a_limit_leaves_the_connection_alone() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.fail_next(Call::Subscribe, LinkError::ResourceExhausted);
    let failures = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&failures);
    h.broker.subscribe("connection.subscription_failed", move |e| sink.borrow_mut().push(e.data::<SubscriptionFailed>().unwrap().clone()));
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    h.pump_until("the refusal", |_| !failures.borrow().is_empty());
    assert_eq!(failures.borrow()[0].error.code, ErrorCode::ResourceExhausted);
    assert!(failures.borrow()[0].retrying);
    h.settle();
    assert_eq!(h.took("r1"), [Connecting, Syncing, Live]);
    assert_eq!(agent.sessions(), 1);
    let status = h.data.call(|s, _| s.stream_status(h.streams[0].id())).unwrap().unwrap();
    assert_eq!(status.error.unwrap().code, ErrorCode::ResourceExhausted);
    // A limit is a passing reason: the stream is tried again after the backoff, alone.
    h.clock.advance(Duration::from_secs(1));
    h.pump_until("the retried subscription", |_| agent.subscriber_count("/chatter") == 1);
    let status = h.data.call(|s, _| s.stream_status(h.streams[0].id())).unwrap().unwrap();
    assert_eq!(status.error, None);
    agent.publish_json("/chatter", &json!({"data": "after the retry"})).unwrap();
    h.pump_until("the message", |h| !h.received.is_empty());
    assert_eq!(h.texts(), ["agent:r1: after the retry"]);
    assert_eq!(agent.sessions(), 1);
}

#[test]
fn messages_are_timed_with_the_offset_of_their_own_session() {
    let mut h = harness();
    let agent = h.agent("r1");
    agent.set_clock(5_000_000, 0.0);
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    agent.publish_json("/chatter", &json!({"data": "one"})).unwrap();
    h.pump_until("one", |h| !h.received.is_empty());
    let one = h.received.remove(0);
    assert_eq!(one.timeline_time_ns, one.log_time_ns - 5_000_000);

    // The Agent restarts with another clock: the old offset is forgotten, and the stream
    // only opens once the new one is known.
    agent.set_clock(9_000_000, 0.0);
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    assert_eq!(h.info("r1").clock_offset_ns, None);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    assert_eq!(h.info("r1").clock_offset_ns, Some(9_000_000));
    agent.publish_json("/chatter", &json!({"data": "two"})).unwrap();
    h.pump_until("two", |h| !h.received.is_empty());
    let two = h.received.remove(0);
    assert_eq!(two.timeline_time_ns, two.log_time_ns - 9_000_000);
    // The second Hello named the first session, so the Agent can end it at once.
    assert_eq!(agent.previous_sessions(), [None, Some("fake-1".to_owned())]);
}

#[test]
fn streams_dropped_by_their_consumer_are_not_opened_again() {
    let mut h = harness();
    let agent = h.agent("r1");
    h.connect("r1", None);
    h.echo("r1");
    h.until_state("r1", Live);
    wait_for_subscriber(&mut h, &agent);
    h.streams.clear();
    agent.drop_connections();
    h.until_state("r1", Reconnecting);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
    h.pump_until("the clock offset", |h| h.info("r1").clock_offset_ns.is_some());
    h.settle();
    assert_eq!(agent.subscriber_count("/chatter"), 0);
}

#[test]
fn endless_resyncs_back_off() {
    let mut h = harness();
    let agent = h.agent("r1");
    for _ in 0..=ros2studio_application::services::connection::MAX_RESYNCS {
        agent.fail_next(Call::GetGraph, LinkError::ResyncRequired);
    }
    h.connect("r1", None);
    h.until_state("r1", Reconnecting);
    assert_eq!(h.took("r1"), [Connecting, Syncing, Reconnecting]);
    assert_eq!(h.info("r1").last_error.unwrap().code, ErrorCode::ResyncRequired);
    h.clock.advance(Duration::from_secs(1));
    h.until_state("r1", Live);
}

/// A watch that keeps answering RESYNC_REQUIRED although the snapshots succeed: the backoff
/// grows from session to session instead of starting over with each snapshot.
#[test]
fn endless_watch_resyncs_back_off_more_and_more() {
    let mut h = harness();
    let agent = h.agent("r1");
    for _ in 0..3 * (ros2studio_application::services::connection::MAX_RESYNCS + 1) {
        agent.fail_next(Call::WatchGraph, LinkError::ResyncRequired);
    }
    h.connect("r1", None);
    h.until_state("r1", Reconnecting);
    assert_eq!(h.info("r1").retry_in, Some(Duration::from_secs(1)));
    h.clock.advance(Duration::from_secs(1));
    h.pump_until("the second failure", |h| h.info("r1").attempts == 2);
    assert_eq!(h.info("r1").retry_in, Some(Duration::from_secs(2)));
    h.clock.advance(Duration::from_secs(2));
    h.pump_until("the third failure", |h| h.info("r1").attempts == 3);
    assert_eq!(h.info("r1").retry_in, Some(Duration::from_secs(4)));
    // The watch works again: once a delta is applied, the backoff starts over.
    h.clock.advance(Duration::from_secs(4));
    h.until_state("r1", Live);
    wait_for_watch(&mut h, &agent);
    agent.add_node("/new");
    h.pump_until("the delta", |h| h.service.call(|s, _| s.graph(&source("r1")).unwrap().nodes.len()).unwrap() == 2);
    assert_eq!(h.info("r1").attempts, 0);
}
