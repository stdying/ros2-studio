//! What is registered: service descriptors, interfaces, lifecycle states and statistics.

use std::fmt;
use std::time::Duration;

use super::context::ServiceContext;
use super::event::Event;
use crate::error::ErrorInfo;
use crate::model::{Capability, Provider, ServiceId};

/// An interface: a name and a major version, written `ros2studio:data/query@1` (spec
/// §5.1). Providers and callers of the same name must agree on the major version.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct InterfaceId {
    name: String,
    major: u32,
}

impl InterfaceId {
    pub fn new(name: impl Into<String>, major: u32) -> InterfaceId {
        InterfaceId { name: name.into(), major }
    }

    /// Parses `name@major`; `None` if malformed.
    pub fn parse(text: &str) -> Option<InterfaceId> {
        let (name, major) = text.rsplit_once('@')?;
        (!name.is_empty()).then_some(())?;
        Some(InterfaceId::new(name, major.parse().ok()?))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn major(&self) -> u32 {
        self.major
    }
}

impl fmt::Display for InterfaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.name, self.major)
    }
}

/// A registered service (spec §5.1).
#[derive(Clone, PartialEq, Debug)]
pub struct ServiceDescriptor {
    pub id: ServiceId,
    pub interface: InterfaceId,
    pub provider: Provider,
    /// Capabilities a caller must hold to get and call the service.
    pub requires: Vec<Capability>,
    /// Interfaces whose providers must be running before this service starts.
    pub depends_on: Vec<InterfaceId>,
}

/// Lifecycle hooks every service implements; the Broker calls them on the UI thread.
/// Service interfaces are traits with `Service` as a supertrait.
pub trait Service {
    /// Called once the services it depends on are running. `ctx` is the service's access
    /// to the Broker (events, operations, other services); keep a clone of it.
    fn start(&mut self, ctx: &ServiceContext) -> Result<(), ErrorInfo> {
        let _ = ctx;
        Ok(())
    }

    /// Called before the services it depends on stop.
    fn stop(&mut self) {}

    /// An event matching one of the service's subscriptions
    /// ([`ServiceContext::subscribe`]). Never called while one of the service's own
    /// methods runs (events are dispatched after calls return).
    fn on_event(&mut self, event: &Event) {
        let _ = event;
    }
}

/// Implemented for the trait object type of each service interface, binding the Rust
/// type to its [`InterfaceId`]:
///
/// ```ignore
/// pub trait GraphService: Service { fn nodes(&self) -> &[GraphNode]; }
/// impl Interface for dyn GraphService {
///     const NAME: &'static str = "ros2studio:graph";
///     const MAJOR: u32 = 1;
/// }
/// ```
pub trait Interface: Service + 'static {
    const NAME: &'static str;
    const MAJOR: u32;

    fn id() -> InterfaceId {
        InterfaceId::new(Self::NAME, Self::MAJOR)
    }
}

/// `Registered → Starting → Running ⇄ Degraded → Stopping → Stopped`, and `Failed`
/// (spec §5.2).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ServiceState {
    Registered,
    Starting,
    Running,
    /// Running with reduced function (a connection is down, a plugin restarts); calls
    /// still go through.
    Degraded,
    Stopping,
    Stopped,
    Failed,
}

impl ServiceState {
    /// Whether calls are passed to the service: `Running` and `Degraded`.
    pub fn is_available(self) -> bool {
        matches!(self, ServiceState::Running | ServiceState::Degraded)
    }
}

impl fmt::Display for ServiceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ServiceState::Registered => "registered",
            ServiceState::Starting => "starting",
            ServiceState::Running => "running",
            ServiceState::Degraded => "degraded",
            ServiceState::Stopping => "stopping",
            ServiceState::Stopped => "stopped",
            ServiceState::Failed => "failed",
        })
    }
}

/// Selects services in [`Broker::discover`](super::Broker::discover). Empty fields match
/// everything.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct ServiceQuery {
    /// Interface name, any major version.
    pub interface_name: Option<String>,
    pub major: Option<u32>,
    pub provider: Option<Provider>,
}

impl ServiceQuery {
    pub fn all() -> ServiceQuery {
        ServiceQuery::default()
    }

    /// Every provider of `interface` (name and major version).
    pub fn interface(interface: &InterfaceId) -> ServiceQuery {
        ServiceQuery { interface_name: Some(interface.name().to_owned()), major: Some(interface.major()), provider: None }
    }

    pub fn matches(&self, descriptor: &ServiceDescriptor) -> bool {
        self.interface_name.as_deref().is_none_or(|name| name == descriptor.interface.name())
            && self.major.is_none_or(|major| major == descriptor.interface.major())
            && self.provider.as_ref().is_none_or(|provider| *provider == descriptor.provider)
    }
}

/// Call statistics of one service (spec §5.6).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct ServiceStats {
    /// Calls that reached the service.
    pub calls: u64,
    /// Calls through [`ServiceRef::invoke`](super::ServiceRef::invoke) that returned an
    /// error.
    pub errors: u64,
    /// Calls and `get`s refused for a missing capability.
    pub denied: u64,
    /// Calls refused because the service was not running.
    pub unavailable: u64,
    pub total_time: Duration,
    pub max_time: Duration,
}

impl ServiceStats {
    /// `errors / calls`, 0 without calls.
    pub fn error_rate(&self) -> f64 {
        if self.calls == 0 {
            0.0
        } else {
            self.errors as f64 / self.calls as f64
        }
    }

    pub fn mean_time(&self) -> Duration {
        u32::try_from(self.calls).ok().filter(|&n| n > 0).map_or(Duration::ZERO, |n| self.total_time / n)
    }

    pub(crate) fn record(&mut self, took: Duration, failed: bool) {
        self.calls += 1;
        self.errors += u64::from(failed);
        self.total_time += took;
        self.max_time = self.max_time.max(took);
    }
}

/// A service as the diagnostics page shows it.
#[derive(Clone, PartialEq, Debug)]
pub struct ServiceInfo {
    pub descriptor: ServiceDescriptor,
    pub state: ServiceState,
    /// Why it is `Degraded` or `Failed`.
    pub last_error: Option<ErrorInfo>,
    pub stats: ServiceStats,
}
