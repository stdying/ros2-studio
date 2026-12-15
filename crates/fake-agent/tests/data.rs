//! The Data Engine's live path with fake Agents (spec §8.1–§8.3, §8.8): sources following
//! the connections, shared subscriptions and their rate, a 10 kHz topic with a slow
//! consumer, and the memory budget.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ros2studio_application::broker::{Broker, BrokerMsg, Interface, ServiceRef, StreamHandle};
use ros2studio_application::interfaces::connection::{ConnectionMsg, ConnectionService, ConnectionState, ConnectionTarget};
use ros2studio_application::interfaces::data::{
    DataEngine, DataError, DataSourceChanged, MemoryBudgetExceeded, MessageDropped, StreamRequest, StreamStatus, SubscriptionCreated,
    SubscriptionRemoved,
};
use ros2studio_application::model::{MessageEnvelope, Principal, SourceCapability, SourceId, SourceKind};
use ros2studio_application::pool::ThreadPool;
use ros2studio_application::port::{LinkError, RosLink};
use ros2studio_application::services::connection::{self, ConnectionDeps, ConnectionServiceImpl};
use ros2studio_application::services::data::{self, CacheLimits, DataDeps, DataEngineImpl, DataLimits};
use ros2studio_application::task::Poster;
use ros2studio_application::testing::VirtualClock;
use ros2studio_fake_agent::FakeAgent;
use serde_json::json;

enum AppMsg {
    Broker(BrokerMsg),
    Connection(ConnectionMsg),
    Wake,
}

struct Harness {
    _runtime: tokio::runtime::Runtime,
    clock: Arc<VirtualClock>,
    broker: Broker,
    connections: ServiceRef<dyn ConnectionService>,
    data: ServiceRef<dyn DataEngine>,
    rx: Receiver<AppMsg>,
    wake: Arc<dyn Fn() + Send + Sync>,
    wakes: Arc<AtomicUsize>,
    agents: Arc<Mutex<HashMap<String, FakeAgent>>>,
    events: Rc<RefCell<Vec<String>>>,
}

fn poster<M: Send + 'static>(tx: &mpsc::Sender<AppMsg>, wrap: fn(M) -> AppMsg) -> Poster<M> {
    let tx = Mutex::new(tx.clone());
    Arc::new(move |m| {
        let _ = tx.lock().unwrap().send(wrap(m));
    })
}

fn harness(limits: DataLimits) -> Harness {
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
    // Registered first: start order follows `depends_on`, not registration.
    let decode = Arc::new(ThreadPool::new("decode", 2).unwrap());
    let data_deps = DataDeps { clock: clock.clone(), decode, limits };
    broker.register::<dyn DataEngine>(data::descriptor(), Box::new(DataEngineImpl::new(data_deps))).unwrap();
    broker.register::<dyn ConnectionService>(connection::descriptor(), Box::new(ConnectionServiceImpl::new(deps))).unwrap();
    broker.start_all();
    let test = Principal::Builtin("test".into());
    let connections = broker.get(&test, &<dyn ConnectionService>::id()).unwrap();
    let data = broker.get(&test, &<dyn DataEngine>::id()).unwrap();
    let events: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = Rc::clone(&events);
    broker.subscribe("data.*", move |e| {
        let text = if let Some(c) = e.data::<DataSourceChanged>() {
            format!("source {} {:?}", c.source, c.state.as_ref().map(|s| s.online))
        } else if let Some(c) = e.data::<SubscriptionCreated>() {
            format!("created {}", c.topic)
        } else if let Some(c) = e.data::<SubscriptionRemoved>() {
            format!("removed {}", c.topic)
        } else if let Some(d) = e.data::<MessageDropped>() {
            format!("dropped agent {} studio {}", d.agent, d.studio)
        } else if e.data::<MemoryBudgetExceeded>().is_some() {
            "over budget".to_owned()
        } else {
            e.name().to_owned()
        };
        sink.borrow_mut().push(text);
    });
    let wakes = Arc::new(AtomicUsize::new(0));
    let (wake_tx, counter) = (Mutex::new(tx), Arc::clone(&wakes));
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
        let _ = wake_tx.lock().unwrap().send(AppMsg::Wake);
    });
    Harness { _runtime: runtime, clock, broker, connections, data, rx, wake, wakes, agents, events }
}

fn source(name: &str) -> SourceId {
    SourceId::new(format!("agent:{name}"))
}

type Stream = StreamHandle<Arc<MessageEnvelope>>;

impl Harness {
    fn agent(&self, name: &str) -> FakeAgent {
        let agent = FakeAgent::with_clock(name, self.clock.clone());
        agent.add_type("std_msgs/msg/String", "string data").unwrap();
        agent.add_node("/talker");
        agent.add_topic("/chatter", "std_msgs/msg/String", &["/talker"]).unwrap();
        self.agents.lock().unwrap().insert(name.to_owned(), agent.clone());
        agent
    }

    fn connect(&self, name: &str) {
        let target = ConnectionTarget { source_id: source(name), address: name.into(), token: None };
        self.connections.call(|s, _| s.connect(target)).unwrap().unwrap();
    }

    fn state(&self, name: &str) -> ConnectionState {
        self.connections.call(|s, _| s.connection(&source(name)).unwrap().state).unwrap()
    }

    fn subscribe(&self, name: &str, max_rate_hz: Option<f64>, capacity: usize) -> Stream {
        let request = StreamRequest { source: source(name), topic: "/chatter".into(), max_rate_hz, capacity, wake: Arc::clone(&self.wake) };
        self.data.call(|s, caller| s.subscribe(caller, request)).unwrap().unwrap()
    }

    fn status(&self, stream: &Stream) -> StreamStatus {
        self.data.call(|s, _| s.stream_status(stream.id())).unwrap().unwrap()
    }

    fn tick(&self) {
        self.data.call(|s, _| s.tick()).unwrap();
    }

    /// Handles one message if one comes within 5 ms; `on_wake` drains streams.
    fn step(&mut self, on_wake: &mut dyn FnMut()) {
        match self.rx.recv_timeout(Duration::from_millis(5)) {
            Ok(AppMsg::Broker(m)) => self.broker.handle(m),
            Ok(AppMsg::Connection(m)) => self.connections.call(|s, _| s.handle(m)).unwrap(),
            Ok(AppMsg::Wake) => on_wake(),
            Err(_) => {}
        }
    }

    fn pump_until(&mut self, what: &str, done: impl Fn(&Harness) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.step(&mut || {});
            self.tick();
        }
    }

    /// Connected, and `/chatter` subscribed on the Agent `subscribers` times.
    fn until_subscribed(&mut self, agent: &FakeAgent, rates: &[Option<f64>]) {
        let rates = rates.to_vec();
        let agent = agent.clone();
        self.pump_until(&format!("the Agent subscription at {rates:?}"), move |_| agent.subscription_rates("/chatter") == rates);
    }

    fn take_events(&self) -> Vec<String> {
        std::mem::take(&mut self.events.borrow_mut())
    }
}

fn text(message: &MessageEnvelope) -> String {
    match message.value.field("data") {
        Some(ros2studio_domain::cdr::DecodedValue::String(s)) => s.clone(),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn sources_follow_their_connections() {
    let mut h = harness(DataLimits::default());
    h.agent("r1");
    h.connect("r1");
    h.pump_until("r1 live", |h| h.state("r1") == ConnectionState::Live);
    let state = h.data.call(|s, _| s.source(&source("r1"))).unwrap().unwrap();
    assert!(state.online);
    assert_eq!(state.connection, Some(ConnectionState::Live));
    assert_eq!(state.info.kind, SourceKind::Remote, "a fake address that is not loopback");
    assert_eq!(state.info.robot_id.as_ref().map(|r| r.as_str()), Some("r1"));
    assert!(state.info.can(SourceCapability::Subscribe) && state.info.can(SourceCapability::RateLimit));

    // Disconnected: kept, marked offline, its streams stay open. Removed: gone, and the
    // streams of its consumers close.
    let stream = h.subscribe("r1", None, 4);
    h.connections.call(|s, _| s.disconnect(&source("r1"))).unwrap().unwrap();
    let state = h.data.call(|s, _| s.source(&source("r1"))).unwrap().unwrap();
    assert!(!state.online && stream.is_open());
    h.connections.call(|s, _| s.remove(&source("r1"))).unwrap().unwrap();
    assert_eq!(h.data.call(|s, _| s.sources()).unwrap(), []);
    assert!(!stream.is_open());
    assert_eq!(h.broker.streams(), []);
    let sources: Vec<String> = h.take_events().into_iter().filter(|e| e.starts_with("source")).collect();
    assert_eq!(
        sources,
        [
            "source agent:r1 Some(false)", // Connecting
            "source agent:r1 Some(true)",  // Syncing
            "source agent:r1 Some(true)",  // Welcome and Live
            "source agent:r1 Some(false)", // Disconnected
            "source agent:r1 None",
        ]
    );
}

#[test]
fn consumers_share_one_subscription_at_the_highest_rate() {
    let mut h = harness(DataLimits::default());
    let agent = h.agent("r1");
    h.connect("r1");
    // A rate must be positive: 0 is not "unlimited".
    for bad in [0.0, -1.0, f64::NAN] {
        let request = StreamRequest {
            source: source("r1"),
            topic: "/chatter".into(),
            max_rate_hz: Some(bad),
            capacity: 1,
            wake: Arc::clone(&h.wake),
        };
        let refused = h.data.call(|s, caller| s.subscribe(caller, request)).unwrap();
        assert_eq!(refused.unwrap_err(), DataError::InvalidRate);
    }
    let slow = h.subscribe("r1", Some(10.0), 16);
    let fast = h.subscribe("r1", Some(50.0), 16);
    h.until_subscribed(&agent, &[Some(50.0)]);
    agent.publish_json("/chatter", &json!({"data": "both"})).unwrap();
    let got = RefCell::new((0, 0));
    h.pump_until("the message in both streams", |_| {
        let mut got = got.borrow_mut();
        (got.0, got.1) = (got.0 + slow.drain().items.len(), got.1 + fast.drain().items.len());
        *got == (1, 1)
    });
    // One subscription, its type definition in the Schema Registry.
    let subscriptions = h.data.call(|s, _| s.subscriptions()).unwrap();
    assert_eq!(subscriptions.len(), 1);
    assert_eq!((subscriptions[0].consumers, subscriptions[0].max_rate_hz), (2, Some(50.0)));
    assert_eq!(subscriptions[0].type_name.as_deref(), Some("std_msgs/msg/String"));
    assert!(h.data.call(|s, _| s.schema(&source("r1"), "std_msgs/msg/String")).unwrap().is_some());
    // Rates and latencies are measured per second of the clock.
    h.tick();
    h.clock.advance(Duration::from_secs(1));
    h.tick();
    let stats = h.status(&slow).stats;
    assert_eq!(stats.rate_hz, 1.0);
    assert!(stats.decode_latency_max >= stats.decode_latency_mean && stats.decode_latency_max > Duration::ZERO, "{stats:?}");

    // The fast consumer leaves: subscribed again at the rate left.
    drop(fast);
    h.tick();
    h.until_subscribed(&agent, &[Some(10.0)]);
    // A consumer that wants everything lifts the limit.
    let all = h.subscribe("r1", None, 16);
    h.until_subscribed(&agent, &[None]);
    // The last consumer leaves: the network stream is cancelled.
    drop(slow);
    drop(all);
    h.tick();
    h.until_subscribed(&agent, &[]);
    assert_eq!(h.data.call(|s, _| s.subscriptions()).unwrap(), []);
    let lifecycle: Vec<String> = h.take_events().into_iter().filter(|e| e.starts_with("created") || e.starts_with("removed")).collect();
    assert_eq!(lifecycle, ["created /chatter", "removed /chatter"]);
}

/// The acceptance test of P3-01: a 10 kHz topic, a consumer that does not keep up and one
/// that does. Memory stays bounded and every message is accounted for: delivered, dropped
/// on the Agent, or dropped on the Studio (input queue or a consumer's queue).
#[test]
fn ten_kilohertz_with_a_slow_consumer_stays_bounded_and_counts_every_drop() {
    const RATE: usize = 10_000;
    const INPUT: usize = 512;
    const SLOW: usize = 100;
    const FAST: usize = 2_000;
    let cache = CacheLimits { messages: 1_000, bytes: 256 * 1024, window: Duration::from_secs(60) };
    let mut h = harness(DataLimits { input_queue: INPUT, cache, ..DataLimits::default() });
    let agent = h.agent("r1");
    h.connect("r1");
    let slow = h.subscribe("r1", None, SLOW);
    let fast = h.subscribe("r1", None, FAST);
    h.until_subscribed(&agent, &[None]);

    // One second at 10 kHz, paced in 1 ms steps, from another thread.
    let publisher = {
        let agent = agent.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            for i in 0..RATE {
                if i == RATE / 2 {
                    // The Agent's send queue drops some too (reported in the next batch).
                    agent.drop_messages("/chatter", 7);
                }
                agent.publish_json("/chatter", &json!({"data": format!("m{i}")})).unwrap();
                if i % 10 == 9 {
                    let due = start + Duration::from_micros(100 * (i as u64 + 1));
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                }
            }
        })
    };
    let (mut fast_got, mut fast_dropped, mut deepest, mut frames) = (0usize, 0u64, 0usize, 0usize);
    let wakes_before = h.wakes.load(Ordering::Relaxed);
    while !publisher.is_finished() {
        // A frame every few ms: the fast consumer drains, the slow one never does.
        h.step(&mut || {});
        let drained = fast.drain();
        fast_got += drained.items.len();
        fast_dropped += drained.dropped;
        frames += 1;
        h.tick();
        let stats = h.status(&slow).stats;
        deepest = deepest.max(stats.queue_depth);
        assert!(h.data.call(|s, _| s.memory()).unwrap().used_bytes <= cache.bytes + 64 * 1024, "the cache stays bounded");
    }
    publisher.join().unwrap();
    // A last message flushes the Agent's drop counter into a batch.
    let published = RATE + 1;
    agent.publish_json("/chatter", &json!({"data": "last"})).unwrap();
    h.pump_until("every message received", |h| {
        let s = h.status(&slow).stats;
        s.received + s.agent_dropped >= (published + 7) as u64
    });
    // Then decoding settles.
    let mut decoded = h.status(&slow).stats.decoded;
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let now = h.status(&slow).stats.decoded;
        if now == decoded {
            break;
        }
        decoded = now;
    }
    let drained = fast.drain();
    fast_got += drained.items.len();
    fast_dropped += drained.dropped;
    h.tick();

    let stats = h.status(&slow).stats;
    // Agent side: the 7 dropped on purpose, plus whatever its channel could not take.
    assert_eq!(stats.received + stats.agent_dropped, (published + 7) as u64, "{stats:?}");
    assert!(stats.agent_dropped >= 7);
    // Studio side: the input queue drops what decoding did not take in time.
    let input_dropped = stats.received - stats.decoded - stats.undecodable - stats.stale;
    assert_eq!((stats.undecodable, stats.stale), (0, 0));
    // The slow consumer kept the newest SLOW messages and counted the rest as dropped.
    let slow_drained = slow.drain();
    assert_eq!(slow_drained.items.len(), SLOW);
    assert_eq!(slow_drained.dropped, stats.decoded - SLOW as u64);
    assert_eq!(text(slow_drained.items.last().unwrap()), "last");
    assert_eq!(h.status(&slow).dropped, slow_drained.dropped);
    // The fast one got or dropped every decoded message.
    assert_eq!(fast_got as u64 + fast_dropped, stats.decoded);
    assert_eq!(stats.studio_dropped, input_dropped + slow_drained.dropped + fast_dropped);
    // Bounded: queues and cache.
    assert!(deepest <= INPUT + FAST, "queue depth {deepest}");
    assert!(stats.cached <= cache.messages && stats.cached_bytes <= cache.bytes, "{stats:?}");
    // Wakes are merged: at most about one per drain of the fast consumer (plus the slow
    // one's first).
    let wakes = h.wakes.load(Ordering::Relaxed) - wakes_before;
    assert!(wakes <= frames + 3, "{wakes} wakes for {frames} frames");
    // Drops were reported (at most once per subscription and tick).
    assert!(h.take_events().iter().any(|e| e.starts_with("dropped")));
    println!("{stats:?}; input dropped {input_dropped}; {frames} frames; {wakes} wakes");
}

#[test]
fn caches_beyond_the_memory_budget_are_trimmed_largest_first() {
    let cache = CacheLimits { messages: 10_000, bytes: 1 << 20, window: Duration::from_secs(600) };
    let mut h = harness(DataLimits { cache, memory_budget: 64 * 1024, ..DataLimits::default() });
    let agent = h.agent("r1");
    agent.add_topic("/other", "std_msgs/msg/String", &["/talker"]).unwrap();
    h.connect("r1");
    let chatter = h.subscribe("r1", None, 10);
    let other_request =
        StreamRequest { source: source("r1"), topic: "/other".into(), max_rate_hz: None, capacity: 10, wake: Arc::clone(&h.wake) };
    let other = h.data.call(|s, caller| s.subscribe(caller, other_request)).unwrap().unwrap();
    h.until_subscribed(&agent, &[None]);
    h.pump_until("/other subscribed", |_| agent.subscriber_count("/other") == 1);
    let big = "x".repeat(1000);
    for _ in 0..200 {
        agent.publish_json("/chatter", &json!({ "data": big })).unwrap();
    }
    for _ in 0..20 {
        agent.publish_json("/other", &json!({ "data": big })).unwrap();
    }
    h.pump_until("all decoded", |h| {
        let subs = h.data.call(|s, _| s.subscriptions()).unwrap();
        subs.iter().map(|s| s.stats.decoded).sum::<u64>() == 220
    });
    h.tick();
    let memory = h.data.call(|s, _| s.memory()).unwrap();
    assert!(memory.used_bytes <= 64 * 1024 && memory.over_budget, "{memory:?}");
    let cached = |topic: &str| h.data.call(|s, _| s.cached(&source("r1"), topic).len()).unwrap();
    // The large cache gave up its oldest messages; the small one was left alone.
    assert!(cached("/chatter") < 200);
    assert_eq!(cached("/other"), 20);
    assert_eq!(h.take_events().iter().filter(|e| *e == "over budget").count(), 1);
    drop((chatter, other));
}
