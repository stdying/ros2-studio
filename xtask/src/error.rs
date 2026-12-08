//! Errors of the xtask commands.
//!
//! xtask is developer tooling outside the Core layers, so the spec §7.4 error codes
//! (`code()` / `retryable()`) do not apply; errors are still typed rather than `String`.

use std::fmt;
use std::io;
use std::process::ExitStatus;

use crate::deps::Violation;

#[derive(Debug)]
pub(crate) enum Error {
    /// Unknown command or bad arguments; carries the offending argument.
    Usage(String),
    /// A placeholder command; `task` is the task that implements it.
    NotImplemented { command: &'static str, task: &'static str },
    /// A child process could not be started.
    Spawn { command: String, source: io::Error },
    /// A child process exited unsuccessfully.
    Failed { command: String, status: ExitStatus },
    /// `cargo metadata` output is not valid JSON.
    Json(serde_json::Error),
    /// `cargo metadata` output lacks an expected field or reference.
    Metadata(&'static str),
    /// `doctor` found the Rust toolchain unusable (details were printed).
    ToolchainIncomplete,
    /// No usable Qt was found.
    QtNotFound { min: (u32, u32) },
    /// The selected Qt is older than required.
    QtTooOld { found: String, qmake: String, min: (u32, u32) },
    /// The dependency-direction rules (spec §4.3) are violated.
    DependencyRules(Vec<Violation>),
    /// A file-system operation failed.
    Io { path: String, source: io::Error },
    /// The command must run in a specific build environment (e.g. the Linux build image).
    BuildEnv(&'static str),
    /// A toolchain part is missing; carries what is missing and how to install it.
    MissingTool(String),
    /// A contract (`proto` / `wit`) or its baseline cannot be parsed.
    Contract { what: &'static str, detail: String },
    /// The contract has breaking changes against its baseline.
    Breaking { what: &'static str, changes: Vec<String> },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(arg) => write!(f, "unknown command or argument `{arg}` (see `cargo xtask help`)"),
            Error::NotImplemented { command, task } => write!(f, "`cargo xtask {command}` is not implemented yet (task {task})"),
            Error::Spawn { command, source } => write!(f, "cannot run `{command}`: {source}"),
            Error::Failed { command, status } => write!(f, "command failed ({status}): {command}"),
            Error::Json(e) => write!(f, "cannot read `cargo metadata` output: {e}"),
            Error::Metadata(what) => write!(f, "unexpected `cargo metadata` output: {what}"),
            Error::ToolchainIncomplete => write!(f, "the Rust toolchain is incomplete (see the ✘ lines above)"),
            Error::QtNotFound { min } => {
                write!(f, "no Qt 6 qmake found; install Qt {}.{}+ and set QMAKE=/path/to/Qt/6.x/<platform>/bin/qmake", min.0, min.1)
            }
            Error::QtTooOld { found, qmake, min } => write!(f, "Qt {}.{}+ required, found {found} ({qmake})", min.0, min.1),
            Error::DependencyRules(violations) => {
                writeln!(f, "dependency-direction check failed ({} violation(s)):", violations.len())?;
                for v in violations {
                    writeln!(f, "  {v}")?;
                }
                Ok(())
            }
            Error::Io { path, source } => write!(f, "{path}: {source}"),
            Error::BuildEnv(hint) => write!(f, "{hint}"),
            Error::MissingTool(what) => write!(f, "{what}"),
            Error::Contract { what, detail } => write!(f, "{what}: {detail}"),
            Error::Breaking { what, changes } => {
                writeln!(f, "{what}: {} breaking change(s) against the baseline:", changes.len())?;
                for c in changes {
                    writeln!(f, "  {c}")?;
                }
                write!(f, "(a breaking change needs a new major version; see `cargo xtask help`)")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}
