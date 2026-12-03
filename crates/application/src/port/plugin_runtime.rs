//! `PluginRuntime`: loading and running WASM plugins (spec §12, §7.3).
//!
//! This is the loading half. The per-world calls (`on-batch`, `evaluate`, `read`,
//! `describe` / `view-data`) are added with the WIT in P9-01 / P9-02.

use std::fmt;
use std::time::Duration;

use bytes::Bytes;

use crate::error::{CodedError, ErrorCode};
use crate::model::PluginId;

/// The worlds of `contracts/wit` (`ros2studio:plugin@1.0.0`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PluginWorld {
    Processor,
    DiagnosticsRule,
    DataSource,
    Panel,
}

/// Per-plugin resource limits (spec §12.2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PluginLimits {
    pub memory_bytes: u64,
    /// Time budget of one call (epoch interruption).
    pub call_budget: Duration,
}

/// Implemented by `plugin-host`. Called on the plugin thread pool.
pub trait PluginRuntime: Send + Sync {
    /// Compiles and instantiates `component` (a `wasm32-wasip2` component) in its own
    /// store; fails if it does not implement every world in `worlds`.
    fn load(&self, id: &PluginId, component: Bytes, worlds: &[PluginWorld], limits: PluginLimits) -> Result<(), PluginError>;
    fn unload(&self, id: &PluginId);
    fn is_loaded(&self, id: &PluginId) -> bool;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PluginError {
    /// Not a valid component.
    InvalidComponent,
    /// The component does not implement a requested world.
    MissingWorld {
        world: PluginWorld,
    },
    NotLoaded,
    /// The plugin trapped; it goes to `Failed`, nothing else is affected (spec §7.4).
    Trap,
    /// The memory limit was hit.
    OutOfMemory,
    /// A call ran past its time budget.
    Timeout,
}

impl CodedError for PluginError {
    fn code(&self) -> ErrorCode {
        match self {
            PluginError::InvalidComponent | PluginError::MissingWorld { .. } => ErrorCode::InvalidArgument,
            PluginError::NotLoaded => ErrorCode::FailedPrecondition,
            PluginError::Trap => ErrorCode::Internal,
            PluginError::OutOfMemory => ErrorCode::ResourceExhausted,
            PluginError::Timeout => ErrorCode::DeadlineExceeded,
        }
    }

    fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PluginError::InvalidComponent => f.write_str("not a valid plugin component"),
            PluginError::MissingWorld { world } => write!(f, "the plugin does not implement {world:?}"),
            PluginError::NotLoaded => f.write_str("the plugin is not loaded"),
            PluginError::Trap => f.write_str("the plugin crashed"),
            PluginError::OutOfMemory => f.write_str("the plugin exceeded its memory limit"),
            PluginError::Timeout => f.write_str("the plugin exceeded its time budget"),
        }
    }
}

impl std::error::Error for PluginError {}
