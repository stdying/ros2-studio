//! The unified error codes (spec §7.4).
//!
//! Every module of `domain` and `application` has its own error `enum` implementing
//! [`CodedError`]: `code()` maps each variant to one of these codes and `retryable()` says
//! whether retrying can help. The codes and the trait live here, in the lowest layer, so
//! that `domain` errors can use them; `application` re-exports them.

use std::fmt;

/// A unified error code (spec §7.4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ErrorCode {
    InvalidArgument,
    NotFound,
    AlreadyExists,
    FailedPrecondition,
    PermissionDenied,
    Unauthenticated,
    Unavailable,
    Unimplemented,
    DeadlineExceeded,
    Cancelled,
    ResourceExhausted,
    ResyncRequired,
    Internal,
}

impl ErrorCode {
    /// Every code, in the order of spec §7.4.
    pub const ALL: [ErrorCode; 13] = [
        ErrorCode::InvalidArgument,
        ErrorCode::NotFound,
        ErrorCode::AlreadyExists,
        ErrorCode::FailedPrecondition,
        ErrorCode::PermissionDenied,
        ErrorCode::Unauthenticated,
        ErrorCode::Unavailable,
        ErrorCode::Unimplemented,
        ErrorCode::DeadlineExceeded,
        ErrorCode::Cancelled,
        ErrorCode::ResourceExhausted,
        ErrorCode::ResyncRequired,
        ErrorCode::Internal,
    ];

    /// The name used in the spec, logs and the Agent protocol (`INVALID_ARGUMENT`, ...).
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::InvalidArgument => "INVALID_ARGUMENT",
            ErrorCode::NotFound => "NOT_FOUND",
            ErrorCode::AlreadyExists => "ALREADY_EXISTS",
            ErrorCode::FailedPrecondition => "FAILED_PRECONDITION",
            ErrorCode::PermissionDenied => "PERMISSION_DENIED",
            ErrorCode::Unauthenticated => "UNAUTHENTICATED",
            ErrorCode::Unavailable => "UNAVAILABLE",
            ErrorCode::Unimplemented => "UNIMPLEMENTED",
            ErrorCode::DeadlineExceeded => "DEADLINE_EXCEEDED",
            ErrorCode::Cancelled => "CANCELLED",
            ErrorCode::ResourceExhausted => "RESOURCE_EXHAUSTED",
            ErrorCode::ResyncRequired => "RESYNC_REQUIRED",
            ErrorCode::Internal => "INTERNAL",
        }
    }
}

/// The error convention of `domain` and `application` (spec §7.4): one `enum` per module,
/// each implementing this trait. `Display` is the user-readable text; it never contains
/// text received from an Agent or a plugin.
pub trait CodedError: std::error::Error {
    fn code(&self) -> ErrorCode;
    /// Whether the same operation may succeed when tried again.
    fn retryable(&self) -> bool;
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::ErrorCode;

    #[test]
    fn names_are_unique_and_screaming_snake_case() {
        let names: std::collections::HashSet<_> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(names.len(), ErrorCode::ALL.len());
        assert!(names.iter().all(|n| n.chars().all(|c| c.is_ascii_uppercase() || c == '_')));
        assert_eq!(ErrorCode::ResyncRequired.to_string(), "RESYNC_REQUIRED");
    }
}
