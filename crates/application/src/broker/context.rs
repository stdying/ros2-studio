//! What a service sees of the Broker: its [`ServiceContext`], and the [`Caller`] of each
//! call into it.

use std::any::Any;
use std::rc::{Rc, Weak};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::error::BrokerError;
use super::event::EventData;
use super::registry::{Core, Entry, Target};
use super::service::{Interface, InterfaceId, ServiceState};
use super::service_ref::ServiceRef;
use super::stream::{StreamHandle, StreamInfo, StreamSender};
use crate::error::ErrorInfo;
use crate::model::{Capability, CorrelationId, ListenerId, OpId, Principal, ServiceId};
use crate::wake::WakeQueue;

/// A running long operation (spec §5.3): the `op_id` returned to the caller, the
/// correlation ID of everything it causes, and a token the Broker cancels on `cancel`,
/// deadline or service failure (pass it to `task::spawn_async`).
#[derive(Clone, Debug)]
pub struct Operation {
    pub id: OpId,
    pub correlation_id: CorrelationId,
    pub cancel: CancellationToken,
}

/// Who is calling a service method, for checks that depend on the arguments
/// (`data.read(<topic>)`) and to start operations on the caller's behalf. A service may
/// keep it to check what an operation turns out to need once its background part is done
/// (the file a path leads to); checks then use the caller's capabilities of that time.
#[derive(Clone)]
pub struct Caller {
    principal: Principal,
    entry: Weak<Entry>,
    core: Weak<Core>,
}

impl Caller {
    pub(super) fn new(principal: Principal, entry: &Rc<Entry>, core: &Rc<Core>) -> Caller {
        Caller { principal, entry: Rc::downgrade(entry), core: Rc::downgrade(core) }
    }

    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    /// Fails with `PERMISSION_DENIED` (counted for the called service) unless the caller
    /// holds a capability allowing `needed`.
    pub fn require(&self, needed: &Capability) -> Result<(), BrokerError> {
        match (self.core.upgrade(), self.entry.upgrade()) {
            (Some(core), Some(entry)) => core.check(&entry, &self.principal, needed),
            _ => Ok(()),
        }
    }
}

/// A service's access to the Broker, given to [`Service::start`](super::Service::start).
/// Services keep a clone; it does not keep the Broker alive.
#[derive(Clone)]
pub struct ServiceContext {
    service: ServiceId,
    principal: Principal,
    entry: Weak<Entry>,
    core: Weak<Core>,
}

impl ServiceContext {
    pub(super) fn new(core: &Rc<Core>, entry: &Rc<Entry>) -> ServiceContext {
        ServiceContext {
            service: entry.descriptor.id.clone(),
            principal: entry.principal.clone(),
            entry: Rc::downgrade(entry),
            core: Rc::downgrade(core),
        }
    }

    pub fn service_id(&self) -> &ServiceId {
        &self.service
    }

    /// How this service appears when it calls others (built-in services: `Builtin(<id>)`).
    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    fn unavailable(&self) -> BrokerError {
        BrokerError::Unavailable { service: self.service.clone(), state: ServiceState::Stopped }
    }

    fn parts(&self) -> Option<(Rc<Core>, Rc<Entry>)> {
        Some((self.core.upgrade()?, self.entry.upgrade()?))
    }

    /// Emits an event; it is delivered after the current call returns (spec §5.3).
    pub fn emit(&self, data: impl EventData) {
        if let Some(core) = self.core.upgrade() {
            core.emit(Some(self.service.clone()), None, Box::new(data));
        }
    }

    /// [`emit`](Self::emit) as part of what `correlation_id` identifies (an operation).
    pub fn emit_correlated(&self, data: impl EventData, correlation_id: CorrelationId) {
        if let Some(core) = self.core.upgrade() {
            core.emit(Some(self.service.clone()), Some(correlation_id), Box::new(data));
        }
    }

    /// Delivers events matching `pattern` (`*`, `graph.*`, `graph.node_lost`) to
    /// [`Service::on_event`](super::Service::on_event) while the service runs. Removed
    /// when it stops.
    pub fn subscribe(&self, pattern: &str) -> Option<ListenerId> {
        let (core, entry) = self.parts()?;
        Some(core.listen(pattern, Target::Service(Rc::downgrade(&entry))))
    }

    pub fn unsubscribe(&self, id: ListenerId) {
        if let Some(core) = self.core.upgrade() {
            core.unlisten(id);
        }
    }

    /// Another service, called as this service's principal.
    pub fn get<S: ?Sized + Interface>(&self, interface: &InterfaceId) -> Result<ServiceRef<S>, BrokerError> {
        let core = self.core.upgrade().ok_or_else(|| self.unavailable())?;
        core.get(&self.principal, interface)
    }

    /// Back to `Running` after [`report_degraded`](Self::report_degraded) or
    /// [`report_failed`](Self::report_failed).
    pub fn report_running(&self) {
        if let Some((core, entry)) = self.parts() {
            core.mark_running(&entry);
        }
    }

    /// Working with reduced function (calls still go through); emits
    /// `broker.service_unavailable`.
    pub fn report_degraded(&self, error: ErrorInfo) {
        if let Some((core, entry)) = self.parts() {
            core.mark_unavailable(&entry, ServiceState::Degraded, error);
        }
    }

    /// Not working: calls fail with `UNAVAILABLE`, running operations end with it; emits
    /// `broker.service_unavailable`.
    pub fn report_failed(&self, error: ErrorInfo) {
        if let Some((core, entry)) = self.parts() {
            core.mark_unavailable(&entry, ServiceState::Failed, error);
        }
    }

    /// Starts a long operation for `caller`. With a `deadline`, the Broker ends it with
    /// `DEADLINE_EXCEEDED` when it passes. Fails with `RESOURCE_EXHAUSTED` beyond
    /// [`BrokerLimits::operations`](super::BrokerLimits).
    pub fn begin_op(&self, caller: &Caller, deadline: Option<Duration>) -> Result<Operation, BrokerError> {
        let core = self.core.upgrade().ok_or_else(|| self.unavailable())?;
        core.begin_op(&self.service, &caller.principal, deadline)
    }

    /// Delivers an operation's result as `broker.operation_finished`. Returns `false` (and
    /// emits nothing) if the operation already ended: cancelled, timed out, or unknown.
    pub fn finish_op<T: Any>(&self, id: OpId, result: Result<T, ErrorInfo>) -> bool {
        let Some(core) = self.core.upgrade() else { return false };
        core.finish_op(id, result.map(|value| Rc::new(value) as Rc<dyn Any>))
    }

    /// Cancels an operation on behalf of `caller` (its owner, or a built-in module).
    pub fn cancel_op(&self, caller: &Caller, id: OpId) -> Result<(), BrokerError> {
        let core = self.core.upgrade().ok_or_else(|| self.unavailable())?;
        core.cancel_op(&caller.principal, id)
    }

    /// Hands `caller` a data stream of `topic` (spec §5.3): checks `data.read(<topic>)`,
    /// and returns the consumer's handle and the producer's sender of a bounded queue that
    /// calls `wake` when it becomes non-empty. The data itself never passes through the
    /// Broker.
    pub fn open_stream<T>(
        &self,
        caller: &Caller,
        topic: &str,
        capacity: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(StreamHandle<T>, StreamSender<T>), BrokerError> {
        let (core, entry) = self.parts().ok_or_else(|| self.unavailable())?;
        core.check(&entry, &caller.principal, &Capability::DataRead(topic.to_owned()))?;
        let id = core.next_stream_id();
        let info = StreamInfo { id, owner: caller.principal.clone(), topic: topic.to_owned(), service: self.service.clone() };
        let open = Arc::new(AtomicBool::new(true));
        core.add_stream(info, Arc::clone(&open));
        let queue = WakeQueue::new(capacity, wake);
        Ok(StreamHandle::new(id, topic, queue, open, &core))
    }
}
