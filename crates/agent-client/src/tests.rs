//! [`AgentLink`] against a mock Agent: the generated gRPC server on a loopback port, so the
//! whole client path (HTTP/2, tonic's decoding, the conversions) runs as with the real Agent.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use prost::Message;
use ros2studio_application::clock::{Clock, SystemClock};
use ros2studio_application::port::{
    BoxStream, Hello, LinkError, ProtocolVersion, RawMessage, RosLink, SubscribeRequest, SubscriptionEvent, PROTOCOL_VERSION,
};
use ros2studio_domain::cdr::{decode, DecodedValue};
use ros2studio_domain::msgdef::TypeRegistry;
use tokio::sync::mpsc;
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::codegen::BoxStream as ServerStream;
use tonic::{Request, Response, Status};

use crate::proto::agent_server::{Agent, AgentServer};
use crate::{proto, AgentLink};

const BLOB: &str = "test_msgs/msg/Blob";
const BLOB_TEXT: &str = "uint8[] data\n";

/// What the mock Agent saw.
#[derive(Default)]
struct Seen {
    hellos: Vec<proto::HelloRequest>,
    session_ids: Vec<String>,
}

struct Mock {
    protocol: proto::ProtocolVersion,
    max_message_bytes: u64,
    seen: Arc<Mutex<Seen>>,
    /// Subscribe streams: each gets the events the test sends.
    subscriptions: mpsc::UnboundedSender<mpsc::Sender<Result<proto::SubscribeEvent, Status>>>,
}

fn error(code: tonic::Code, detail: proto::ErrorCode) -> Status {
    let error = proto::Error { code: detail as i32, message: "mock".into() };
    Status::with_details(code, "mock", error.encode_to_vec().into())
}

impl Mock {
    fn record(&self, header: &Option<proto::RequestHeader>) {
        let id = header.as_ref().map(|h| h.session_id.clone()).unwrap_or_default();
        self.seen.lock().unwrap().session_ids.push(id);
    }
}

#[tonic::async_trait]
impl Agent for Mock {
    async fn hello(&self, request: Request<proto::HelloRequest>) -> Result<Response<proto::Welcome>, Status> {
        let hello = request.into_inner();
        if hello.protocol_version.map(|v| v.major) != Some(self.protocol.major) {
            let mut status = error(tonic::Code::FailedPrecondition, proto::ErrorCode::FailedPrecondition);
            let version = format!("{}.{}", self.protocol.major, self.protocol.minor);
            status.metadata_mut().insert(crate::status::PROTOCOL_VERSION_TRAILER, version.parse().unwrap());
            return Err(status);
        }
        let mut seen = self.seen.lock().unwrap();
        seen.hellos.push(hello);
        Ok(Response::new(proto::Welcome {
            session_id: format!("session-{}", seen.hellos.len()),
            agent_version: "mock".into(),
            protocol_version: Some(self.protocol),
            ros_distro: "jazzy".into(),
            rmw: "mock".into(),
            domain_id: 0,
            robot_id: "mock-robot".into(),
            capabilities: vec![],
            permissions: Some(proto::Permissions { access: proto::Access::Read as i32, record: false }),
            heartbeat_interval_ms: 1000,
            limits: Some(proto::AgentLimits { max_message_bytes: self.max_message_bytes, ..Default::default() }),
        }))
    }

    async fn heartbeat(&self, request: Request<proto::HeartbeatRequest>) -> Result<Response<proto::HeartbeatReply>, Status> {
        let request = request.into_inner();
        self.record(&request.header);
        Ok(Response::new(proto::HeartbeatReply {
            client_send_time_ns: request.client_send_time_ns,
            agent_receive_time_ns: 10,
            agent_send_time_ns: 20,
            agent_ros_time_ns: Some(15),
            use_sim_time: true,
            agent_steady_time_ns: 1,
        }))
    }

    async fn get_graph(&self, request: Request<proto::GetGraphRequest>) -> Result<Response<proto::Graph>, Status> {
        self.record(&request.into_inner().header);
        Ok(Response::new(proto::Graph {
            cursor: 4,
            nodes: vec![proto::Node { name: "/talker".into(), instances: 1 }],
            topics: vec![proto::Topic {
                name: "/blob".into(),
                types: vec![BLOB.into()],
                publishers: vec![proto::Endpoint { node: "/talker".into(), r#type: BLOB.into(), qos: None, gid: vec![1, 2] }],
                subscribers: vec![],
            }],
            services: vec![],
            actions: vec![],
        }))
    }

    async fn watch_graph(&self, request: Request<proto::WatchGraphRequest>) -> Result<Response<ServerStream<proto::GraphDelta>>, Status> {
        let request = request.into_inner();
        if request.cursor < 4 {
            return Err(error(tonic::Code::Aborted, proto::ErrorCode::ResyncRequired));
        }
        let (tx, rx) = mpsc::channel(4);
        tx.send(Ok(proto::GraphDelta { cursor: 5, nodes_removed: vec!["/talker".into()], ..Default::default() })).await.unwrap();
        tx.send(Err(error(tonic::Code::Aborted, proto::ErrorCode::ResyncRequired))).await.unwrap();
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }

    async fn subscribe(&self, request: Request<proto::SubscribeRequest>) -> Result<Response<ServerStream<proto::SubscribeEvent>>, Status> {
        let request = request.into_inner();
        self.record(&request.header);
        if request.topic != "/blob" {
            return Err(error(tonic::Code::NotFound, proto::ErrorCode::NotFound));
        }
        let (tx, rx) = mpsc::channel(16);
        let subscribed = proto::Subscribed {
            subscription_id: 1,
            r#type: BLOB.into(),
            qos: None,
            definition: Some(proto::TypeDefinition { r#type: BLOB.into(), encoding: "ros2msg".into(), text: BLOB_TEXT.into() }),
        };
        tx.send(Ok(proto::SubscribeEvent { event: Some(proto::subscribe_event::Event::Subscribed(subscribed)) })).await.unwrap();
        let _ = self.subscriptions.send(tx);
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }

    async fn get_type_definition(
        &self,
        request: Request<proto::GetTypeDefinitionRequest>,
    ) -> Result<Response<proto::TypeDefinition>, Status> {
        match request.into_inner().r#type.as_str() {
            BLOB => Ok(Response::new(proto::TypeDefinition { r#type: BLOB.into(), encoding: "ros2msg".into(), text: BLOB_TEXT.into() })),
            "test_msgs/msg/Idl" => {
                Ok(Response::new(proto::TypeDefinition { r#type: "x".into(), encoding: "omg".into(), text: String::new() }))
            }
            _ => Err(error(tonic::Code::NotFound, proto::ErrorCode::NotFound)),
        }
    }
}

struct Fixture {
    link: AgentLink,
    seen: Arc<Mutex<Seen>>,
    subscriptions: mpsc::UnboundedReceiver<mpsc::Sender<Result<proto::SubscribeEvent, Status>>>,
}

async fn start(protocol: proto::ProtocolVersion, max_message_bytes: u64) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let (subscriptions, rx) = mpsc::unbounded_channel();
    let mock = Mock { protocol, max_message_bytes, seen: Arc::clone(&seen), subscriptions };
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(AgentServer::new(mock).max_encoding_message_size(usize::MAX))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    Fixture { link: AgentLink::new(&format!("http://{address}"), clock).unwrap(), seen, subscriptions: rx }
}

const V1: proto::ProtocolVersion = proto::ProtocolVersion { major: 1, minor: 0 };

fn hello(previous: Option<&str>) -> Hello {
    Hello {
        protocol_version: PROTOCOL_VERSION,
        client_id: "test-client".into(),
        token: None,
        previous_session: previous.map(str::to_owned),
    }
}

async fn next<T: Send>(stream: &mut BoxStream<T>) -> Option<T> {
    tokio::time::timeout(Duration::from_secs(10), stream.next()).await.expect("stream stalled")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_heartbeat_graph_and_definitions() {
    let f = start(V1, 8 << 20).await;
    // No session yet.
    assert_eq!(f.link.get_graph().await, Err(LinkError::Unavailable));

    let welcome = f.link.hello(hello(None)).await.unwrap();
    assert_eq!((welcome.session_id.as_str(), welcome.robot_id.as_str()), ("session-1", "mock-robot"));
    assert_eq!(welcome.limits.max_message_bytes, Some(8 << 20));

    let sample = f.link.heartbeat().await.unwrap();
    assert_eq!((sample.agent_receive_ns, sample.agent_send_ns, sample.agent_ros_time_ns, sample.use_sim_time), (10, 20, Some(15), true));
    assert!(sample.client_send_ns <= sample.client_receive_ns);
    assert_eq!(sample.agent_steady_ns, Some(1));

    let graph = f.link.get_graph().await.unwrap();
    assert_eq!(graph.cursor, 4);
    assert_eq!(graph.topics[0].publishers[0].gid, vec![1, 2]);

    let definition = f.link.get_type_definition(BLOB.into()).await.unwrap();
    assert_eq!(definition.text, BLOB_TEXT);
    assert_eq!(f.link.get_type_definition("test_msgs/msg/Idl".into()).await, Err(LinkError::Protocol));
    assert_eq!(f.link.get_type_definition("x/msg/Missing".into()).await, Err(LinkError::NotFound));

    // Every call named the session.
    assert!(f.seen.lock().unwrap().session_ids.iter().all(|id| id == "session-1"));

    // Reconnecting names the previous session and opens a new one.
    let again = f.link.hello(hello(Some("session-1"))).await.unwrap();
    assert_eq!(again.session_id, "session-2");
    f.link.heartbeat().await.unwrap();
    let seen = f.seen.lock().unwrap();
    assert_eq!(seen.hellos[1].previous_session_id, "session-1");
    assert_eq!(seen.hellos[1].client_id, "test-client");
    assert_eq!(seen.session_ids.last().map(String::as_str), Some("session-2"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_major_version_is_incompatible() {
    let f = start(proto::ProtocolVersion { major: 2, minor: 3 }, 1 << 20).await;
    assert_eq!(f.link.hello(hello(None)).await, Err(LinkError::Incompatible { agent: ProtocolVersion { major: 2, minor: 3 } }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_agent_is_unavailable() {
    // A port nobody listens on (bound, then released).
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let link = AgentLink::new(&format!("127.0.0.1:{port}"), clock).unwrap();
    assert_eq!(link.hello(hello(None)).await, Err(LinkError::Unavailable));
    assert_eq!(link.heartbeat().await, Err(LinkError::Unavailable));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn graph_watch_and_resync() {
    let f = start(V1, 1 << 20).await;
    f.link.hello(hello(None)).await.unwrap();
    assert_eq!(f.link.watch_graph(1).await.err(), Some(LinkError::ResyncRequired));
    let mut deltas = f.link.watch_graph(4).await.unwrap();
    let delta = next(&mut deltas).await.unwrap().unwrap();
    assert_eq!((delta.cursor, delta.nodes_removed), (5, vec!["/talker".to_owned()]));
    assert_eq!(next(&mut deltas).await, Some(Err(LinkError::ResyncRequired)));
    assert_eq!(next(&mut deltas).await, None);
}

fn blob(len: usize, fill: u8) -> Bytes {
    let mut cdr = vec![0, 1, 0, 0];
    cdr.extend_from_slice(&(len as u32).to_le_bytes());
    cdr.resize(8 + len, fill);
    Bytes::from(cdr)
}

fn raw(cdr: Bytes) -> proto::RawMessage {
    proto::RawMessage { receive_time_ns: 1, publish_time_ns: Some(1), sequence: Some(1), size: cdr.len() as u64, cdr, omitted: false }
}

fn batch(messages: Vec<proto::RawMessage>, dropped: u64) -> Result<proto::SubscribeEvent, Status> {
    let batch = proto::MessageBatch { subscription_id: 1, messages, dropped_since_last: dropped, ..Default::default() };
    Ok(proto::SubscribeEvent { event: Some(proto::subscribe_event::Event::Batch(batch)) })
}

async fn subscribe(link: &AgentLink, topic: &str) -> Result<BoxStream<Result<SubscriptionEvent, LinkError>>, LinkError> {
    link.subscribe(SubscribeRequest { topic: topic.into(), ..SubscribeRequest::default() }).await
}

async fn next_batch(stream: &mut BoxStream<Result<SubscriptionEvent, LinkError>>) -> Vec<RawMessage> {
    match next(stream).await {
        Some(Ok(SubscriptionEvent::Batch(b))) => b.messages,
        other => panic!("expected a batch, got {other:?}"),
    }
}

fn span(b: &Bytes) -> (usize, usize) {
    (b.as_ptr() as usize, b.as_ptr() as usize + b.len())
}

/// Spec §8.3 / P2-04: a large payload reaches the decoded value without a copy after tonic's
/// receive buffer; a small one is copied out of it, so it does not pin the batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_messages_are_not_copied_small_ones_do_not_pin_the_batch() {
    let mut f = start(V1, 8 << 20).await;
    f.link.hello(hello(None)).await.unwrap();
    let mut stream = subscribe(&f.link, "/blob").await.unwrap();
    let Some(Ok(SubscriptionEvent::Subscribed { type_name, definition, .. })) = next(&mut stream).await else { panic!() };
    let ty = TypeRegistry::new().add_message(&type_name, &definition.unwrap().text).unwrap();
    let agent = f.subscriptions.recv().await.unwrap();

    // One batch: large, small, large (each large one a third of the batch).
    let (large, small) = (blob(600 << 10, 7), blob(1000, 9));
    agent.send(batch(vec![raw(large.clone()), raw(small.clone()), raw(large.clone())], 0)).await.unwrap();
    let messages = next_batch(&mut stream).await;
    assert_eq!(messages.len(), 3);
    assert_eq!((&messages[0].cdr, &messages[1].cdr, &messages[2].cdr), (&large, &small, &large));
    let (first, small_at, last) = (span(&messages[0].cdr), span(&messages[1].cdr), span(&messages[2].cdr));
    // The two large payloads are slices of one buffer, the batch as received: the second
    // follows the first after the small one's bytes and the field headers.
    assert!(last.0 > first.1 && last.0 - first.1 < small.len() + 64, "large payloads were copied");
    // The small payload, which lay between them, has its own buffer now.
    assert!(small_at.1 <= first.0 || small_at.0 >= last.1, "the small payload still points into the batch");

    // Decoding slices the payload again: the array is the received bytes themselves.
    let value = decode(&ty, &messages[0].cdr).unwrap();
    let Some(DecodedValue::Primitives(data)) = value.field("data") else { panic!("not a slice") };
    let (data_at, cdr_at) = (span(data.bytes()), span(&messages[0].cdr));
    assert!(data_at.0 >= cdr_at.0 && data_at.1 <= cdr_at.1);
    assert_eq!(data.len(), 600 << 10);

    // A message beyond tonic's default 4 MiB limit passes: the limit follows the Agent's.
    agent.send(batch(vec![raw(blob(6 << 20, 1))], 0)).await.unwrap();
    assert_eq!(next_batch(&mut stream).await[0].cdr.len(), 8 + (6 << 20));
    // A batch that only reports drops.
    agent.send(batch(vec![], 3)).await.unwrap();
    assert!(next_batch(&mut stream).await.is_empty());
    // Beyond the limit the stream fails.
    agent.send(batch(vec![raw(blob(9 << 20, 1))], 0)).await.unwrap();
    assert_eq!(next(&mut stream).await, Some(Err(LinkError::ResourceExhausted)));
    assert_eq!(next(&mut stream).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_a_stream_cancels_it_on_the_agent() {
    let mut f = start(V1, 1 << 20).await;
    f.link.hello(hello(None)).await.unwrap();
    assert_eq!(subscribe(&f.link, "/missing").await.err(), Some(LinkError::NotFound));
    let mut stream = subscribe(&f.link, "/blob").await.unwrap();
    next(&mut stream).await.unwrap().unwrap();
    let agent = f.subscriptions.recv().await.unwrap();
    drop(stream);
    tokio::time::timeout(Duration::from_secs(10), agent.closed()).await.expect("the Agent's stream is still open");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_session_ends_the_streams_of_the_previous_one() {
    let mut f = start(V1, 1 << 20).await;
    f.link.hello(hello(None)).await.unwrap();
    let mut stream = subscribe(&f.link, "/blob").await.unwrap();
    next(&mut stream).await.unwrap().unwrap();
    let agent = f.subscriptions.recv().await.unwrap();
    f.link.hello(hello(Some("session-1"))).await.unwrap();
    // Whatever the old session's Agent side still sends is not delivered.
    let _ = agent.send(batch(vec![raw(blob(10, 1))], 0)).await;
    assert_eq!(next(&mut stream).await, None);
}
