//! Errors of the CLI: command-line usage, and setup before the main loop.

use std::fmt;

use ros2studio_application::error::{CodedError, ErrorCode, ErrorInfo};

/// Why the CLI cannot run.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum CliError {
    /// A flag without its value.
    MissingValue {
        flag: &'static str,
    },
    /// `echo` or `topic` without a topic.
    MissingTopic {
        command: &'static str,
    },
    /// `--view` that is not a Graph Panel view.
    InvalidView {
        value: String,
    },
    /// `--count` that is not a number.
    InvalidCount {
        value: String,
    },
    UnknownOption {
        command: &'static str,
        option: String,
    },
    UnknownArgument(String),
    NoCommand,
    /// Neither `--fake` nor `--agent`.
    NoConnection,
    /// Two fake Agents for the same robot.
    DuplicateRobot(String),
    /// `topic --source` names no connection.
    UnknownSource(String),
    /// Setting up failed: `context` (a file, a source) and why.
    Setup {
        context: String,
        error: ErrorInfo,
    },
}

impl CliError {
    /// Setup failed for `context` because of `error`.
    pub(crate) fn setup(context: impl Into<String>, error: impl Into<ErrorInfo>) -> CliError {
        CliError::Setup { context: context.into(), error: error.into() }
    }

    /// Setup failed for `context` because of an I/O error.
    pub(crate) fn io(context: impl Into<String>, error: &std::io::Error) -> CliError {
        let code = match error.kind() {
            std::io::ErrorKind::NotFound => ErrorCode::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
            _ => ErrorCode::Internal,
        };
        CliError::Setup { context: context.into(), error: ErrorInfo::new(code, error.to_string()) }
    }

    /// Wrong command line: print the usage and exit with 2.
    pub(crate) fn is_usage(&self) -> bool {
        !matches!(self, CliError::Setup { .. } | CliError::DuplicateRobot(_) | CliError::UnknownSource(_))
    }
}

impl CodedError for CliError {
    fn code(&self) -> ErrorCode {
        match self {
            CliError::Setup { error, .. } => error.code,
            CliError::DuplicateRobot(_) => ErrorCode::AlreadyExists,
            CliError::UnknownSource(_) => ErrorCode::NotFound,
            _ => ErrorCode::InvalidArgument,
        }
    }

    fn retryable(&self) -> bool {
        match self {
            CliError::Setup { error, .. } => error.retryable,
            _ => false,
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::MissingValue { flag } => write!(f, "`{flag}` needs a value"),
            CliError::MissingTopic { command } => write!(f, "`{command}` needs a topic"),
            CliError::InvalidView { value } => write!(f, "`--view` is one of nodes, topics, services, actions, not `{value}`"),
            CliError::InvalidCount { value } => write!(f, "`--count` needs a number, not `{value}`"),
            CliError::UnknownOption { command, option } => write!(f, "unknown option `{option}` for `{command}`"),
            CliError::UnknownArgument(arg) => write!(f, "unknown argument `{arg}`"),
            CliError::NoCommand => f.write_str("no command given"),
            CliError::NoConnection => f.write_str("no connection given (`--fake` or `--agent`)"),
            CliError::DuplicateRobot(robot) => write!(f, "two fake Agents for robot `{robot}`"),
            CliError::UnknownSource(source) => write!(f, "no connection `{source}`"),
            CliError::Setup { context, error } => write!(f, "{context}: {error}"),
        }
    }
}

impl std::error::Error for CliError {}
