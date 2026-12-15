//! The Broker's shared state. Everything lives on the UI thread (`Rc`, `RefCell`); cells
//! are borrowed only briefly and never while a service method runs.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::context::{Operation, ServiceContext};
use super::error::BrokerError;
use super::event::{pattern_matches, Event, EventData, OperationFinished, ServiceUnavailable};
use super::service::{Interface, InterfaceId, ServiceDescriptor, ServiceState, ServiceStats};
use super::service_ref::ServiceRef;
use super::stream::StreamInfo;
use super::{BrokerLimits, BrokerMsg, EventStats};
use crate::clock::{Clock, TimerId};
use crate::error::{ErrorCode, ErrorInfo};
use crate::model::{Capability, CorrelationId, EventId, IdAllocator, ListenerId, OpId, Principal, Provider, ServiceId, StreamId};
use crate::task::Poster;

type StartHook = Box<dyn Fn(&ServiceContext) -> Result<(), ErrorInfo>>;
type StopHook = Box<dyn Fn()>;
type EventHook = Box<dyn Fn(&Event)>;
type Handler = RefCell<Box<dyn FnMut(&Event)>>;

/// A registered service.
pub(super) struct Entry {
    pub(super) descriptor: ServiceDescriptor,
    /// How the service appears when it calls others.
    pub(super) principal: Principal,
    /// `Rc<RefCell<Box<S>>>` for the service's interface type `S`.
    pub(super) cell: Rc<dyn Any>,
    start: StartHook,
    stop: StopHook,
    on_event: EventHook,
    pub(super) state: Cell<ServiceState>,
    pub(super) last_error: RefCell<Option<ErrorInfo>>,
    pub(super) stats: RefCell<ServiceStats>,
}

/// Who receives the events of a subscription.
pub(super) enum Target {
    Service(Weak<Entry>),
    Handler(Handler),
}

pub(super) struct Listener {
    id: ListenerId,
    pattern: String,
    target: Target,
    active: Cell<bool>,
}

struct OpEntry {
    service: ServiceId,
    owner: Principal,
    correlation_id: CorrelationId,
    cancel: CancellationToken,
    timer: Option<TimerId>,
}

struct OpenStream {
    info: StreamInfo,
    open: Arc<AtomicBool>,
}

pub(super) struct Core {
    pub(super) clock: Arc<dyn Clock>,
    post: Poster<BrokerMsg>,
    pub(super) limits: BrokerLimits,
    entries: RefCell<Vec<Rc<Entry>>>,
    grants: RefCell<HashMap<Principal, Vec<Capability>>>,
    queue: RefCell<VecDeque<Event>>,
    event_ids: RefCell<IdAllocator<EventId>>,
    listeners: RefCell<Vec<Rc<Listener>>>,
    listener_ids: RefCell<IdAllocator<ListenerId>>,
    event_stats: Cell<EventStats>,
    /// Nesting of calls into services (and Broker operations); events are dispatched when
    /// it returns to 0.
    depth: Cell<usize>,
    dispatching: Cell<bool>,
    ops: RefCell<HashMap<OpId, OpEntry>>,
    op_ids: RefCell<IdAllocator<OpId>>,
    streams: RefCell<HashMap<StreamId, OpenStream>>,
    stream_ids: RefCell<IdAllocator<StreamId>>,
}

/// Marks a call in progress; dispatches the queued events when the outermost one ends.
pub(super) struct CallGuard(Rc<Core>);

impl Drop for CallGuard {
    fn drop(&mut self) {
        let depth = self.0.depth.get() - 1;
        self.0.depth.set(depth);
        if depth == 0 && !std::thread::panicking() {
            self.0.dispatch();
        }
    }
}

/// Clears the dispatching flag even if a subscriber panics.
struct DispatchGuard<'a>(&'a Cell<bool>);

impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl Core {
    pub(super) fn new(clock: Arc<dyn Clock>, post: Poster<BrokerMsg>, limits: BrokerLimits) -> Rc<Core> {
        Rc::new(Core {
            clock,
            post,
            limits,
            entries: RefCell::default(),
            grants: RefCell::default(),
            queue: RefCell::default(),
            event_ids: RefCell::default(),
            listeners: RefCell::default(),
            listener_ids: RefCell::default(),
            event_stats: Cell::default(),
            depth: Cell::new(0),
            dispatching: Cell::new(false),
            ops: RefCell::default(),
            op_ids: RefCell::default(),
            streams: RefCell::default(),
            stream_ids: RefCell::default(),
        })
    }

    pub(super) fn entries(&self) -> Vec<Rc<Entry>> {
        self.entries.borrow().clone()
    }

    pub(super) fn entry(&self, id: &ServiceId) -> Option<Rc<Entry>> {
        self.entries.borrow().iter().find(|e| e.descriptor.id == *id).cloned()
    }

    pub(super) fn enter(self: &Rc<Self>) -> CallGuard {
        self.depth.set(self.depth.get() + 1);
        CallGuard(Rc::clone(self))
    }

    // --- Registration and lifecycle ---

    pub(super) fn register<S: ?Sized + Interface>(&self, descriptor: ServiceDescriptor, service: Box<S>) -> Result<(), BrokerError> {
        let expected = S::id();
        if descriptor.interface != expected {
            return Err(if descriptor.interface.name() == expected.name() {
                BrokerError::VersionMismatch { requested: descriptor.interface, available: expected }
            } else {
                BrokerError::WrongInterface { service: descriptor.id, interface: descriptor.interface, expected }
            });
        }
        if self.entry(&descriptor.id).is_some() {
            return Err(BrokerError::AlreadyExists(descriptor.id));
        }
        {
            let entries = self.entries.borrow();
            let mut all: Vec<&ServiceDescriptor> = entries.iter().map(|e| &e.descriptor).collect();
            all.push(&descriptor);
            if let Some(cycle) = find_cycle(&all) {
                return Err(BrokerError::DependencyCycle(cycle));
            }
        }

        let cell: Rc<RefCell<Box<S>>> = Rc::new(RefCell::new(service));
        let busy = BrokerError::Reentrant(descriptor.id.clone());
        let (for_start, for_stop, for_events) = (Rc::clone(&cell), Rc::clone(&cell), Rc::clone(&cell));
        let principal = match &descriptor.provider {
            Provider::Builtin => Principal::Builtin(descriptor.id.as_str().to_owned()),
            Provider::Plugin(plugin) => Principal::Plugin(plugin.clone()),
        };
        let entry = Entry {
            descriptor,
            principal,
            cell,
            start: Box::new(move |ctx| for_start.try_borrow_mut().map_err(|_| ErrorInfo::from(busy.clone()))?.start(ctx)),
            stop: Box::new(move || {
                if let Ok(mut service) = for_stop.try_borrow_mut() {
                    service.stop();
                }
            }),
            on_event: Box::new(move |event| {
                // Not borrowable only if the service is inside one of its own methods, which
                // dispatch never interrupts.
                if let Ok(mut service) = for_events.try_borrow_mut() {
                    service.on_event(event);
                }
            }),
            state: Cell::new(ServiceState::Registered),
            last_error: RefCell::new(None),
            stats: RefCell::default(),
        };
        self.entries.borrow_mut().push(Rc::new(entry));
        Ok(())
    }

    pub(super) fn unregister(self: &Rc<Self>, id: &ServiceId) -> Result<(), BrokerError> {
        let entry = self.entry(id).ok_or_else(|| BrokerError::ServiceNotFound(id.clone()))?;
        self.stop_entry(&entry);
        self.remove_service_listeners(&entry);
        self.close_streams(|s| s.service == *id);
        self.entries.borrow_mut().retain(|e| !Rc::ptr_eq(e, &entry));
        Ok(())
    }

    /// Starts every service that is not running, dependencies first (spec §5.2). A
    /// service whose start fails, or whose dependencies are not running, becomes `Failed`.
    pub(super) fn start_all(self: &Rc<Self>) {
        for entry in topological_order(&self.entries()) {
            if entry.state.get().is_available() {
                continue;
            }
            if let Err(error) = self.dependencies_ready(&entry) {
                self.mark_unavailable(&entry, ServiceState::Failed, error);
                continue;
            }
            self.remove_service_listeners(&entry);
            entry.state.set(ServiceState::Starting);
            let ctx = ServiceContext::new(self, &entry);
            match (entry.start)(&ctx) {
                // The service may have reported `Degraded` or `Failed` from `start`.
                Ok(()) if entry.state.get() == ServiceState::Starting => {
                    entry.state.set(ServiceState::Running);
                    *entry.last_error.borrow_mut() = None;
                }
                Ok(()) => {}
                Err(error) => self.mark_unavailable(&entry, ServiceState::Failed, error),
            }
        }
    }

    /// Stops every running service, dependents first.
    pub(super) fn stop_all(self: &Rc<Self>) {
        for entry in topological_order(&self.entries()).iter().rev() {
            self.stop_entry(entry);
        }
    }

    fn stop_entry(&self, entry: &Rc<Entry>) {
        if !entry.state.get().is_available() {
            return;
        }
        entry.state.set(ServiceState::Stopping);
        (entry.stop)();
        entry.state.set(ServiceState::Stopped);
        self.remove_service_listeners(entry);
        let error = ErrorInfo::from(BrokerError::Unavailable { service: entry.descriptor.id.clone(), state: ServiceState::Stopped });
        self.end_ops_of(&entry.descriptor.id, error);
    }

    fn dependencies_ready(&self, entry: &Entry) -> Result<(), ErrorInfo> {
        let entries = self.entries();
        for interface in &entry.descriptor.depends_on {
            let mut providers = entries.iter().filter(|e| e.descriptor.interface == *interface).peekable();
            if providers.peek().is_none() {
                return Err(ErrorInfo::from(BrokerError::InterfaceNotFound(interface.clone())));
            }
            if !providers.any(|p| p.state.get().is_available()) {
                return Err(ErrorInfo::new(ErrorCode::FailedPrecondition, format!("no provider of `{interface}` is running")));
            }
        }
        Ok(())
    }

    /// `Degraded` or `Failed`, with the reason; emits `broker.service_unavailable`. A failed
    /// service's operations end with `UNAVAILABLE`.
    pub(super) fn mark_unavailable(&self, entry: &Entry, state: ServiceState, error: ErrorInfo) {
        entry.state.set(state);
        *entry.last_error.borrow_mut() = Some(error.clone());
        let event = ServiceUnavailable {
            service: entry.descriptor.id.clone(),
            interface: entry.descriptor.interface.clone(),
            state,
            error: Some(error),
        };
        self.emit(None, None, Box::new(event));
        if state == ServiceState::Failed {
            let error = ErrorInfo::from(BrokerError::Unavailable { service: entry.descriptor.id.clone(), state });
            self.end_ops_of(&entry.descriptor.id, error);
        }
    }

    pub(super) fn mark_running(&self, entry: &Entry) {
        if matches!(entry.state.get(), ServiceState::Degraded | ServiceState::Failed) {
            entry.state.set(ServiceState::Running);
            *entry.last_error.borrow_mut() = None;
        }
    }

    // --- Lookup and capabilities ---

    /// A provider of `interface`: the first registered one that is running, else the first
    /// registered one.
    pub(super) fn get<S: ?Sized + Interface>(
        self: &Rc<Self>,
        caller: &Principal,
        interface: &InterfaceId,
    ) -> Result<ServiceRef<S>, BrokerError> {
        let entries = self.entries();
        let mut providers = entries.iter().filter(|e| e.descriptor.interface == *interface);
        let Some(first) = providers.next() else {
            return Err(match entries.iter().find(|e| e.descriptor.interface.name() == interface.name()) {
                Some(other) => BrokerError::VersionMismatch { requested: interface.clone(), available: other.descriptor.interface.clone() },
                None => BrokerError::InterfaceNotFound(interface.clone()),
            });
        };
        let chosen = std::iter::once(first).chain(providers).find(|e| e.state.get().is_available()).unwrap_or(first);
        self.make_ref(caller, chosen)
    }

    pub(super) fn get_by_id<S: ?Sized + Interface>(
        self: &Rc<Self>,
        caller: &Principal,
        id: &ServiceId,
    ) -> Result<ServiceRef<S>, BrokerError> {
        let entry = self.entry(id).ok_or_else(|| BrokerError::ServiceNotFound(id.clone()))?;
        self.make_ref(caller, &entry)
    }

    fn make_ref<S: ?Sized + Interface>(self: &Rc<Self>, caller: &Principal, entry: &Rc<Entry>) -> Result<ServiceRef<S>, BrokerError> {
        let cell = Rc::clone(&entry.cell).downcast::<RefCell<Box<S>>>().map_err(|_| BrokerError::WrongInterface {
            service: entry.descriptor.id.clone(),
            interface: entry.descriptor.interface.clone(),
            expected: S::id(),
        })?;
        self.check_requires(entry, caller)?;
        Ok(ServiceRef::new(caller.clone(), entry, &cell, self))
    }

    /// Built-in modules hold every capability (spec §5.4); others what was granted.
    pub(super) fn allowed(&self, principal: &Principal, needed: &Capability) -> bool {
        matches!(principal, Principal::Builtin(_))
            || self.grants.borrow().get(principal).is_some_and(|held| held.iter().any(|c| c.allows(needed)))
    }

    /// Checks one capability for a call into `entry`; refusals are counted there.
    pub(super) fn check(&self, entry: &Entry, principal: &Principal, needed: &Capability) -> Result<(), BrokerError> {
        if self.allowed(principal, needed) {
            return Ok(());
        }
        entry.stats.borrow_mut().denied += 1;
        Err(BrokerError::PermissionDenied {
            principal: principal.clone(),
            capability: needed.clone(),
            service: entry.descriptor.id.clone(),
        })
    }

    pub(super) fn check_requires(&self, entry: &Entry, principal: &Principal) -> Result<(), BrokerError> {
        entry.descriptor.requires.iter().try_for_each(|needed| self.check(entry, principal, needed))
    }

    pub(super) fn grant(&self, principal: Principal, capabilities: Vec<Capability>) {
        self.grants.borrow_mut().entry(principal).or_default().extend(capabilities);
    }

    /// Removes the principal's capabilities and closes its streams.
    pub(super) fn revoke(&self, principal: &Principal) {
        self.grants.borrow_mut().remove(principal);
        self.close_streams(|s| s.owner == *principal);
    }

    // --- Events ---

    /// Queues an event; it is dispatched when the current call returns. Beyond
    /// `limits.event_queue` pending events, new ones are dropped and counted.
    pub(super) fn emit(&self, source: Option<ServiceId>, correlation_id: Option<CorrelationId>, data: Box<dyn EventData>) {
        let mut queue = self.queue.borrow_mut();
        let mut stats = self.event_stats.get();
        if queue.len() >= self.limits.event_queue {
            stats.dropped += 1;
        } else {
            let id = self.event_ids.borrow_mut().allocate();
            queue.push_back(Event { id, occurred_at_ns: self.clock.wall_ns(), correlation_id, source, data });
        }
        self.event_stats.set(stats);
    }

    pub(super) fn listen(&self, pattern: &str, target: Target) -> ListenerId {
        let id = self.listener_ids.borrow_mut().allocate();
        self.listeners.borrow_mut().push(Rc::new(Listener { id, pattern: pattern.to_owned(), target, active: Cell::new(true) }));
        id
    }

    pub(super) fn unlisten(&self, id: ListenerId) -> bool {
        let mut listeners = self.listeners.borrow_mut();
        let before = listeners.len();
        listeners.retain(|l| {
            let keep = l.id != id;
            l.active.set(l.active.get() && keep);
            keep
        });
        listeners.len() < before
    }

    fn remove_service_listeners(&self, entry: &Rc<Entry>) {
        self.listeners.borrow_mut().retain(|l| {
            let keep = !matches!(&l.target, Target::Service(e) if std::ptr::eq(e.as_ptr(), Rc::as_ptr(entry)));
            l.active.set(l.active.get() && keep);
            keep
        });
    }

    /// Delivers queued events in order, unless a dispatch is already running further up
    /// the stack: events emitted by subscribers are queued and delivered by the running
    /// loop, never nested. At most `limits.dispatch_budget` events per round; the rest wait
    /// for the next one.
    pub(super) fn dispatch(&self) {
        if self.depth.get() > 0 || self.dispatching.replace(true) {
            return;
        }
        let _guard = DispatchGuard(&self.dispatching);
        for _ in 0..self.limits.dispatch_budget {
            let Some(event) = self.queue.borrow_mut().pop_front() else { break };
            let targets: Vec<Rc<Listener>> =
                self.listeners.borrow().iter().filter(|l| pattern_matches(&l.pattern, event.name())).cloned().collect();
            for listener in targets.iter().filter(|l| l.active.get()) {
                match &listener.target {
                    Target::Service(entry) => {
                        if let Some(entry) = entry.upgrade().filter(|e| e.state.get().is_available()) {
                            (entry.on_event)(&event);
                        }
                    }
                    Target::Handler(handler) => {
                        if let Ok(mut handler) = handler.try_borrow_mut() {
                            handler(&event);
                        }
                    }
                }
            }
            let mut stats = self.event_stats.get();
            stats.dispatched += 1;
            self.event_stats.set(stats);
        }
    }

    pub(super) fn event_stats(&self) -> EventStats {
        EventStats { pending: self.queue.borrow().len(), ..self.event_stats.get() }
    }

    // --- Operations ---

    pub(super) fn begin_op(&self, service: &ServiceId, owner: &Principal, deadline: Option<Duration>) -> Result<Operation, BrokerError> {
        let mut ops = self.ops.borrow_mut();
        if ops.len() >= self.limits.operations {
            return Err(BrokerError::TooManyOperations { limit: self.limits.operations });
        }
        let id = self.op_ids.borrow_mut().allocate();
        let timer = deadline.map(|delay| {
            let post = Arc::clone(&self.post);
            self.clock.schedule(delay, Box::new(move || post(BrokerMsg::Deadline(id))))
        });
        let op = Operation { id, correlation_id: CorrelationId::new(id.to_string()), cancel: CancellationToken::new() };
        ops.insert(
            id,
            OpEntry {
                service: service.clone(),
                owner: owner.clone(),
                correlation_id: op.correlation_id.clone(),
                cancel: op.cancel.clone(),
                timer,
            },
        );
        Ok(op)
    }

    /// Ends an operation and emits `broker.operation_finished`; `false` if it had already
    /// ended (cancelled, timed out), so a late result is dropped.
    pub(super) fn finish_op(&self, id: OpId, result: Result<Rc<dyn Any>, ErrorInfo>) -> bool {
        let Some(op) = self.ops.borrow_mut().remove(&id) else { return false };
        if let Some(timer) = op.timer {
            self.clock.cancel(timer);
        }
        if result.is_err() {
            // Stops background work that is still running.
            op.cancel.cancel();
        }
        let event = OperationFinished { op_id: id, service: op.service.clone(), result };
        self.emit(Some(op.service), Some(op.correlation_id), Box::new(event));
        true
    }

    pub(super) fn cancel_op(&self, caller: &Principal, id: OpId) -> Result<(), BrokerError> {
        let owner = self.ops.borrow().get(&id).map(|op| op.owner.clone()).ok_or(BrokerError::OperationNotFound(id))?;
        if owner != *caller && !matches!(caller, Principal::Builtin(_)) {
            return Err(BrokerError::NotOperationOwner { op: id, principal: caller.clone() });
        }
        self.finish_op(id, Err(ErrorInfo::new(ErrorCode::Cancelled, format!("operation {id} was cancelled"))));
        Ok(())
    }

    pub(super) fn expire_op(&self, id: OpId) {
        let error = ErrorInfo::new(ErrorCode::DeadlineExceeded, format!("operation {id} exceeded its deadline"));
        self.finish_op(id, Err(error));
    }

    fn end_ops_of(&self, service: &ServiceId, error: ErrorInfo) {
        let mut ids: Vec<OpId> = self.ops.borrow().iter().filter(|(_, op)| op.service == *service).map(|(id, _)| *id).collect();
        ids.sort();
        for id in ids {
            self.finish_op(id, Err(error.clone()));
        }
    }

    pub(super) fn operation_count(&self) -> usize {
        self.ops.borrow().len()
    }

    // --- Streams ---

    pub(super) fn add_stream(&self, info: StreamInfo, open: Arc<AtomicBool>) {
        self.streams.borrow_mut().insert(info.id, OpenStream { info, open });
    }

    pub(super) fn next_stream_id(&self) -> StreamId {
        self.stream_ids.borrow_mut().allocate()
    }

    pub(super) fn remove_stream(&self, id: StreamId) {
        if let Ok(mut streams) = self.streams.try_borrow_mut() {
            streams.remove(&id);
        }
    }

    fn close_streams(&self, which: impl Fn(&StreamInfo) -> bool) {
        self.streams.borrow_mut().retain(|_, s| {
            let close = which(&s.info);
            if close {
                s.open.store(false, Ordering::Release);
            }
            !close
        });
    }

    pub(super) fn streams(&self) -> Vec<StreamInfo> {
        let mut out: Vec<StreamInfo> =
            self.streams.borrow().values().filter(|s| s.open.load(Ordering::Acquire)).map(|s| s.info.clone()).collect();
        out.sort_by_key(|s| s.id);
        out
    }
}

/// The services `entry` depends on: providers of its `depends_on` interfaces.
fn dependencies<'a>(descriptor: &ServiceDescriptor, all: &'a [&'a ServiceDescriptor]) -> impl Iterator<Item = usize> + 'a {
    let wanted = descriptor.depends_on.clone();
    all.iter().enumerate().filter(move |(_, d)| wanted.contains(&d.interface)).map(|(i, _)| i)
}

/// A dependency cycle among `all`, as service IDs in dependency order.
fn find_cycle(all: &[&ServiceDescriptor]) -> Option<Vec<ServiceId>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
    }
    fn visit(i: usize, all: &[&ServiceDescriptor], marks: &mut [Mark], path: &mut Vec<usize>) -> Option<Vec<ServiceId>> {
        marks[i] = Mark::Open;
        path.push(i);
        for j in dependencies(all[i], all) {
            match marks[j] {
                Mark::Open => {
                    let start = path.iter().position(|&k| k == j).unwrap_or(0);
                    let mut cycle: Vec<ServiceId> = path[start..].iter().map(|&k| all[k].id.clone()).collect();
                    cycle.push(all[j].id.clone());
                    return Some(cycle);
                }
                Mark::New => {
                    if let Some(cycle) = visit(j, all, marks, path) {
                        return Some(cycle);
                    }
                }
                Mark::Done => {}
            }
        }
        path.pop();
        marks[i] = Mark::Done;
        None
    }
    let mut marks = vec![Mark::New; all.len()];
    (0..all.len()).find_map(|i| if marks[i] == Mark::New { visit(i, all, &mut marks, &mut Vec::new()) } else { None })
}

/// Dependencies before dependents; otherwise registration order. Assumes no cycles
/// (rejected at registration).
fn topological_order(entries: &[Rc<Entry>]) -> Vec<Rc<Entry>> {
    let all: Vec<&ServiceDescriptor> = entries.iter().map(|e| &e.descriptor).collect();
    let deps: Vec<Vec<usize>> = all.iter().map(|d| dependencies(d, &all).collect()).collect();
    let mut placed = vec![false; entries.len()];
    let mut order = Vec::with_capacity(entries.len());
    while order.len() < entries.len() {
        let Some(next) = (0..entries.len()).find(|&i| !placed[i] && deps[i].iter().all(|&d| placed[d] || d == i)) else {
            break;
        };
        placed[next] = true;
        order.push(Rc::clone(&entries[next]));
    }
    order
}
