//! The error model (spec §7.4).
//!
//! - Each module has its own error `enum` implementing [`CodedError`] (`code()`,
//!   `retryable()`, and `Display` as the user-readable text). `Result<_, String>` is not
//!   used.
//! - Port implementations map protocol, file and Wasmtime errors to these codes and never
//!   pass on text from the Agent or a plugin.
//! - Service state and events carry errors as [`ErrorInfo`]; the Qt adapter only turns its
//!   text into a `QString`.

use std::fmt;

pub use ros2studio_domain::error::{CodedError, ErrorCode};

/// An error as services keep it in their state and send it in events: what any
/// [`CodedError`] reduces to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ErrorInfo {
    pub code: ErrorCode,
    pub retryable: bool,
    /// User-readable text.
    pub message: String,
}

impl ErrorInfo {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ErrorInfo {
        ErrorInfo { code, retryable: false, message: message.into() }
    }

    pub fn from_error(error: &dyn CodedError) -> ErrorInfo {
        ErrorInfo { code: error.code(), retryable: error.retryable(), message: error.to_string() }
    }
}

impl<E: CodedError> From<E> for ErrorInfo {
    fn from(error: E) -> ErrorInfo {
        ErrorInfo::from_error(&error)
    }
}

impl fmt::Display for ErrorInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ros2studio_domain::msgdef::TypeRegistry;

    #[test]
    fn domain_errors_reduce_to_error_info() {
        let err = TypeRegistry::new().add_message("pkg/T", "int33 x").unwrap_err();
        let info = ErrorInfo::from(err);
        assert_eq!((info.code, info.retryable), (ErrorCode::NotFound, false));
        assert_eq!(info.to_string(), "line 1: type `pkg/int33` is not defined (NOT_FOUND)");
    }
}
