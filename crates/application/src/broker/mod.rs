//! The Service Broker (spec §5): the only way services, Panels and plugins work together.
//!
//! - **Registration and discovery** (§5.1): services register under a
//!   [`ServiceDescriptor`] as a trait object of their interface type (`Box<dyn
//!   GraphService>`); callers [`get`](Broker::get) a typed [`ServiceRef`]. One interface
//!   may have several providers ([`discover`](Broker::discover)); major versions must
//!   match.
//! - **Lifecycle** (§5.2): [`start_all`](Broker::start_all) starts services after the
//!   providers of their `depends_on` interfaces, [`stop_all`](Broker::stop_all) stops in
//!   reverse; cycles are refused at registration. A service reports `Degraded` / `Failed`
//!   through its [`ServiceContext`]; calls to a failed service return `UNAVAILABLE`.
//! - **Calls** (§5.3): [`ServiceRef::call`] runs a method on the UI thread at once. Long
//!   work is an [`Operation`] (`op_id`, deadline, cancellation); its result arrives as
//!   [`OperationFinished`].
//! - **Events** (§5.3): emitted events are queued and dispatched only after the outermost
//!   call returns, so a subscriber never runs inside the emitter's call stack, and events
//!   a subscriber emits are delivered after the current one, never nested.
//! - **Streams** (§5.3): [`ServiceContext::open_stream`] checks `data.read(<topic>)` and
//!   hands out a [`StreamHandle`]; the data flows through a bounded queue, not the Broker.
//! - **Capabilities** (§5.4): checked at `get` and on every call against the
//!   descriptor's `requires`; per-argument checks through [`Caller::require`]. Built-in
//!   modules hold every capability; Panels and plugins what was [`grant`](Broker::grant)ed.
//! - **Plugins** (§5.5, P9): PluginHost registers a plugin's services like built-in ones
//!   (`Provider::Plugin`), reports their failures, [`revoke`](Broker::revoke)s a plugin's
//!   capabilities and [`unregister`](Broker::unregister)s its services on unload; plugin
//!   events are [`JsonEvent`]s.
//! - **Observability** (§5.6): [`services`](Broker::services) (state, calls, time, error
//!   rate, denials), [`event_stats`](Broker::event_stats), [`streams`](Broker::streams).
//!
//! The Broker lives on the UI thread (the CLI's main loop) and is not `Send`. Deadline
//! timers post [`BrokerMsg`]s through the [`Poster`] given to [`Broker::new`]; the adapter
//! passes them to [`Broker::handle`].

mod context;
mod error;
mod event;
mod registry;
mod service;
mod service_ref;
mod stream;

use std::rc::Rc;
use std::sync::Arc;

pub use context::{Caller, Operation, ServiceContext};
pub use error::BrokerError;
pub use event::{pattern_matches, Event, EventData, JsonEvent, OperationFinished, ServiceUnavailable};
pub use service::{Interface, InterfaceId, Service, ServiceDescriptor, ServiceInfo, ServiceQuery, ServiceState, ServiceStats};
pub use service_ref::ServiceRef;
#[cfg(test)]
pub(crate) use stream::detached_stream;
pub use stream::{Pushed, StreamHandle, StreamInfo, StreamSender};

use self::registry::{Core, Target};
use crate::clock::Clock;
use crate::model::{Capability, ListenerId, OpId, Principal, ServiceId};
use crate::task::Poster;

/// Bounds of the Broker's queues (`CLAUDE.md`: every queue is bounded).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BrokerLimits {
    /// Pending events; beyond it new events are dropped and counted.
    pub event_queue: usize,
    /// Events delivered per dispatch round; the rest wait for the next round (guards
    /// against subscribers that keep emitting in a loop).
    pub dispatch_budget: usize,
    /// Running operations.
    pub operations: usize,
}

impl Default for BrokerLimits {
    fn default() -> BrokerLimits {
        BrokerLimits { event_queue: 10_000, dispatch_budget: 10_000, operations: 1_024 }
    }
}

/// Event bus counters (spec §5.6).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct EventStats {
    pub dispatched: u64,
    pub dropped: u64,
    pub pending: usize,
}

/// Messages from background timers to the Broker.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BrokerMsg {
    /// An operation's deadline passed.
    Deadline(OpId),
}

/// The Service Broker. See the [module documentation](self).
pub struct Broker {
    core: Rc<Core>,
}

impl Broker {
    /// `clock` runs deadline timers; `post` brings their messages back to the UI thread.
    pub fn new(clock: Arc<dyn Clock>, post: Poster<BrokerMsg>) -> Broker {
        Broker::with_limits(clock, post, BrokerLimits::default())
    }

    pub fn with_limits(clock: Arc<dyn Clock>, post: Poster<BrokerMsg>, limits: BrokerLimits) -> Broker {
        Broker { core: Core::new(clock, post, limits) }
    }

    /// Registers a service as interface type `S` (`dyn GraphService`). Fails if the ID is
    /// taken, the descriptor's interface is not `S`'s (`VersionMismatch` if only the major
    /// version differs), or `depends_on` would close a cycle. The service starts with the
    /// next [`start_all`](Self::start_all).
    pub fn register<S: ?Sized + Interface>(&mut self, descriptor: ServiceDescriptor, service: Box<S>) -> Result<(), BrokerError> {
        self.core.register(descriptor, service)
    }

    /// Stops and removes a service (a plugin unloads); its references then return
    /// `UNAVAILABLE`, its subscriptions and the streams it produces end.
    pub fn unregister(&mut self, id: &ServiceId) -> Result<(), BrokerError> {
        let _call = self.core.enter();
        self.core.unregister(id)
    }

    /// A provider of `interface` for `caller` (the first running one in registration
    /// order). Checks the descriptor's `requires`. `VersionMismatch` if only another
    /// major version is registered.
    pub fn get<S: ?Sized + Interface>(&self, caller: &Principal, interface: &InterfaceId) -> Result<ServiceRef<S>, BrokerError> {
        self.core.get(caller, interface)
    }

    /// A specific provider, by service ID.
    pub fn get_service<S: ?Sized + Interface>(&self, caller: &Principal, id: &ServiceId) -> Result<ServiceRef<S>, BrokerError> {
        self.core.get_by_id(caller, id)
    }

    /// The descriptors of the matching services, in registration order.
    pub fn discover(&self, query: &ServiceQuery) -> Vec<ServiceDescriptor> {
        self.core.entries().iter().map(|e| &e.descriptor).filter(|d| query.matches(d)).cloned().collect()
    }

    pub fn start_all(&mut self) {
        let _call = self.core.enter();
        self.core.start_all();
    }

    pub fn stop_all(&mut self) {
        let _call = self.core.enter();
        self.core.stop_all();
    }

    pub fn state(&self, id: &ServiceId) -> Option<ServiceState> {
        self.core.entry(id).map(|e| e.state.get())
    }

    /// Every service with its state and statistics, in registration order.
    pub fn services(&self) -> Vec<ServiceInfo> {
        self.core
            .entries()
            .iter()
            .map(|e| ServiceInfo {
                descriptor: e.descriptor.clone(),
                state: e.state.get(),
                last_error: e.last_error.borrow().clone(),
                stats: *e.stats.borrow(),
            })
            .collect()
    }

    /// Adds capabilities to a Panel or plugin (built-in modules hold all of them).
    pub fn grant(&mut self, principal: Principal, capabilities: Vec<Capability>) {
        self.core.grant(principal, capabilities);
    }

    /// Removes all of a principal's capabilities and closes its streams.
    pub fn revoke(&mut self, principal: &Principal) {
        self.core.revoke(principal);
    }

    /// Calls `handler` with every event matching `pattern` (`*`, `graph.*`, an exact name),
    /// after the call that emitted it returns. For adapters and tools; services use
    /// [`ServiceContext::subscribe`].
    pub fn subscribe(&self, pattern: &str, handler: impl FnMut(&Event) + 'static) -> ListenerId {
        self.core.listen(pattern, Target::Handler(std::cell::RefCell::new(Box::new(handler))))
    }

    pub fn unsubscribe(&self, id: ListenerId) -> bool {
        self.core.unlisten(id)
    }

    /// Dispatches pending events now (normally done when a call returns).
    pub fn dispatch(&self) {
        self.core.dispatch();
    }

    /// Cancels an operation for `caller` (its owner, or a built-in module); it ends with
    /// `CANCELLED`.
    pub fn cancel(&mut self, caller: &Principal, op: OpId) -> Result<(), BrokerError> {
        let _call = self.core.enter();
        self.core.cancel_op(caller, op)
    }

    /// A message posted by a Broker timer.
    pub fn handle(&mut self, msg: BrokerMsg) {
        let _call = self.core.enter();
        match msg {
            BrokerMsg::Deadline(op) => self.core.expire_op(op),
        }
    }

    pub fn event_stats(&self) -> EventStats {
        self.core.event_stats()
    }

    /// Running operations.
    pub fn operation_count(&self) -> usize {
        self.core.operation_count()
    }

    pub fn streams(&self) -> Vec<StreamInfo> {
        self.core.streams()
    }
}

#[cfg(test)]
mod tests;
