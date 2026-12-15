//! Broker unit tests (P1-05 acceptance): lifecycle order, cycles, failing providers,
//! versions, capabilities, non-reentrant events, operations, streams, statistics.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::error::{CodedError, ErrorCode, ErrorInfo};
use crate::model::{EventId, NumericId, PanelInstanceId, PluginId, Provider};
use crate::testing::{channel, VirtualClock};

type Log = Rc<RefCell<Vec<String>>>;

const NAMES: [&str; 4] = ["test:a", "test:b", "test:c", "test:d"];

/// A test interface; `K` selects one of four interface names.
trait Probe<const K: usize>: Service {
    fn hit(&mut self) -> u32;
    fn context(&self) -> ServiceContext;
}

impl<const K: usize> Interface for dyn Probe<K> {
    const NAME: &'static str = NAMES[K];
    const MAJOR: u32 = 1;
}

/// `test:a` in a second major version.
trait ProbeV2: Service {}

impl Interface for dyn ProbeV2 {
    const NAME: &'static str = "test:a";
    const MAJOR: u32 = 2;
}

struct ProbeImpl {
    name: &'static str,
    log: Log,
    ctx: Option<ServiceContext>,
    hits: u32,
    fail_start: bool,
    subscribe: Option<&'static str>,
}

impl ProbeImpl {
    fn new(name: &'static str, log: &Log) -> ProbeImpl {
        ProbeImpl { name, log: Rc::clone(log), ctx: None, hits: 0, fail_start: false, subscribe: None }
    }
}

impl Service for ProbeImpl {
    fn start(&mut self, ctx: &ServiceContext) -> Result<(), ErrorInfo> {
        self.log.borrow_mut().push(format!("start {}", self.name));
        self.ctx = Some(ctx.clone());
        if let Some(pattern) = self.subscribe {
            ctx.subscribe(pattern);
        }
        if self.fail_start {
            return Err(ErrorInfo::new(ErrorCode::Internal, "cannot start"));
        }
        Ok(())
    }

    fn stop(&mut self) {
        self.log.borrow_mut().push(format!("stop {}", self.name));
    }

    fn on_event(&mut self, event: &Event) {
        self.log.borrow_mut().push(format!("{} got {}", self.name, event.name()));
    }
}

impl<const K: usize> Probe<K> for ProbeImpl {
    fn hit(&mut self) -> u32 {
        self.hits += 1;
        self.hits
    }

    fn context(&self) -> ServiceContext {
        self.ctx.clone().expect("started")
    }
}

impl ProbeV2 for ProbeImpl {}

struct Fixture {
    broker: Broker,
    clock: Arc<VirtualClock>,
    rx: Receiver<BrokerMsg>,
    log: Log,
}

fn fixture() -> Fixture {
    fixture_with(BrokerLimits::default())
}

fn fixture_with(limits: BrokerLimits) -> Fixture {
    let clock = Arc::new(VirtualClock::new(1_700_000_000_000_000_000));
    let (post, rx) = channel();
    Fixture { broker: Broker::with_limits(clock.clone(), post, limits), clock, rx, log: Log::default() }
}

fn iface(k: usize) -> InterfaceId {
    InterfaceId::new(NAMES[k], 1)
}

fn descriptor(id: &str, k: usize, depends_on: &[usize]) -> ServiceDescriptor {
    ServiceDescriptor {
        id: ServiceId::new(id),
        interface: iface(k),
        provider: Provider::Builtin,
        requires: vec![],
        depends_on: depends_on.iter().map(|&d| iface(d)).collect(),
    }
}

impl Fixture {
    fn add<const K: usize>(&mut self, d: ServiceDescriptor, probe: ProbeImpl) -> Result<(), BrokerError> {
        self.broker.register::<dyn Probe<K>>(d, Box::new(probe))
    }

    fn probe<const K: usize>(&mut self, id: &'static str, depends_on: &[usize]) {
        let probe = ProbeImpl::new(id, &self.log);
        self.add::<K>(descriptor(id, K, depends_on), probe).unwrap();
    }

    fn get<const K: usize>(&self, caller: &Principal, id: &str) -> Result<ServiceRef<dyn Probe<K>>, BrokerError> {
        self.broker.get_service(caller, &ServiceId::new(id))
    }

    fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    /// Records every event as `name` (or `name: detail` for operations).
    fn record(&self, pattern: &str) -> Rc<RefCell<Vec<String>>> {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&seen);
        self.broker.subscribe(pattern, move |event| {
            let line = match event.data::<OperationFinished>() {
                Some(op) => match &op.result {
                    Ok(_) => format!("{} {} ok", event.name(), op.op_id),
                    Err(e) => format!("{} {} {}", event.name(), op.op_id, e.code),
                },
                None => event.name().to_owned(),
            };
            sink.borrow_mut().push(line);
        });
        seen
    }
}

fn builtin() -> Principal {
    Principal::Builtin("test".into())
}

fn panel(n: u64) -> Principal {
    Principal::Panel(PanelInstanceId::from_raw(n))
}

fn json(name: &str) -> JsonEvent {
    JsonEvent { name: name.into(), schema_version: 1, payload: serde_json::Value::Null }
}

#[test]
fn services_start_in_dependency_order_and_stop_in_reverse() {
    let mut f = fixture();
    // c needs b, b needs a; registered in the opposite order.
    f.probe::<2>("c", &[1]);
    f.probe::<1>("b", &[0]);
    f.probe::<0>("a", &[]);
    let c = f.get::<2>(&builtin(), "c").unwrap();
    assert_eq!(c.state(), ServiceState::Registered);
    assert!(matches!(c.call(|s, _| s.hit()), Err(BrokerError::Unavailable { state: ServiceState::Registered, .. })));

    f.broker.start_all();
    assert_eq!(f.take_log(), ["start a", "start b", "start c"]);
    assert!(f.broker.services().iter().all(|s| s.state == ServiceState::Running));
    assert_eq!(c.call(|s, _| s.hit()), Ok(1));

    f.broker.stop_all();
    assert_eq!(f.take_log(), ["stop c", "stop b", "stop a"]);
    assert!(f.broker.services().iter().all(|s| s.state == ServiceState::Stopped));
    assert_eq!(c.call(|s, _| s.hit()), Err(BrokerError::Unavailable { service: ServiceId::new("c"), state: ServiceState::Stopped }));

    // Starting again restarts all of them, in order.
    f.broker.start_all();
    assert_eq!(f.take_log(), ["start a", "start b", "start c"]);
}

#[test]
fn dependency_cycles_are_refused_at_registration() {
    let mut f = fixture();
    f.probe::<0>("a", &[1]);
    let err = f.add::<1>(descriptor("b", 1, &[0]), ProbeImpl::new("b", &f.log)).unwrap_err();
    assert_eq!(err, BrokerError::DependencyCycle(vec![ServiceId::new("a"), ServiceId::new("b"), ServiceId::new("a")]));
    assert_eq!(err.to_string(), "services depend on each other: a -> b -> a");
    assert_eq!(err.code(), ErrorCode::FailedPrecondition);
    // Depending on its own interface is a cycle too.
    let err = f.add::<2>(descriptor("c", 2, &[2]), ProbeImpl::new("c", &f.log)).unwrap_err();
    assert_eq!(err, BrokerError::DependencyCycle(vec![ServiceId::new("c"), ServiceId::new("c")]));
    assert_eq!(f.broker.discover(&ServiceQuery::all()).len(), 1);
    // Duplicate IDs are refused.
    let err = f.add::<3>(descriptor("a", 3, &[]), ProbeImpl::new("a", &f.log)).unwrap_err();
    assert_eq!(err, BrokerError::AlreadyExists(ServiceId::new("a")));
}

#[test]
fn services_without_running_dependencies_fail() {
    let mut f = fixture();
    let seen = f.record("broker.*");
    let mut a = ProbeImpl::new("a", &f.log);
    a.fail_start = true;
    f.add::<0>(descriptor("a", 0, &[]), a).unwrap();
    f.probe::<1>("b", &[0]);
    f.probe::<2>("c", &[3]);
    f.broker.start_all();

    let info = f.broker.services();
    assert_eq!(info.iter().map(|s| s.state).collect::<Vec<_>>(), [ServiceState::Failed; 3]);
    assert_eq!(info[0].last_error.as_ref().unwrap().message, "cannot start");
    assert_eq!(info[1].last_error.as_ref().unwrap().message, "no provider of `test:a@1` is running");
    assert_eq!(info[2].last_error.as_ref().unwrap().code, ErrorCode::NotFound);
    assert_eq!(f.take_log(), ["start a"], "b and c are not started");
    assert_eq!(*seen.borrow(), ["broker.service_unavailable"; 3]);
}

#[test]
fn failing_providers_make_calls_unavailable() {
    let mut f = fixture();
    f.probe::<0>("a", &[]);
    f.broker.start_all();
    let seen = f.record("broker.*");
    let a = f.get::<0>(&panel(1), "a").unwrap();
    let ctx = a.call(|s, _| s.context()).unwrap();
    let op = a.call(|s, caller| s.context().begin_op(caller, None)).unwrap().unwrap();

    // Degraded: still callable.
    ctx.report_degraded(ErrorInfo::new(ErrorCode::Unavailable, "link down"));
    f.broker.dispatch();
    assert_eq!(a.call(|s, _| s.hit()), Ok(1));
    assert_eq!(f.broker.state(&ServiceId::new("a")), Some(ServiceState::Degraded));

    // Failed: calls return UNAVAILABLE, running operations end with it.
    ctx.report_failed(ErrorInfo::new(ErrorCode::Internal, "plugin trapped"));
    f.broker.dispatch();
    let err = a.call(|s, _| s.hit()).unwrap_err();
    assert_eq!(err, BrokerError::Unavailable { service: ServiceId::new("a"), state: ServiceState::Failed });
    assert_eq!((err.code(), err.retryable()), (ErrorCode::Unavailable, true));
    assert_eq!(
        *seen.borrow(),
        ["broker.service_unavailable", "broker.service_unavailable", &format!("broker.operation_finished {} UNAVAILABLE", op.id)]
    );
    assert!(op.cancel.is_cancelled());

    // Recovery.
    ctx.report_running();
    assert_eq!(a.call(|s, _| s.hit()), Ok(2));

    // Unregistered: references stay safe.
    f.broker.unregister(&ServiceId::new("a")).unwrap();
    assert_eq!(f.take_log(), ["start a", "stop a"]);
    assert!(matches!(a.call(|s, _| s.hit()), Err(BrokerError::Unavailable { state: ServiceState::Stopped, .. })));
    assert_eq!(f.broker.get::<dyn Probe<0>>(&builtin(), &iface(0)).unwrap_err(), BrokerError::InterfaceNotFound(iface(0)));
    let stats = f.broker.services();
    assert!(stats.is_empty());
}

#[test]
fn interface_versions_must_match() {
    let mut f = fixture();
    // The descriptor declares @2, the Rust interface type is @1.
    let mut d = descriptor("a", 0, &[]);
    d.interface = InterfaceId::new("test:a", 2);
    let err = f.add::<0>(d, ProbeImpl::new("a", &f.log)).unwrap_err();
    assert_eq!(err, BrokerError::VersionMismatch { requested: InterfaceId::new("test:a", 2), available: iface(0) });
    assert_eq!(err.to_string(), "interface `test:a@2` is incompatible with `test:a@1`");

    // A descriptor naming another interface is a programming error.
    let mut d = descriptor("a", 0, &[]);
    d.interface = iface(1);
    assert!(matches!(f.add::<0>(d, ProbeImpl::new("a", &f.log)), Err(BrokerError::WrongInterface { .. })));

    // Getting @2 when only @1 is registered.
    f.probe::<0>("a", &[]);
    let err = f.broker.get::<dyn ProbeV2>(&builtin(), &InterfaceId::new("test:a", 2)).unwrap_err();
    assert_eq!(err, BrokerError::VersionMismatch { requested: InterfaceId::new("test:a", 2), available: iface(0) });
    // Asking for @1 with the @2 Rust type.
    assert!(matches!(f.broker.get::<dyn ProbeV2>(&builtin(), &iface(0)), Err(BrokerError::WrongInterface { .. })));
    assert_eq!(InterfaceId::parse("ros2studio:data/query@1"), Some(InterfaceId::new("ros2studio:data/query", 1)));
    assert_eq!(InterfaceId::parse("@1").or(InterfaceId::parse("x@y")), None);
}

#[test]
fn capabilities_are_checked_on_get_and_on_every_call() {
    let mut f = fixture();
    let mut d = descriptor("edit", 0, &[]);
    d.requires = vec![Capability::EditPublish];
    f.add::<0>(d, ProbeImpl::new("edit", &f.log)).unwrap();
    f.broker.start_all();

    let err = f.get::<0>(&panel(1), "edit").unwrap_err();
    assert_eq!(
        err,
        BrokerError::PermissionDenied { principal: panel(1), capability: Capability::EditPublish, service: ServiceId::new("edit") }
    );
    assert_eq!(err.to_string(), "panel-1 lacks `edit.publish` for service `edit`");
    assert_eq!(err.code(), ErrorCode::PermissionDenied);
    assert!(f.get::<0>(&builtin(), "edit").is_ok(), "built-in modules hold every capability");

    f.broker.grant(panel(1), vec![Capability::EditPublish, Capability::DataRead("/robot1/*".into())]);
    let edit = f.get::<0>(&panel(1), "edit").unwrap();
    assert_eq!(edit.call(|s, _| s.hit()), Ok(1));
    // Per-argument checks inside the method.
    let checks = edit
        .call(|_, caller| {
            [caller.require(&Capability::DataRead("/robot1/scan".into())), caller.require(&Capability::DataRead("/robot2/scan".into()))]
        })
        .unwrap();
    assert!(checks[0].is_ok() && checks[1].is_err());

    // Revoked capabilities take effect on the next call.
    f.broker.revoke(&panel(1));
    assert!(matches!(edit.call(|s, _| s.hit()), Err(BrokerError::PermissionDenied { .. })));
    assert_eq!(f.broker.services()[0].stats.denied, 3);
}

#[test]
fn events_are_dispatched_after_the_call_returns_and_never_nested() {
    let mut f = fixture();
    f.probe::<0>("a", &[]);
    let mut b = ProbeImpl::new("b", &f.log);
    b.subscribe = Some("test.second");
    f.add::<1>(descriptor("b", 1, &[]), b).unwrap();
    f.broker.start_all();
    f.take_log();
    let a = f.get::<0>(&builtin(), "a").unwrap();
    let b = f.get::<1>(&builtin(), "b").unwrap();

    // A subscriber of `test.first` emits `test.second` from its callback (through b).
    let (log, b_ref) = (Rc::clone(&f.log), b.clone());
    f.broker.subscribe("test.first", move |_| {
        log.borrow_mut().push("first: begin".into());
        b_ref.call(|s, _| s.context().emit(json("test.second"))).unwrap();
        log.borrow_mut().push("first: end".into());
    });
    let log = Rc::clone(&f.log);
    f.broker.subscribe("test.*", move |e| log.borrow_mut().push(format!("all: {}", e.name())));

    let log = Rc::clone(&f.log);
    a.call(|s, _| {
        s.context().emit(json("test.first"));
        log.borrow_mut().push("a: returns".into());
    })
    .unwrap();
    f.log.borrow_mut().push("caller: after call".into());
    assert_eq!(
        f.take_log(),
        [
            "a: returns",
            "first: begin",
            // `test.second` waits until `test.first` has been delivered to everyone.
            "first: end",
            "all: test.first",
            "b got test.second",
            "all: test.second",
            "caller: after call",
        ]
    );

    // Events of nested calls wait for the outermost call; the subscriber may then call
    // the emitter's caller without a re-entrancy error.
    let (log, a_ref) = (Rc::clone(&f.log), a.clone());
    f.broker.subscribe("test.nested", move |_| log.borrow_mut().push(format!("nested: a.hit = {:?}", a_ref.call(|s, _| s.hit()))));
    a.call(|_, _| {
        b.call(|s, _| s.context().emit(json("test.nested"))).unwrap();
        f.log.borrow_mut().push("a: inner call done".into());
    })
    .unwrap();
    assert_eq!(f.take_log(), ["a: inner call done", "all: test.nested", "nested: a.hit = Ok(1)"]);
}

#[test]
fn event_fields() {
    let mut f = fixture();
    f.probe::<0>("a", &[]);
    f.broker.start_all();
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    f.broker.subscribe("*", move |e| {
        sink.borrow_mut().push((
            e.id(),
            e.name().to_owned(),
            e.occurred_at_ns(),
            e.source().cloned(),
            e.schema_version(),
            e.correlation_id().cloned(),
        ))
    });
    let a = f.get::<0>(&builtin(), "a").unwrap();
    let op = a
        .call(|s, caller| {
            let ctx = s.context();
            ctx.emit(JsonEvent { name: "test.x".into(), schema_version: 3, payload: serde_json::json!({"k": 1}) });
            ctx.begin_op(caller, None).unwrap()
        })
        .unwrap();
    let ctx = a.call(|s, _| s.context()).unwrap();
    assert!(ctx.finish_op(op.id, Ok(42u32)));
    f.broker.dispatch();
    let events = events.borrow();
    let a_id = Some(ServiceId::new("a"));
    assert_eq!(events[0], (EventId::from_raw(1), "test.x".into(), 1_700_000_000_000_000_000, a_id.clone(), 3, None));
    assert_eq!(
        events[1],
        (EventId::from_raw(2), "broker.operation_finished".into(), 1_700_000_000_000_000_000, a_id, 1, Some(op.correlation_id))
    );
    assert_eq!(f.broker.event_stats(), EventStats { dispatched: 2, dropped: 0, pending: 0 });
}

#[test]
fn operations_deliver_results_time_out_and_cancel() {
    let mut f = fixture();
    f.probe::<0>("a", &[]);
    f.broker.start_all();
    let values = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&values);
    f.broker.subscribe("broker.operation_finished", move |e| {
        let op = e.data::<OperationFinished>().unwrap();
        sink.borrow_mut().push((op.op_id, op.value::<u32>().copied(), op.error().map(|e| e.code)));
    });
    let a = f.get::<0>(&panel(1), "a").unwrap();
    let ctx = a.call(|s, _| s.context()).unwrap();
    let begin = |deadline: Option<Duration>| a.call(|s, caller| s.context().begin_op(caller, deadline)).unwrap().unwrap();

    // Result before the deadline: delivered, the timer is cancelled.
    let done = begin(Some(Duration::from_secs(10)));
    assert_eq!(f.clock.pending(), 1);
    assert!(ctx.finish_op(done.id, Ok(42u32)));
    assert_eq!(f.clock.pending(), 0);

    // Deadline: the timer posts a message; the operation ends with DEADLINE_EXCEEDED and
    // its token is cancelled; the late result is dropped.
    let slow = begin(Some(Duration::from_secs(5)));
    f.clock.advance(Duration::from_secs(5));
    let msg = f.rx.try_recv().unwrap();
    assert_eq!(msg, BrokerMsg::Deadline(slow.id));
    f.broker.handle(msg);
    assert!(slow.cancel.is_cancelled());
    assert!(!ctx.finish_op(slow.id, Ok(1u32)));

    // Cancel: only by its owner (or a built-in module).
    let cancelled = begin(None);
    let err = f.broker.cancel(&panel(2), cancelled.id).unwrap_err();
    assert_eq!(err, BrokerError::NotOperationOwner { op: cancelled.id, principal: panel(2) });
    f.broker.cancel(&panel(1), cancelled.id).unwrap();
    assert!(cancelled.cancel.is_cancelled());
    assert_eq!(f.broker.cancel(&panel(1), cancelled.id), Err(BrokerError::OperationNotFound(cancelled.id)));

    assert_eq!(
        *values.borrow(),
        [(done.id, Some(42), None), (slow.id, None, Some(ErrorCode::DeadlineExceeded)), (cancelled.id, None, Some(ErrorCode::Cancelled))]
    );
    assert_eq!(f.broker.operation_count(), 0);
}

#[test]
fn operations_are_bounded() {
    let mut f = fixture_with(BrokerLimits { operations: 2, ..BrokerLimits::default() });
    f.probe::<0>("a", &[]);
    f.broker.start_all();
    let a = f.get::<0>(&builtin(), "a").unwrap();
    let results: Vec<_> = (0..3).map(|_| a.call(|s, caller| s.context().begin_op(caller, None)).unwrap()).collect();
    assert!(results[0].is_ok() && results[1].is_ok());
    let err = results[2].as_ref().unwrap_err();
    assert_eq!((err.code(), err.retryable()), (ErrorCode::ResourceExhausted, true));
}

#[test]
fn streams_are_handed_out_after_a_data_read_check() {
    let mut f = fixture();
    f.probe::<0>("data", &[]);
    f.broker.start_all();
    f.broker.grant(panel(1), vec![Capability::DataRead("/robot1/*".into())]);
    let data = f.get::<0>(&panel(1), "data").unwrap();
    let open = |topic: &str| data.call(|s, caller| s.context().open_stream::<u32>(caller, topic, 4, || {})).unwrap();

    assert!(matches!(open("/robot2/scan"), Err(BrokerError::PermissionDenied { .. })));
    let (handle, sender) = open("/robot1/scan").unwrap();
    assert_eq!(
        f.broker.streams(),
        [StreamInfo { id: handle.id(), owner: panel(1), topic: "/robot1/scan".into(), service: ServiceId::new("data") }]
    );
    // The data goes straight from sender (another thread) to handle.
    std::thread::spawn(move || {
        let pushed: Vec<Pushed> = (0..6).map(|i| sender.push(i)).collect();
        assert_eq!(pushed[..4], [Pushed::Queued; 4]);
        assert_eq!(pushed[4..], [Pushed::DroppedOldest; 2]);
        sender
    })
    .join()
    .map(|sender| {
        let drained = handle.drain();
        assert_eq!((drained.items, drained.dropped), (vec![2, 3, 4, 5], 2));
        // Dropping the handle closes the stream; the producer sees it.
        drop(handle);
        assert_eq!(sender.push(6), Pushed::Closed);
    })
    .unwrap();
    assert!(f.broker.streams().is_empty());

    // Revoking the owner's capabilities closes its streams.
    let (handle, sender) = open("/robot1/odom").unwrap();
    f.broker.revoke(&panel(1));
    assert!(!handle.is_open() && sender.push(1) == Pushed::Closed);
    assert!(f.broker.streams().is_empty());
}

#[test]
fn discovery_and_multiple_providers() {
    let mut f = fixture();
    let mut first = ProbeImpl::new("diag.first", &f.log);
    first.fail_start = true;
    f.add::<0>(descriptor("diag.first", 0, &[]), first).unwrap();
    let mut plugin = descriptor("diag.plugin", 0, &[]);
    plugin.provider = Provider::Plugin(PluginId::new("acme"));
    f.add::<0>(plugin, ProbeImpl::new("diag.plugin", &f.log)).unwrap();
    f.probe::<1>("other", &[]);
    f.broker.start_all();

    let ids = |q: ServiceQuery| f.broker.discover(&q).into_iter().map(|d| d.id.to_string()).collect::<Vec<_>>();
    assert_eq!(ids(ServiceQuery::interface(&iface(0))), ["diag.first", "diag.plugin"]);
    assert_eq!(ids(ServiceQuery { provider: Some(Provider::Plugin(PluginId::new("acme"))), ..ServiceQuery::all() }), ["diag.plugin"]);
    assert_eq!(ids(ServiceQuery::all()).len(), 3);
    // `get` picks the first running provider.
    let diag = f.broker.get::<dyn Probe<0>>(&builtin(), &iface(0)).unwrap();
    assert_eq!(diag.service_id().as_str(), "diag.plugin");
    // A plugin's service calls others as the plugin.
    let ctx = diag.call(|s, _| s.context()).unwrap();
    assert_eq!(ctx.principal(), &Principal::Plugin(PluginId::new("acme")));
    assert!(matches!(ctx.get::<dyn Probe<1>>(&iface(1)), Ok(r) if r.caller() == ctx.principal()));
}

#[test]
fn statistics_count_calls_errors_and_time() {
    let mut f = fixture();
    f.probe::<0>("a", &[]);
    f.broker.start_all();
    let a = f.get::<0>(&builtin(), "a").unwrap();
    let clock = Arc::clone(&f.clock);
    a.call(|_, _| {
        clock.advance(Duration::from_millis(3));
    })
    .unwrap();
    assert_eq!(a.invoke(|s, _| Ok::<_, ErrorInfo>(s.hit())), Ok(1));
    let err = a.invoke(|_, _| Err::<(), _>(BrokerError::OperationNotFound(OpId::from_raw(9)))).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);

    let stats = f.broker.services()[0].stats;
    assert_eq!((stats.calls, stats.errors, stats.max_time), (3, 1, Duration::from_millis(3)));
    assert_eq!(stats.mean_time(), Duration::from_millis(1));
    assert!((stats.error_rate() - 1.0 / 3.0).abs() < 1e-9);
}

#[test]
fn the_event_queue_and_dispatch_rounds_are_bounded() {
    let mut f = fixture_with(BrokerLimits { event_queue: 3, dispatch_budget: 10, ..BrokerLimits::default() });
    f.probe::<0>("a", &[]);
    f.broker.start_all();
    let a = f.get::<0>(&builtin(), "a").unwrap();
    a.call(|s, _| (0..5).for_each(|_| s.context().emit(json("test.burst")))).unwrap();
    assert_eq!(f.broker.event_stats(), EventStats { dispatched: 3, dropped: 2, pending: 0 });

    // Subscribers that keep emitting do not freeze the UI thread: each round stops after
    // the budget, the rest waits.
    let a_ref = a.clone();
    f.broker.subscribe("test.ping", move |_| a_ref.call(|s, _| s.context().emit(json("test.ping"))).unwrap());
    a.call(|s, _| s.context().emit(json("test.ping"))).unwrap();
    assert_eq!(f.broker.event_stats(), EventStats { dispatched: 13, dropped: 2, pending: 1 });
    f.broker.dispatch();
    assert_eq!(f.broker.event_stats(), EventStats { dispatched: 23, dropped: 2, pending: 1 });
}

#[test]
fn reentrant_calls_fail_instead_of_panicking() {
    let mut f = fixture();
    f.probe::<0>("a", &[]);
    f.broker.start_all();
    let a = f.get::<0>(&builtin(), "a").unwrap();
    let again = a.clone();
    let inner = a.call(|_, _| again.call(|s, _| s.hit())).unwrap();
    assert_eq!(inner, Err(BrokerError::Reentrant(ServiceId::new("a"))));
    assert_eq!(a.call(|s, _| s.hit()), Ok(1), "the service is usable afterwards");
}
