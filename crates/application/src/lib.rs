//! ROS2 Studio application layer (spec §3.1, §4.3 rule 2, §5, §7).
//!
//! Planned contents: the Service Broker, the Core services (Connection, Graph,
//! DataEngine, Monitor, Transform, Edit, Panel, Workspace, PluginHost), the Port
//! traits (`RosLink`, `DataSource`, `RecordSink`, `PluginRuntime`, `WorkspaceStore`)
//! and the task / list / testing facilities taken over from the template project.
//!
//! Rules: depends only on `domain`; never on Qt, cxx-qt, Protobuf, gRPC, Wasmtime or
//! any Port implementation crate. Services are single-threaded synchronous objects
//! living on the UI thread; no `async` in services.
