//! Errors of the Service Broker.

use std::fmt;

use super::service::{InterfaceId, ServiceState};
use crate::error::{CodedError, ErrorCode};
use crate::model::{Capability, OpId, Principal, ServiceId};

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BrokerError {
    ServiceNotFound(ServiceId),
    /// No provider of the interface, in any version.
    InterfaceNotFound(InterfaceId),
    AlreadyExists(ServiceId),
    /// Interface major versions differ (spec §5.1): what was asked for or declared, and
    /// what is there.
    VersionMismatch {
        requested: InterfaceId,
        available: InterfaceId,
    },
    /// The descriptor's interface, or the requested one, is not the Rust interface type
    /// used (a programming error).
    WrongInterface {
        service: ServiceId,
        interface: InterfaceId,
        expected: InterfaceId,
    },
    /// Registering the service would close a dependency cycle (listed in order).
    DependencyCycle(Vec<ServiceId>),
    PermissionDenied {
        principal: Principal,
        capability: Capability,
        service: ServiceId,
    },
    /// The service is not running (or no longer registered).
    Unavailable {
        service: ServiceId,
        state: ServiceState,
    },
    /// A call reached a service whose method is already running (a call cycle).
    Reentrant(ServiceId),
    OperationNotFound(OpId),
    /// Only the principal that started an operation (or a built-in module) cancels it.
    NotOperationOwner {
        op: OpId,
        principal: Principal,
    },
    TooManyOperations {
        limit: usize,
    },
}

impl CodedError for BrokerError {
    fn code(&self) -> ErrorCode {
        match self {
            BrokerError::ServiceNotFound(_) | BrokerError::InterfaceNotFound(_) | BrokerError::OperationNotFound(_) => ErrorCode::NotFound,
            BrokerError::AlreadyExists(_) => ErrorCode::AlreadyExists,
            BrokerError::VersionMismatch { .. } | BrokerError::DependencyCycle(_) | BrokerError::Reentrant(_) => {
                ErrorCode::FailedPrecondition
            }
            BrokerError::WrongInterface { .. } => ErrorCode::InvalidArgument,
            BrokerError::PermissionDenied { .. } | BrokerError::NotOperationOwner { .. } => ErrorCode::PermissionDenied,
            BrokerError::Unavailable { .. } => ErrorCode::Unavailable,
            BrokerError::TooManyOperations { .. } => ErrorCode::ResourceExhausted,
        }
    }

    /// A service that is not running may come back; operations free up.
    fn retryable(&self) -> bool {
        matches!(self, BrokerError::Unavailable { .. } | BrokerError::TooManyOperations { .. })
    }
}

impl fmt::Display for BrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BrokerError::ServiceNotFound(id) => write!(f, "service `{id}` is not registered"),
            BrokerError::InterfaceNotFound(interface) => write!(f, "no service provides `{interface}`"),
            BrokerError::AlreadyExists(id) => write!(f, "service `{id}` is already registered"),
            BrokerError::VersionMismatch { requested, available } => {
                write!(f, "interface `{requested}` is incompatible with `{available}`")
            }
            BrokerError::WrongInterface { service, interface, expected } => {
                write!(f, "service `{service}` provides `{interface}`, not `{expected}`")
            }
            BrokerError::DependencyCycle(cycle) => {
                let names: Vec<&str> = cycle.iter().map(ServiceId::as_str).collect();
                write!(f, "services depend on each other: {}", names.join(" -> "))
            }
            BrokerError::PermissionDenied { principal, capability, service } => {
                write!(f, "{principal} lacks `{capability}` for service `{service}`")
            }
            BrokerError::Unavailable { service, state } => write!(f, "service `{service}` is unavailable ({state})"),
            BrokerError::Reentrant(id) => write!(f, "service `{id}` was called while it was already running"),
            BrokerError::OperationNotFound(op) => write!(f, "operation {op} is not running"),
            BrokerError::NotOperationOwner { op, principal } => write!(f, "{principal} did not start operation {op}"),
            BrokerError::TooManyOperations { limit } => write!(f, "more than {limit} operations are running"),
        }
    }
}

impl std::error::Error for BrokerError {}
