//! [`AgentLink`]: `RosLink` over gRPC.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ros2studio_application::clock::Clock;
use ros2studio_application::port::{
    BoxFuture, BoxStream, EventStream, GraphDelta, GraphSnapshot, HeartbeatSample, Hello, LinkError, RosLink, SubscribeRequest,
    SubscriptionEvent, TypeDefinition, Welcome,
};
use tokio_util::sync::CancellationToken;
use tonic::transport::{Channel, Endpoint};
use tonic::{Request, Status, Streaming};

use crate::proto::agent_client::AgentClient;
use crate::{convert, proto, status};

/// The Agent's default port (`agent/config/agent.yaml`), used when an address has none.
pub const DEFAULT_PORT: u16 = 50151;
/// Connecting (TCP and HTTP/2 handshake) may take this long.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Deadline of the unary calls other than the heartbeat.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest Graph snapshot or delta accepted.
pub const MAX_GRAPH_BYTES: usize = 64 << 20;
/// Batches carry up to 1 MiB, or one larger message (`subscribe.proto`).
const BATCH_BYTES: u64 = 1 << 20;
/// Room for the batch's own fields around its largest message.
const BATCH_OVERHEAD: u64 = 64 << 10;
/// The message size limit used when the Agent reports none (another Agent than ours).
const DEFAULT_MESSAGE_BYTES: u64 = 16 << 20;
/// No batch beyond this, whatever the Agent reports.
const MAX_BATCH_BYTES: u64 = 1 << 30;

/// The connection to one Agent (`http://host:port`).
///
/// The HTTP/2 connection is made by [`hello`](RosLink::hello), which also opens the session
/// that the other calls name in their `RequestHeader`. Each Hello connects anew, so an
/// Agent that restarted is reached on a fresh connection. A new session ends the streams of
/// the previous one. No HTTP/2 keepalive pings: gRPC servers close connections that ping
/// more often than every five minutes without data; the heartbeat call detects a dead
/// connection instead (its deadline is three heartbeat intervals).
pub struct AgentLink {
    endpoint: Endpoint,
    clock: Arc<dyn Clock>,
    /// Prefix of the correlation ids, telling this link's calls apart in the Agent's log.
    tag: String,
    calls: AtomicU64,
    /// Number of the latest Hello started: only that one may install its session.
    hellos: AtomicU64,
    session: Mutex<Option<Arc<Session>>>,
}

struct Session {
    id: String,
    client: AgentClient<Channel>,
    heartbeat_timeout: Duration,
    /// `Welcome.limits.max_message_bytes`.
    max_message_bytes: Option<u64>,
    /// Cancelled when the session is replaced: its streams end.
    ended: CancellationToken,
}

impl AgentLink {
    /// A link to the Agent at `address`: `http://host[:port]`, or `host[:port]` (port
    /// [`DEFAULT_PORT`] when none is given). `https://` needs
    /// TLS, which comes with P7-02 (`Unimplemented`). Nothing is connected yet; `clock` gives
    /// the client times of heartbeats.
    pub fn new(address: &str, clock: Arc<dyn Clock>) -> Result<AgentLink, LinkError> {
        let uri = if address.starts_with("https://") {
            return Err(LinkError::Unimplemented);
        } else if address.starts_with("http://") {
            address.to_owned()
        } else if address.contains("://") {
            return Err(LinkError::InvalidArgument);
        } else {
            format!("http://{address}")
        };
        let uri: tonic::transport::Uri = uri.parse().map_err(|_| LinkError::InvalidArgument)?;
        let authority = uri.authority().ok_or(LinkError::InvalidArgument)?;
        // Without a port: the Agent's default, not HTTP's 80.
        let uri = match authority.port_u16() {
            Some(_) => uri.to_string(),
            None => format!("http://{}:{DEFAULT_PORT}{}", authority.as_str(), uri.path()),
        };
        let endpoint = Endpoint::from_shared(uri)
            .map_err(|_| LinkError::InvalidArgument)?
            .connect_timeout(CONNECT_TIMEOUT)
            .tcp_nodelay(true)
            // Flow-control windows follow the measured bandwidth-delay product, so large
            // messages are not throttled by the 64 KiB default window on slow links.
            .http2_adaptive_window(true);
        let tag = format!("{:08x}", (clock.wall_ns() as u64 ^ u64::from(std::process::id())) as u32);
        Ok(AgentLink { endpoint, clock, tag, calls: AtomicU64::new(0), hellos: AtomicU64::new(0), session: Mutex::new(None) })
    }

    fn lock(&self) -> MutexGuard<'_, Option<Arc<Session>>> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn session(&self) -> Result<Arc<Session>, LinkError> {
        self.lock().clone().ok_or(LinkError::Unavailable)
    }

    fn header(&self, session_id: &str) -> Option<proto::RequestHeader> {
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        Some(proto::RequestHeader { correlation_id: format!("{}-{n}", self.tag), session_id: session_id.to_owned() })
    }

    /// Logs a failed call (with the peer's text, for diagnosis) and maps it.
    fn failed(rpc: &'static str, header: &Option<proto::RequestHeader>, status: &Status, map: fn(&Status) -> LinkError) -> LinkError {
        let error = map(status);
        let correlation_id = header.as_ref().map_or("", |h| h.correlation_id.as_str());
        tracing::debug!(rpc, correlation_id, code = ?status.code(), message = status.message(), ?error, "Agent call failed");
        error
    }

    /// Runs a unary call of the current session with a deadline.
    async fn unary<Req, Rep, F, Fut>(
        &self,
        rpc: &'static str,
        timeout: Option<Duration>,
        build: impl FnOnce(Option<proto::RequestHeader>) -> Req,
        call: F,
    ) -> Result<Rep, LinkError>
    where
        F: FnOnce(AgentClient<Channel>, Request<Req>) -> Fut,
        Fut: Future<Output = Result<tonic::Response<Rep>, Status>>,
    {
        let session = self.session()?;
        let header = self.header(&session.id);
        let mut request = Request::new(build(header.clone()));
        request.set_timeout(timeout.unwrap_or(CALL_TIMEOUT));
        call(session.client.clone(), request)
            .await
            .map(tonic::Response::into_inner)
            .map_err(|s| Self::failed(rpc, &header, &s, status::link_error))
    }
}

impl RosLink for AgentLink {
    fn hello(&self, hello: Hello) -> BoxFuture<'_, Result<Welcome, LinkError>> {
        let number = self.hellos.fetch_add(1, Ordering::AcqRel) + 1;
        Box::pin(async move {
            // The previous session's streams end now, whatever this Hello's outcome.
            if let Some(previous) = self.lock().take() {
                previous.ended.cancel();
            }
            let header = self.header("");
            let channel = self.endpoint.connect().await.map_err(|e| {
                let correlation_id = header.as_ref().map_or("", |h| h.correlation_id.as_str());
                tracing::debug!(correlation_id, error = %e, "cannot connect to the Agent");
                LinkError::Unavailable
            })?;
            let mut request = Request::new(proto::HelloRequest {
                header: header.clone(),
                protocol_version: Some(convert::protocol_version(hello.protocol_version)),
                client_id: hello.client_id,
                token: hello.token.as_ref().map(|t| t.expose().to_owned()).unwrap_or_default(),
                previous_session_id: hello.previous_session.unwrap_or_default(),
            });
            request.set_timeout(CALL_TIMEOUT);
            let mut client = AgentClient::new(channel);
            let reply = client.hello(request).await.map_err(|s| Self::failed("Hello", &header, &s, status::hello_error))?;
            let welcome = convert::welcome(reply.into_inner())?;
            let session = Arc::new(Session {
                id: welcome.session_id.clone(),
                client,
                heartbeat_timeout: (welcome.heartbeat_interval * 3).clamp(Duration::from_secs(1), Duration::from_secs(30)),
                max_message_bytes: welcome.limits.max_message_bytes,
                ended: CancellationToken::new(),
            });
            let mut current = self.lock();
            if self.hellos.load(Ordering::Acquire) != number {
                // A later Hello started meanwhile: it decides the session.
                return Err(LinkError::Unavailable);
            }
            if let Some(previous) = current.replace(session) {
                previous.ended.cancel();
            }
            Ok(welcome)
        })
    }

    fn heartbeat(&self) -> BoxFuture<'_, Result<HeartbeatSample, LinkError>> {
        Box::pin(async move {
            let timeout = self.session()?.heartbeat_timeout;
            let client_send_ns = self.clock.wall_ns();
            let reply = self
                .unary(
                    "Heartbeat",
                    Some(timeout),
                    |header| proto::HeartbeatRequest { header, client_send_time_ns: client_send_ns },
                    |mut c, r| async move { c.heartbeat(r).await },
                )
                .await?;
            let client_receive_ns = self.clock.wall_ns();
            if reply.client_send_time_ns != client_send_ns {
                return Err(LinkError::Protocol);
            }
            Ok(HeartbeatSample {
                client_send_ns,
                agent_receive_ns: reply.agent_receive_time_ns,
                agent_send_ns: reply.agent_send_time_ns,
                client_receive_ns,
                agent_ros_time_ns: reply.agent_ros_time_ns,
                use_sim_time: reply.use_sim_time,
                // proto3 `int64`: 0 is "not reported" (a steady clock is never at its epoch).
                agent_steady_ns: (reply.agent_steady_time_ns != 0).then_some(reply.agent_steady_time_ns),
            })
        })
    }

    fn get_graph(&self) -> BoxFuture<'_, Result<GraphSnapshot, LinkError>> {
        Box::pin(async move {
            let graph = self
                .unary(
                    "GetGraph",
                    None,
                    |header| proto::GetGraphRequest { header },
                    |c, r| async move { c.max_decoding_message_size(MAX_GRAPH_BYTES).get_graph(r).await },
                )
                .await?;
            Ok(convert::graph(graph))
        })
    }

    fn watch_graph(&self, cursor: u64) -> BoxFuture<'_, Result<BoxStream<Result<GraphDelta, LinkError>>, LinkError>> {
        Box::pin(async move {
            let session = self.session()?;
            let header = self.header(&session.id);
            let request = Request::new(proto::WatchGraphRequest { header: header.clone(), cursor });
            let client = session.client.clone().max_decoding_message_size(MAX_GRAPH_BYTES);
            let mut client = client;
            let stream =
                client.watch_graph(request).await.map_err(|s| Self::failed("WatchGraph", &header, &s, status::link_error))?.into_inner();
            let map = |delta| Ok(convert::graph_delta(delta));
            Ok(Box::new(GrpcStream::new(stream, session.ended.clone(), header, "WatchGraph", map)) as BoxStream<_>)
        })
    }

    fn get_type_definition(&self, type_name: String) -> BoxFuture<'_, Result<TypeDefinition, LinkError>> {
        Box::pin(async move {
            let definition = self
                .unary(
                    "GetTypeDefinition",
                    None,
                    |header| proto::GetTypeDefinitionRequest { header, r#type: type_name },
                    |mut c, r| async move { c.get_type_definition(r).await },
                )
                .await?;
            convert::type_definition(definition)
        })
    }

    fn subscribe(&self, request: SubscribeRequest) -> BoxFuture<'_, Result<BoxStream<Result<SubscriptionEvent, LinkError>>, LinkError>> {
        Box::pin(async move {
            let session = self.session()?;
            let header = self.header(&session.id);
            let mut dto = convert::subscribe_request(&request);
            dto.header = header.clone();
            let limit = batch_limit(session.max_message_bytes, request.max_message_bytes);
            let mut client = session.client.clone().max_decoding_message_size(limit);
            let stream = client
                .subscribe(Request::new(dto))
                .await
                .map_err(|s| Self::failed("Subscribe", &header, &s, status::link_error))?
                .into_inner();
            let mut events = convert::SubscribeEvents::default();
            let map = move |event| events.convert(event);
            Ok(Box::new(GrpcStream::new(stream, session.ended.clone(), header, "Subscribe", map)) as BoxStream<_>)
        })
    }
}

/// The largest batch a subscription may receive (`subscribe.proto`): max(1 MiB, the
/// effective `max_message_bytes`) plus 64 KiB. tonic's default limit (4 MiB) would end the
/// stream at the first larger message.
pub(crate) fn batch_limit(agent: Option<u64>, requested: Option<u64>) -> usize {
    let agent = agent.unwrap_or(DEFAULT_MESSAGE_BYTES);
    let effective = requested.filter(|r| *r > 0).map_or(agent, |r| r.min(agent));
    let limit = effective.max(BATCH_BYTES).saturating_add(BATCH_OVERHEAD).min(MAX_BATCH_BYTES);
    usize::try_from(limit).unwrap_or(usize::MAX)
}

/// A gRPC server stream as an [`EventStream`]: items are mapped, a failure is the last item,
/// and the stream ends when its session does. Dropping it cancels the call on the Agent.
struct GrpcStream<T, U> {
    stream: Option<Streaming<T>>,
    ended: CancellationToken,
    header: Option<proto::RequestHeader>,
    rpc: &'static str,
    map: Box<dyn FnMut(T) -> Result<U, LinkError> + Send>,
}

impl<T, U> GrpcStream<T, U> {
    fn new(
        stream: Streaming<T>,
        ended: CancellationToken,
        header: Option<proto::RequestHeader>,
        rpc: &'static str,
        map: impl FnMut(T) -> Result<U, LinkError> + Send + 'static,
    ) -> GrpcStream<T, U> {
        GrpcStream { stream: Some(stream), ended, header, rpc, map: Box::new(map) }
    }
}

impl<T: Send + 'static, U: Send> EventStream<Result<U, LinkError>> for GrpcStream<T, U> {
    fn next(&mut self) -> BoxFuture<'_, Option<Result<U, LinkError>>> {
        Box::pin(async move {
            let GrpcStream { stream, ended, header, rpc, map } = self;
            let item = {
                let s = stream.as_mut()?;
                tokio::select! {
                    biased;
                    () = ended.cancelled() => None,
                    item = s.message() => Some(item),
                }
            };
            let result = match item {
                None | Some(Ok(None)) => None,
                Some(Ok(Some(message))) => Some(map(message)),
                Some(Err(s)) => Some(Err(AgentLink::failed(rpc, header, &s, status::link_error))),
            };
            if !matches!(result, Some(Ok(_))) {
                // Ended, failed or malformed: nothing follows.
                *stream = None;
            }
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let clock: Arc<dyn Clock> = Arc::new(ros2studio_application::clock::SystemClock::new());
        assert!(AgentLink::new("http://127.0.0.1:50151", clock.clone()).is_ok());
        assert!(AgentLink::new("robot.local:50151", clock.clone()).is_ok());
        assert_eq!(AgentLink::new("https://robot:50151", clock.clone()).err(), Some(LinkError::Unimplemented));
        assert_eq!(AgentLink::new("ftp://robot", clock.clone()).err(), Some(LinkError::InvalidArgument));
        assert_eq!(AgentLink::new("bad host:1", clock.clone()).err(), Some(LinkError::InvalidArgument));
        let uri = |a: &str| AgentLink::new(a, clock.clone()).unwrap().endpoint.uri().to_string();
        assert_eq!(uri("robot.local"), "http://robot.local:50151/");
        assert_eq!(uri("http://127.0.0.1"), "http://127.0.0.1:50151/");
        assert_eq!(uri("[::1]"), "http://[::1]:50151/");
        assert_eq!(uri("10.0.0.5:7600"), "http://10.0.0.5:7600/");
    }

    #[test]
    fn batch_limits_follow_the_message_limit() {
        const MIB: usize = 1 << 20;
        let overhead = 64 << 10;
        // Small limits still allow full 1 MiB batches.
        assert_eq!(batch_limit(Some(1000), None), MIB + overhead);
        assert_eq!(batch_limit(Some(8 << 20), None), 8 * MIB + overhead);
        assert_eq!(batch_limit(Some(8 << 20), Some(2 << 20)), 2 * MIB + overhead);
        // A request cannot raise the Agent's limit; 0 is "the Agent's".
        assert_eq!(batch_limit(Some(2 << 20), Some(8 << 20)), 2 * MIB + overhead);
        assert_eq!(batch_limit(Some(2 << 20), Some(0)), 2 * MIB + overhead);
        assert_eq!(batch_limit(None, None), 16 * MIB + overhead);
        assert_eq!(batch_limit(Some(u64::MAX), None), 1 << 30);
    }
}
