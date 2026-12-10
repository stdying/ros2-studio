//! gRPC status → [`LinkError`] (spec §7.4).
//!
//! The Agent puts an `Error` with the protocol's error code into the status details; that
//! code wins. Without details (failures of the connection itself, reported by tonic) the
//! gRPC code is mapped. The status message is the peer's text: it goes to the debug log,
//! never into the error.

use prost::Message;
use ros2studio_application::port::{LinkError, ProtocolVersion};
use tonic::{Code, Status};

use crate::proto;

/// Trailing metadata of a rejected Hello: the Agent's protocol version, e.g. "1.0".
pub(crate) const PROTOCOL_VERSION_TRAILER: &str = "ros2studio-protocol-version";

pub(crate) fn link_error(status: &Status) -> LinkError {
    match detail_code(status) {
        Some(code) => from_error_code(code),
        None => from_grpc(status.code()),
    }
}

/// A failed Hello: `FAILED_PRECONDITION` is the version check (§6.2).
pub(crate) fn hello_error(status: &Status) -> LinkError {
    let precondition = match detail_code(status) {
        Some(code) => code == proto::ErrorCode::FailedPrecondition,
        None => status.code() == Code::FailedPrecondition,
    };
    if !precondition {
        return link_error(status);
    }
    let version = status.metadata().get(PROTOCOL_VERSION_TRAILER).and_then(|v| v.to_str().ok()).and_then(parse_version);
    match version {
        Some(agent) => LinkError::Incompatible { agent },
        None => LinkError::Protocol,
    }
}

fn parse_version(text: &str) -> Option<ProtocolVersion> {
    let (major, minor) = text.split_once('.')?;
    Some(ProtocolVersion { major: major.parse().ok()?, minor: minor.parse().ok()? })
}

fn detail_code(status: &Status) -> Option<proto::ErrorCode> {
    if status.details().is_empty() {
        return None;
    }
    let error = proto::Error::decode(status.details()).ok()?;
    proto::ErrorCode::try_from(error.code).ok().filter(|c| *c != proto::ErrorCode::Unspecified)
}

fn from_error_code(code: proto::ErrorCode) -> LinkError {
    use proto::ErrorCode as E;
    match code {
        E::InvalidArgument | E::AlreadyExists | E::FailedPrecondition => LinkError::InvalidArgument,
        E::NotFound => LinkError::NotFound,
        E::PermissionDenied => LinkError::PermissionDenied,
        E::Unauthenticated => LinkError::Unauthenticated,
        // The Agent ended the call (shutting down, a failed write): the connection is gone.
        E::Unavailable | E::Cancelled => LinkError::Unavailable,
        E::Unimplemented => LinkError::Unimplemented,
        E::DeadlineExceeded => LinkError::DeadlineExceeded,
        E::ResourceExhausted => LinkError::ResourceExhausted,
        E::ResyncRequired => LinkError::ResyncRequired,
        E::Internal | E::Unspecified => LinkError::Internal,
    }
}

fn from_grpc(code: Code) -> LinkError {
    match code {
        Code::InvalidArgument | Code::AlreadyExists | Code::FailedPrecondition => LinkError::InvalidArgument,
        Code::NotFound => LinkError::NotFound,
        Code::PermissionDenied => LinkError::PermissionDenied,
        Code::Unauthenticated => LinkError::Unauthenticated,
        // tonic reports a broken connection as UNKNOWN ("transport error", "error reading a
        // body") or UNAVAILABLE; ABORTED without details is not the resync signal.
        Code::Unavailable | Code::Cancelled | Code::Unknown | Code::Aborted => LinkError::Unavailable,
        Code::Unimplemented => LinkError::Unimplemented,
        Code::DeadlineExceeded => LinkError::DeadlineExceeded,
        // OUT_OF_RANGE: a reply larger than the client's decoding limit.
        Code::ResourceExhausted | Code::OutOfRange => LinkError::ResourceExhausted,
        Code::Ok | Code::DataLoss => LinkError::Protocol,
        Code::Internal => LinkError::Internal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonic::metadata::MetadataMap;

    fn with_detail(code: Code, detail: proto::ErrorCode) -> Status {
        let error = proto::Error { code: detail as i32, message: "peer text".into() };
        Status::with_details(code, "peer text", error.encode_to_vec().into())
    }

    #[test]
    fn the_detail_code_wins() {
        assert_eq!(link_error(&with_detail(Code::Aborted, proto::ErrorCode::ResyncRequired)), LinkError::ResyncRequired);
        assert_eq!(link_error(&Status::aborted("x")), LinkError::Unavailable);
        assert_eq!(link_error(&with_detail(Code::NotFound, proto::ErrorCode::NotFound)), LinkError::NotFound);
        assert_eq!(link_error(&with_detail(Code::Unknown, proto::ErrorCode::Unspecified)), LinkError::Unavailable);
        // Undecodable details fall back to the gRPC code.
        let garbage = Status::with_details(Code::PermissionDenied, "x", vec![0xff, 0xff].into());
        assert_eq!(link_error(&garbage), LinkError::PermissionDenied);
    }

    #[test]
    fn grpc_codes() {
        assert_eq!(link_error(&Status::unknown("transport error")), LinkError::Unavailable);
        assert_eq!(link_error(&Status::out_of_range("message too large")), LinkError::ResourceExhausted);
        assert_eq!(link_error(&Status::failed_precondition("several types")), LinkError::InvalidArgument);
        assert_eq!(link_error(&Status::data_loss("x")), LinkError::Protocol);
        assert_eq!(link_error(&Status::internal("x")), LinkError::Internal);
    }

    #[test]
    fn a_rejected_hello_carries_the_agent_version() {
        let mut metadata = MetadataMap::new();
        metadata.insert(PROTOCOL_VERSION_TRAILER, "2.1".parse().unwrap());
        let error = proto::Error { code: proto::ErrorCode::FailedPrecondition as i32, message: String::new() };
        let status = Status::with_details_and_metadata(Code::FailedPrecondition, "x", error.encode_to_vec().into(), metadata);
        assert_eq!(hello_error(&status), LinkError::Incompatible { agent: ProtocolVersion { major: 2, minor: 1 } });
        // Without the version the reply is malformed.
        assert_eq!(hello_error(&Status::failed_precondition("x")), LinkError::Protocol);
        assert_eq!(hello_error(&Status::unauthenticated("x")), LinkError::Unauthenticated);
        assert_eq!(hello_error(&Status::resource_exhausted("sessions")), LinkError::ResourceExhausted);
        assert_eq!(parse_version("1"), None);
        assert_eq!(parse_version("1.x"), None);
    }
}
