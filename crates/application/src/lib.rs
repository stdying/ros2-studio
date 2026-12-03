//! ROS2 Studio application layer (spec §3.1, §4.3 rule 2, §5, §7).
//!
//! Rules: depends only on `domain`; never on Qt, cxx-qt, Protobuf, gRPC, Wasmtime or
//! any Port implementation crate. Services are single-threaded synchronous objects
//! living on the UI thread; no `async` in services.
//!
//! # Facilities (from the template project, spec §7)
//!
//! | Module | Contents |
//! |---|---|
//! | [`task`] | [`Poster`], `Progress`, `spawn` (thread) and `spawn_async` (tokio), `Generation` and the two-level `ConnectionGeneration` / `RequestGeneration` |
//! | [`wake`] | [`WakeQueue`]: bounded high-frequency queues that wake the service once |
//! | [`clock`] | [`Clock`] for timers and time readings; `SystemClock` |
//! | [`list`] | [`ListOps`] / [`list::run`]: the list change protocol |
//! | [`testing`] | `channel` / `pump`, `StrictList`, `temp_file`, `VirtualClock` |
//! | [`error`] | [`ErrorCode`], [`CodedError`], [`ErrorInfo`] |
//!
//! # Model and ports
//!
//! | Module | Contents |
//! |---|---|
//! | [`model`] | IDs, data sources, `MessageEnvelope`, time, Panels, Workspace, capabilities |
//! | [`port`] | `RosLink`, `DataSource`, `RecordSink`, `PluginRuntime`, `WorkspaceStore` (§7.3) |
//!
//! # Service conventions
//!
//! 1. **Single-threaded**: a service is only used on the UI thread (the CLI's main loop);
//!    no locks inside.
//! 2. **Methods return at once**: long work runs in the background (`task::spawn`,
//!    `task::spawn_async`) and returns an `op_id`; results come back through the
//!    service's [`Poster`] and its `handle(msg)`.
//! 3. **Events and state**: methods and `handle` return events; state is read with
//!    `state()`. Adapters handle the events first, then sync the state, `status` last.
//! 4. **Generations**: every message from background work carries the generation (or
//!    [`task::Stamp`]) it was started with; stale messages are dropped and bumping a
//!    generation cancels its work.
//! 5. **High-frequency data**: through a [`WakeQueue`]; `handle(Wake)` only notes that a
//!    frame is due, and `tick()` (once per frame) drains the queues and merges list
//!    changes.
//! 6. **Errors**: one `enum` per module implementing [`CodedError`]; no `Result<_, String>`.

pub mod clock;
pub mod error;
pub mod list;
pub mod model;
pub mod port;
pub mod task;
pub mod testing;
pub mod wake;

pub use clock::Clock;
pub use error::{CodedError, ErrorCode, ErrorInfo};
pub use list::{ListChange, ListOps};
pub use task::Poster;
pub use wake::WakeQueue;
