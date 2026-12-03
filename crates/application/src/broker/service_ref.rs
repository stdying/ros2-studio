//! Typed references to services, as callers hold them.

use std::cell::RefCell;
use std::fmt;
use std::rc::{Rc, Weak};

use super::context::Caller;
use super::error::BrokerError;
use super::registry::{Core, Entry};
use super::service::{InterfaceId, Service, ServiceState};
use crate::error::ErrorInfo;
use crate::model::{Principal, ServiceId};

/// A caller's handle to a service of interface type `S` (`dyn GraphService`). It does not
/// keep the service alive: every call goes through the Broker, which checks that the
/// service is running and that the caller still holds the required capabilities, and
/// records statistics (spec §5.1, §5.4, §5.6).
pub struct ServiceRef<S: ?Sized> {
    caller: Principal,
    service: ServiceId,
    interface: InterfaceId,
    cell: Weak<RefCell<Box<S>>>,
    entry: Weak<Entry>,
    core: Weak<Core>,
}

impl<S: ?Sized> Clone for ServiceRef<S> {
    fn clone(&self) -> ServiceRef<S> {
        ServiceRef {
            caller: self.caller.clone(),
            service: self.service.clone(),
            interface: self.interface.clone(),
            cell: Weak::clone(&self.cell),
            entry: Weak::clone(&self.entry),
            core: Weak::clone(&self.core),
        }
    }
}

impl<S: ?Sized> fmt::Debug for ServiceRef<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceRef").field("service", &self.service).field("caller", &self.caller).finish()
    }
}

impl<S: ?Sized + Service> ServiceRef<S> {
    pub(super) fn new(caller: Principal, entry: &Rc<Entry>, cell: &Rc<RefCell<Box<S>>>, core: &Rc<Core>) -> ServiceRef<S> {
        ServiceRef {
            caller,
            service: entry.descriptor.id.clone(),
            interface: entry.descriptor.interface.clone(),
            cell: Rc::downgrade(cell),
            entry: Rc::downgrade(entry),
            core: Rc::downgrade(core),
        }
    }

    pub fn service_id(&self) -> &ServiceId {
        &self.service
    }

    pub fn interface(&self) -> &InterfaceId {
        &self.interface
    }

    pub fn caller(&self) -> &Principal {
        &self.caller
    }

    /// The service's state; `Stopped` once it is unregistered.
    pub fn state(&self) -> ServiceState {
        self.entry.upgrade().map_or(ServiceState::Stopped, |e| e.state.get())
    }

    /// Calls the service: `f` gets the service and the [`Caller`] (for capability checks
    /// that depend on arguments, and for starting operations). Fails with `UNAVAILABLE`
    /// unless the service is `Running` or `Degraded`, with `PERMISSION_DENIED` if the
    /// caller lacks a capability the service requires. Events the call emits are
    /// dispatched after the outermost call returns.
    pub fn call<R>(&self, f: impl FnOnce(&mut S, &Caller) -> R) -> Result<R, BrokerError> {
        self.call_counted(f, |_| false)
    }

    /// [`call`](Self::call) for methods returning `Result`: Broker and service errors are
    /// both returned as [`ErrorInfo`], and service errors count in the error rate.
    pub fn invoke<T, E: Into<ErrorInfo>>(&self, f: impl FnOnce(&mut S, &Caller) -> Result<T, E>) -> Result<T, ErrorInfo> {
        self.call_counted(f, Result::is_err)?.map_err(Into::into)
    }

    fn call_counted<R>(&self, f: impl FnOnce(&mut S, &Caller) -> R, failed: impl FnOnce(&R) -> bool) -> Result<R, BrokerError> {
        let gone = || BrokerError::Unavailable { service: self.service.clone(), state: ServiceState::Stopped };
        let (Some(core), Some(entry), Some(cell)) = (self.core.upgrade(), self.entry.upgrade(), self.cell.upgrade()) else {
            return Err(gone());
        };
        let state = entry.state.get();
        if !state.is_available() {
            entry.stats.borrow_mut().unavailable += 1;
            return Err(BrokerError::Unavailable { service: self.service.clone(), state });
        }
        core.check_requires(&entry, &self.caller)?;
        let mut service = cell.try_borrow_mut().map_err(|_| BrokerError::Reentrant(self.service.clone()))?;
        let caller = Caller::new(self.caller.clone(), &entry, &core);
        let guard = core.enter();
        let started = core.clock.now();
        let result = f(&mut service, &caller);
        drop(service);
        let took = core.clock.now().saturating_sub(started);
        let failed = failed(&result);
        entry.stats.borrow_mut().record(took, failed);
        // Dispatches the queued events if this was the outermost call.
        drop(guard);
        Ok(result)
    }
}
