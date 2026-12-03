//! Events on the Broker's bus (spec §5.3).

use std::any::Any;
use std::fmt;
use std::rc::Rc;

use super::service::{InterfaceId, ServiceState};
use crate::error::ErrorInfo;
use crate::model::{CorrelationId, EventId, OpId, ServiceId};

/// The payload of an event. Names are `namespace.name` (`graph.node_lost`); each event
/// type documents its fields, and bumps `schema_version` when they change incompatibly.
pub trait EventData: Any + fmt::Debug {
    fn name(&self) -> &str;

    fn schema_version(&self) -> u32 {
        1
    }
}

/// An event as subscribers receive it.
#[derive(Debug)]
pub struct Event {
    pub(crate) id: EventId,
    pub(crate) occurred_at_ns: i64,
    pub(crate) correlation_id: Option<CorrelationId>,
    pub(crate) source: Option<ServiceId>,
    pub(crate) data: Box<dyn EventData>,
}

impl Event {
    pub fn id(&self) -> EventId {
        self.id
    }

    pub fn name(&self) -> &str {
        self.data.name()
    }

    /// Wall-clock time of emission (Unix epoch, nanoseconds).
    pub fn occurred_at_ns(&self) -> i64 {
        self.occurred_at_ns
    }

    pub fn correlation_id(&self) -> Option<&CorrelationId> {
        self.correlation_id.as_ref()
    }

    pub fn schema_version(&self) -> u32 {
        self.data.schema_version()
    }

    /// The emitting service; `None` for the Broker's own events.
    pub fn source(&self) -> Option<&ServiceId> {
        self.source.as_ref()
    }

    /// The payload as `T`, if it is one.
    pub fn data<T: EventData>(&self) -> Option<&T> {
        (self.data.as_ref() as &dyn Any).downcast_ref()
    }

    pub fn data_dyn(&self) -> &dyn EventData {
        self.data.as_ref()
    }
}

/// Whether `name` matches a subscription pattern: `*` (everything), `namespace.*`, or an
/// exact name.
pub fn pattern_matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some("") => true,
        Some(prefix) if prefix.ends_with('.') => name.starts_with(prefix),
        _ => pattern == name,
    }
}

/// `broker.service_unavailable`: a provider became `Degraded` or `Failed` (spec §5.2).
#[derive(Clone, PartialEq, Debug)]
pub struct ServiceUnavailable {
    pub service: ServiceId,
    pub interface: InterfaceId,
    pub state: ServiceState,
    pub error: Option<ErrorInfo>,
}

impl EventData for ServiceUnavailable {
    fn name(&self) -> &str {
        "broker.service_unavailable"
    }
}

/// `broker.operation_finished`: the result of a long-running operation (spec §5.3). The
/// service that ran it supplies the value; cancellation, deadlines and failing services
/// end it with `CANCELLED`, `DEADLINE_EXCEEDED` and `UNAVAILABLE`.
#[derive(Clone, Debug)]
pub struct OperationFinished {
    pub op_id: OpId,
    pub service: ServiceId,
    pub result: Result<Rc<dyn Any>, ErrorInfo>,
}

impl OperationFinished {
    /// The successful result as `T`, if it is one.
    pub fn value<T: Any>(&self) -> Option<&T> {
        self.result.as_ref().ok()?.downcast_ref()
    }

    pub fn error(&self) -> Option<&ErrorInfo> {
        self.result.as_ref().err()
    }
}

impl EventData for OperationFinished {
    fn name(&self) -> &str {
        "broker.operation_finished"
    }
}

/// An event whose payload is JSON: from plugins (spec §5.5) and other emitters without a
/// Rust type.
#[derive(Clone, PartialEq, Debug)]
pub struct JsonEvent {
    pub name: String,
    pub schema_version: u32,
    pub payload: serde_json::Value,
}

impl EventData for JsonEvent {
    fn name(&self) -> &str {
        &self.name
    }

    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}
