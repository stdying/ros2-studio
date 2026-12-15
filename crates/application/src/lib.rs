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
//! | [`pool`] | `ThreadPool` and [`pool::Job`]: worker pools (decoding) whose queue holds each job at most once |
//! | [`clock`] | [`Clock`] for timers and time readings; `SystemClock` |
//! | [`list`] | [`ListOps`] / [`list::run`]: the list change protocol; per-frame merging of sorted lists (`list::sorted`) and bounded append-only lists (`list::ring`) |
//! | [`testing`] | `channel` / `pump`, `StrictList`, `temp_file`, `VirtualClock`, `ManualExecutor` |
//! | [`error`] | [`ErrorCode`], [`CodedError`], [`ErrorInfo`] |
//!
//! # Model, ports and the Broker
//!
//! | Module | Contents |
//! |---|---|
//! | [`model`] | IDs, data sources, `MessageEnvelope`, time, Panels, Workspace, capabilities |
//! | [`port`] | `RosLink`, `DataSource`, `RecordSink`, `PluginRuntime`, `WorkspaceStore` (§7.3) |
//! | [`broker`] | The Service Broker (§5): registration, lifecycle, events, operations, streams, capabilities |
//! | [`interfaces`] | Service interface traits: `ConnectionService`, `GraphService`, `DataEngine` |
//! | [`services`] | Their built-in implementations (`connection`, `graph` with the Node / Topic list services, `data`) |
//!
//! # Service conventions
//!
//! 1. **Through the Broker only** (§5, §16.3): a service is registered with the
//!    [`Broker`] as a trait object of its interface (traits in `interfaces/`,
//!    implementations in `services/<name>`). It reaches other services only through a
//!    [`ServiceRef`] obtained from the Broker, never by holding them; `cargo xtask check`
//!    refuses a service module that names another one (`service-isolation`).
//! 2. **Single-threaded**: services and the Broker are only used on the UI thread (the
//!    CLI's main loop); no locks inside.
//! 3. **Methods return at once**: long work runs in the background (`task::spawn`,
//!    `task::spawn_async`) as a [`broker::Operation`] whose `op_id` is returned; results come
//!    back through the service's [`Poster`] and its `handle(msg)`, and are delivered with
//!    `ServiceContext::finish_op` as `broker.operation_finished`.
//! 4. **Events and state**: services emit events through their `ServiceContext`; the
//!    Broker dispatches them after the outermost call returns. State is read with
//!    `state()`. Adapters subscribe to the events they show, handle them first, then sync
//!    the state, `status` last.
//! 5. **Generations**: every message from background work carries the generation (or
//!    [`task::Stamp`]) it was started with; stale messages are dropped and bumping a
//!    generation cancels its work.
//! 6. **High-frequency data**: through a [`WakeQueue`] (streams: `broker::StreamHandle`);
//!    `handle(Wake)` only notes that a frame is due, and `tick()` (once per frame) drains
//!    the queues and merges list changes.
//! 7. **Errors**: one `enum` per module implementing [`CodedError`]; no `Result<_, String>`.

pub mod broker;
pub mod clock;
pub mod error;
pub mod interfaces;
pub mod list;
pub mod model;
pub mod pool;
pub mod port;
pub mod services;
pub mod task;
pub mod testing;
pub mod wake;

pub use broker::{Broker, ServiceRef};
pub use clock::Clock;
pub use error::{CodedError, ErrorCode, ErrorInfo};
pub use list::{ListChange, ListOps};
pub use task::Poster;
pub use wake::WakeQueue;
