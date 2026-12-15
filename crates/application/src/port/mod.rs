//! Port traits (spec §7.3): the external capabilities `application` uses, implemented in
//! the Port crates and injected by the apps.
//!
//! Ports are only called from background work, never from a service method directly.
//! Asynchronous ports (`RosLink`) return boxed futures and streams so they work as trait
//! objects; blocking ports (`DataSource`, `RecordSink`, `WorkspaceStore`) run on the file
//! thread pool, `PluginRuntime` on the plugin pool.

mod data_source;
mod plugin_runtime;
mod record_sink;
mod ros_link;
mod workspace_store;

use std::future::Future;
use std::pin::Pin;

pub use data_source::{ChannelInfo, DataSource, SourceError, SourceRecord};
pub use plugin_runtime::{PluginError, PluginLimits, PluginRuntime, PluginWorld};
pub use record_sink::{RecordError, RecordSink, RecordSummary};
pub use ros_link::{
    Access, AgentLimits, DefinitionEncoding, Durability, Endpoint, GraphAction, GraphDelta, GraphNode, GraphRosService, GraphSnapshot,
    GraphTopic, HeartbeatSample, Hello, History, LinkError, Liveliness, MessageBatch, Permissions, ProtocolVersion, Qos, RawMessage,
    Reliability, RosLink, SubscribeRequest, SubscriptionEvent, TransformSpec, TypeDefinition, Welcome, PROTOCOL_VERSION,
};
pub use workspace_store::{StoreError, WorkspaceStore};

/// A boxed `Send` future, so async port methods work on trait objects.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// An asynchronous sequence of items (a gRPC server stream). Dropping it cancels it.
pub trait EventStream<T>: Send {
    /// The next item; `None` once the stream has ended.
    fn next(&mut self) -> BoxFuture<'_, Option<T>>;
}

pub type BoxStream<T> = Box<dyn EventStream<T>>;

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::error::{CodedError, ErrorCode};
    use crate::model::RobotId;
    use crate::task::{spawn_async, ConnectionGeneration, RequestGeneration, Stamp};
    use crate::testing::channel;

    /// A minimal in-memory link: the shape a Port implementation takes.
    struct Scripted {
        welcome: Welcome,
        deltas: Vec<GraphDelta>,
    }

    struct VecStream<T>(VecDeque<T>);

    impl<T: Send> EventStream<T> for VecStream<T> {
        fn next(&mut self) -> BoxFuture<'_, Option<T>> {
            let item = self.0.pop_front();
            Box::pin(async move { item })
        }
    }

    impl RosLink for Scripted {
        fn hello(&self, hello: Hello) -> BoxFuture<'_, Result<Welcome, LinkError>> {
            Box::pin(async move {
                if hello.protocol_version.major != self.welcome.protocol_version.major {
                    return Err(LinkError::Incompatible { agent: self.welcome.protocol_version });
                }
                Ok(self.welcome.clone())
            })
        }
        fn heartbeat(&self) -> BoxFuture<'_, Result<HeartbeatSample, LinkError>> {
            Box::pin(async { Err(LinkError::Unimplemented) })
        }
        fn get_graph(&self) -> BoxFuture<'_, Result<GraphSnapshot, LinkError>> {
            Box::pin(async { Ok(GraphSnapshot { cursor: 1, ..GraphSnapshot::default() }) })
        }
        fn watch_graph(&self, cursor: u64) -> BoxFuture<'_, Result<BoxStream<Result<GraphDelta, LinkError>>, LinkError>> {
            let deltas: VecDeque<_> = self.deltas.iter().filter(|d| d.cursor > cursor).cloned().map(Ok).collect();
            Box::pin(async move { Ok(Box::new(VecStream(deltas)) as BoxStream<_>) })
        }
        fn get_type_definition(&self, _type_name: String) -> BoxFuture<'_, Result<TypeDefinition, LinkError>> {
            Box::pin(async { Err(LinkError::NotFound) })
        }
        fn subscribe(
            &self,
            _request: SubscribeRequest,
        ) -> BoxFuture<'_, Result<BoxStream<Result<SubscriptionEvent, LinkError>>, LinkError>> {
            Box::pin(async { Err(LinkError::Unimplemented) })
        }
    }

    fn welcome() -> Welcome {
        Welcome {
            session_id: "s1".into(),
            agent_version: "0.1.0".into(),
            protocol_version: PROTOCOL_VERSION,
            ros_distro: "jazzy".into(),
            rmw: "rmw_fastrtps_cpp".into(),
            domain_id: 0,
            robot_id: RobotId::new("robot1"),
            capabilities: vec!["graph".into(), "subscribe".into()],
            permissions: Permissions { access: Access::Read, record: false },
            heartbeat_interval: Duration::from_secs(1),
            limits: AgentLimits::default(),
        }
    }

    #[derive(Debug)]
    enum Msg {
        Welcome(Stamp, Box<Result<Welcome, LinkError>>),
        Deltas(Stamp, Vec<u64>),
    }

    #[test]
    fn a_service_drives_a_link_through_spawn_async_and_stamps() {
        // The pattern services follow: call the Port in background work, post the result
        // with its stamp, drop it if stale.
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
        let link: Arc<dyn RosLink> = Arc::new(Scripted {
            welcome: welcome(),
            deltas: vec![GraphDelta { cursor: 2, ..GraphDelta::default() }, GraphDelta { cursor: 3, ..GraphDelta::default() }],
        });
        let (post, rx) = channel();
        let mut connection = ConnectionGeneration::default();
        let mut session = RequestGeneration::default();
        let mut graph = RequestGeneration::default();
        connection.bump();

        let stamp = session.bump(&connection);
        let l = Arc::clone(&link);
        let hello = Hello { protocol_version: PROTOCOL_VERSION, client_id: "test".into(), token: None, previous_session: None };
        spawn_async(rt.handle(), session.token().clone(), post.clone(), async move { l.hello(hello).await }, move |r| {
            Msg::Welcome(stamp, Box::new(r))
        });

        let stamp = graph.bump(&connection);
        let l = Arc::clone(&link);
        let watch = async move {
            let mut stream = l.watch_graph(1).await?;
            let mut cursors = Vec::new();
            while let Some(delta) = stream.next().await {
                cursors.push(delta?.cursor);
            }
            Ok::<_, LinkError>(cursors)
        };
        spawn_async(rt.handle(), graph.token().clone(), post, watch, move |r| Msg::Deltas(stamp, r.unwrap_or_default()));

        let mut got = Vec::new();
        for _ in 0..2 {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                Msg::Welcome(stamp, welcome) => {
                    assert!(session.is_current(&connection, stamp));
                    got.push(format!("welcome {}", welcome.unwrap().robot_id));
                }
                Msg::Deltas(stamp, cursors) => {
                    assert!(graph.is_current(&connection, stamp));
                    got.push(format!("deltas {cursors:?}"));
                }
            }
        }
        got.sort();
        assert_eq!(got, ["deltas [2, 3]", "welcome robot1"]);
    }

    #[test]
    fn port_errors_carry_codes() {
        let incompatible = LinkError::Incompatible { agent: ProtocolVersion { major: 2, minor: 0 } };
        assert_eq!((incompatible.code(), incompatible.retryable()), (ErrorCode::FailedPrecondition, false));
        assert_eq!(incompatible.to_string(), "the Agent speaks protocol 2.0, this Studio 1.0");
        assert!(!LinkError::Unauthenticated.retryable() && LinkError::Unavailable.retryable());
        assert_eq!(SourceError::Io { kind: std::io::ErrorKind::PermissionDenied }.code(), ErrorCode::PermissionDenied);
        assert_eq!(RecordError::StorageFull.code(), ErrorCode::ResourceExhausted);
        assert_eq!(PluginError::Timeout.code(), ErrorCode::DeadlineExceeded);
        assert_eq!(StoreError::KeychainUnavailable.code(), ErrorCode::Unavailable);
    }

    /// Every Port is usable as a trait object.
    #[allow(dead_code)]
    fn ports_are_object_safe(_: &dyn RosLink, _: &dyn DataSource, _: Box<dyn RecordSink>, _: &dyn PluginRuntime, _: &dyn WorkspaceStore) {}
}
