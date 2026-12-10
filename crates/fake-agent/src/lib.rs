//! Scriptable fake `RosLink` used by tests and the CLI `--fake` mode (spec §15.1 Integration).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`.
//!
//! - [`FakeAgent`]: an in-memory Agent. Tests set it up and change it through a synchronous
//!   control API: Graph and types, messages (JSON, raw or invalid CDR, explicit sequence
//!   numbers), the heartbeat clock (offset and drift), and faults — streams that end,
//!   going offline, `RESYNC_REQUIRED`, refused subscriptions, another protocol version, a
//!   required token, any call failing once ([`FakeAgent::fail_next`]).
//! - [`Script`]: the same as a JSON file with a timeline, for the CLI.
//!
//! Not yet scripted: metrics, parameters, writes and recording, which `RosLink` does not
//! have yet (P6-01, P7-01, P4-06 extend both).

mod agent;
mod script;

use std::fmt;

pub use agent::{Call, FakeAgent};
use ros2studio_domain::cdr::json::JsonError;
use ros2studio_domain::cdr::EncodeError;
use ros2studio_domain::error::{CodedError, ErrorCode};
use ros2studio_domain::msgdef::DefinitionError;
pub use script::{Action, ClockSkew, EventScript, Script, TopicScript, MAX_RATE_HZ, MIN_RATE_HZ};

/// A script or control call the fake Agent cannot carry out.
#[derive(Clone, PartialEq, Debug)]
pub enum FakeError {
    Script(String),
    UnknownType(String),
    UnknownTopic(String),
    Definition(DefinitionError),
    Json(JsonError),
    Encode(EncodeError),
}

impl fmt::Display for FakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FakeError::Script(e) => write!(f, "invalid script: {e}"),
            FakeError::UnknownType(t) => write!(f, "unknown type `{t}`"),
            FakeError::UnknownTopic(t) => write!(f, "unknown topic `{t}`"),
            FakeError::Definition(e) => write!(f, "invalid definition: {e}"),
            FakeError::Json(e) => write!(f, "invalid message: {e}"),
            FakeError::Encode(e) => write!(f, "invalid message: {e}"),
        }
    }
}

impl std::error::Error for FakeError {}

impl CodedError for FakeError {
    fn code(&self) -> ErrorCode {
        match self {
            FakeError::Script(_) => ErrorCode::InvalidArgument,
            FakeError::UnknownType(_) | FakeError::UnknownTopic(_) => ErrorCode::NotFound,
            FakeError::Definition(e) => e.code(),
            FakeError::Json(e) => e.code(),
            FakeError::Encode(e) => e.code(),
        }
    }

    /// Scripts and control calls fail the same way when repeated.
    fn retryable(&self) -> bool {
        false
    }
}
