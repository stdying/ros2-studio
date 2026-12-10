#include "ros2studio_agent/agent_service.hpp"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <iterator>
#include <memory>
#include <optional>
#include <string>
#include <utility>

#include "rclcpp/logging.hpp"
#include "ros2studio_agent/subscribe_stream.hpp"

namespace ros2studio_agent
{

namespace
{

int64_t wall_time_ns()
{
  return std::chrono::duration_cast<std::chrono::nanoseconds>(
    std::chrono::system_clock::now().time_since_epoch()).count();
}

int64_t steady_time_ns()
{
  return std::chrono::duration_cast<std::chrono::nanoseconds>(
    std::chrono::steady_clock::now().time_since_epoch()).count();
}

std::string version_text(uint32_t major, uint32_t minor)
{
  return std::to_string(major) + "." + std::to_string(minor);
}

grpc::Status unknown_session()
{
  return error_status(
    grpc::StatusCode::UNAVAILABLE, v1::ERROR_CODE_UNAVAILABLE,
    "unknown or expired session; open a new one with Hello");
}

/// A streaming call rejected before it starts.
template<typename T>
class FailedWriter final : public grpc::ServerWriteReactor<T>
{
public:
  explicit FailedWriter(const grpc::Status & status) {this->Finish(status);}
  void OnDone() override {delete this;}
};

/// WatchGraph: sends the deltas after the client's cursor one by one, then waits for
/// changes. A client that falls behind the history ends with RESYNC_REQUIRED, so a slow
/// client costs no memory.
class GraphWatch final : public grpc::ServerWriteReactor<v1::GraphDelta>, public Stream
{
public:
  GraphWatch(
    const GraphStore & graph, StreamRegistry & registry, std::shared_ptr<StreamLink> link,
    const std::string & session_id, uint64_t cursor, rclcpp::Logger logger,
    std::string correlation_id)
  : graph_(graph), registry_(registry), link_(std::move(link)), cursor_(cursor),
    logger_(std::move(logger)), correlation_id_(std::move(correlation_id))
  {
    std::lock_guard<std::mutex> lock(link_->mutex);
    link_->stream = this;
    id_ = registry_.add(session_id, link_);
    // The client learns at once that the watch runs, even if nothing changes for a while.
    StartSendInitialMetadata();
    pump_locked();
  }

  void OnWriteDone(bool ok) override
  {
    std::lock_guard<std::mutex> lock(link_->mutex);
    writing_ = false;
    if (pending_) {
      Finish(*pending_);
      pending_.reset();
      return;
    }
    if (!ok) {
      finish_locked(grpc::Status(grpc::StatusCode::CANCELLED, "write failed"));
      return;
    }
    pump_locked();
  }

  void OnCancel() override
  {
    std::lock_guard<std::mutex> lock(link_->mutex);
    finish_locked(grpc::Status::CANCELLED);
  }

  void OnDone() override
  {
    registry_.remove(id_);
    {
      std::lock_guard<std::mutex> lock(link_->mutex);
      link_->stream = nullptr;
    }
    delete this;
  }

  void wake_locked() override {pump_locked();}
  void close_locked(const grpc::Status & status) override {finish_locked(status);}

private:
  void pump_locked()
  {
    if (writing_ || finishing_) {
      return;
    }
    auto next = graph_.next(cursor_);
    if (next.resync) {
      RCLCPP_INFO(
        logger_, "[%s] graph cursor %llu is no longer known: RESYNC_REQUIRED",
        correlation_id_.c_str(), static_cast<unsigned long long>(cursor_));
      finish_locked(
        error_status(
          grpc::StatusCode::ABORTED, v1::ERROR_CODE_RESYNC_REQUIRED,
          "graph cursor " + std::to_string(cursor_) + " is no longer known; take a snapshot"));
      return;
    }
    if (!next.delta) {
      return;
    }
    delta_ = std::move(*next.delta);
    cursor_ = delta_.cursor();
    writing_ = true;
    StartWrite(&delta_);
  }

  /// Finish() must not overlap a write: it waits for OnWriteDone().
  void finish_locked(const grpc::Status & status)
  {
    if (finishing_) {
      return;
    }
    finishing_ = true;
    if (writing_) {
      pending_ = status;
    } else {
      Finish(status);
    }
  }

  const GraphStore & graph_;
  StreamRegistry & registry_;
  const std::shared_ptr<StreamLink> link_;
  uint64_t id_{0};
  uint64_t cursor_;
  v1::GraphDelta delta_;
  bool writing_{false};
  bool finishing_{false};
  std::optional<grpc::Status> pending_;
  rclcpp::Logger logger_;
  const std::string correlation_id_;
};

/// A client's limit within the Agent's; 0 means "not limited" for both.
template<typename T>
T within(T requested, T agent_limit)
{
  if (agent_limit == 0) {
    return requested;
  }
  return requested == 0 ? agent_limit : std::min(requested, agent_limit);
}

}  // namespace

grpc::Status error_status(
  grpc::StatusCode code, v1::ErrorCode error_code, const std::string & message)
{
  v1::Error error;
  error.set_code(error_code);
  error.set_message(message);
  return grpc::Status(code, message, error.SerializeAsString());
}

AgentService::AgentService(
  const AgentConfig & config, AgentInfo info, SessionRegistry & sessions,
  const GraphStore & graph, TopicHub & topics, TypeDefinitions & types,
  rclcpp::Clock::SharedPtr ros_clock, rclcpp::Logger logger)
: config_(config), info_(std::move(info)), sessions_(sessions), graph_(graph), topics_(topics),
  types_(types), ros_clock_(std::move(ros_clock)), logger_(std::move(logger))
{
}

void AgentService::graph_changed()
{
  graph_watches_.wake_all();
}

void AgentService::close_session(const std::string & session_id)
{
  graph_watches_.close_session(session_id, unknown_session());
  subscriptions_.close_session(session_id, unknown_session());
}

namespace
{

grpc::Status shutting_down()
{
  return error_status(
    grpc::StatusCode::UNAVAILABLE, v1::ERROR_CODE_UNAVAILABLE, "the Agent is shutting down");
}

}  // namespace

void AgentService::close_streams()
{
  shutting_down_ = true;
  graph_watches_.close_all(shutting_down());
  subscriptions_.close_all(shutting_down());
}

void AgentService::end_if_session_gone(const std::string & session_id, StreamLink & link)
{
  // The stream is registered by now. A session that ended (or a shutdown that began) after
  // this check is closed by close_session() (close_streams()), which finds the stream; one
  // before it is caught here.
  std::optional<grpc::Status> status;
  if (shutting_down_) {
    status = shutting_down();
  } else if (!sessions_.touch(session_id)) {
    status = unknown_session();
  }
  if (!status) {
    return;
  }
  std::lock_guard<std::mutex> lock(link.mutex);
  if (link.stream != nullptr) {
    link.stream->close_locked(*status);
  }
}

grpc::Status AgentService::check_session(const v1::RequestHeader & header)
{
  if (sessions_.touch(header.session_id())) {
    return grpc::Status::OK;
  }
  RCLCPP_DEBUG(
    logger_, "[%s] unknown session %s", header.correlation_id().c_str(),
    session_tag(header.session_id()).c_str());
  return unknown_session();
}

grpc::ServerUnaryReactor * AgentService::Hello(
  grpc::CallbackServerContext * context, const v1::HelloRequest * request, v1::Welcome * reply)
{
  auto * reactor = context->DefaultReactor();
  reactor->Finish(hello(*context, *request, *reply));
  return reactor;
}

grpc::Status AgentService::hello(
  grpc::CallbackServerContext & context, const v1::HelloRequest & request, v1::Welcome & reply)
{
  // The token is never logged (§14.1-3). Tokens arrive with task P7-02; until then the
  // Agent only listens on loopback and accepts every client.
  const auto & correlation_id = request.header().correlation_id();
  const auto & client = request.protocol_version();
  if (client.major() != kProtocolMajor) {
    const std::string agent_version = version_text(kProtocolMajor, kProtocolMinor);
    RCLCPP_WARN(
      logger_, "[%s] rejected client `%s`: protocol %s, Agent speaks %s",
      correlation_id.c_str(), request.client_id().c_str(),
      version_text(client.major(), client.minor()).c_str(), agent_version.c_str());
    context.AddTrailingMetadata(kProtocolVersionTrailer, agent_version);
    return error_status(
      grpc::StatusCode::FAILED_PRECONDITION, v1::ERROR_CODE_FAILED_PRECONDITION,
      "protocol version " + version_text(client.major(), client.minor()) +
      " is not compatible with " + agent_version);
  }

  std::optional<std::string> session_id;
  bool replaced = false;
  try {
    session_id = sessions_.open(request.client_id(), request.previous_session_id(), &replaced);
  } catch (const std::exception & e) {
    RCLCPP_ERROR(logger_, "[%s] cannot open a session: %s", correlation_id.c_str(), e.what());
    return error_status(
      grpc::StatusCode::INTERNAL, v1::ERROR_CODE_INTERNAL, "cannot open a session");
  }
  if (replaced) {
    // Its streams end now, not at the next expiry check.
    close_session(request.previous_session_id());
  }
  if (!session_id) {
    RCLCPP_WARN(
      logger_, "[%s] rejected client `%s`: %u sessions are open", correlation_id.c_str(),
      request.client_id().c_str(), config_.max_sessions);
    return error_status(
      grpc::StatusCode::RESOURCE_EXHAUSTED, v1::ERROR_CODE_RESOURCE_EXHAUSTED,
      "too many sessions (max_sessions = " + std::to_string(config_.max_sessions) + ")");
  }

  reply.set_session_id(*session_id);
  reply.set_agent_version(info_.agent_version);
  reply.mutable_protocol_version()->set_major(kProtocolMajor);
  reply.mutable_protocol_version()->set_minor(kProtocolMinor);
  reply.set_ros_distro(info_.ros_distro);
  reply.set_rmw(info_.rmw);
  reply.set_domain_id(info_.domain_id);
  reply.set_robot_id(info_.robot_id);
  for (const auto & capability : info_.capabilities) {
    reply.add_capabilities(capability);
  }
  reply.mutable_permissions()->set_access(v1::ACCESS_READ);
  reply.mutable_permissions()->set_record(false);
  reply.set_heartbeat_interval_ms(config_.heartbeat_interval_ms);
  auto * limits = reply.mutable_limits();
  limits->set_max_subscriptions(config_.max_subscriptions);
  limits->set_max_message_bytes(config_.max_message_bytes);
  limits->set_max_rate_hz(config_.max_rate_hz);
  limits->set_max_publish_rate_hz(config_.max_publish_rate_hz);

  RCLCPP_INFO(
    logger_, "[%s] session %s opened for client `%s` (protocol %s)", correlation_id.c_str(),
    session_tag(*session_id).c_str(), request.client_id().c_str(),
    version_text(client.major(), client.minor()).c_str());
  return grpc::Status::OK;
}

grpc::ServerUnaryReactor * AgentService::Heartbeat(
  grpc::CallbackServerContext * context, const v1::HeartbeatRequest * request,
  v1::HeartbeatReply * reply)
{
  const int64_t receive_time = wall_time_ns();
  auto * reactor = context->DefaultReactor();
  const auto session = check_session(request->header());
  if (!session.ok()) {
    reactor->Finish(session);
    return reactor;
  }
  reply->set_client_send_time_ns(request->client_send_time_ns());
  reply->set_agent_receive_time_ns(receive_time);
  reply->set_agent_ros_time_ns(ros_clock_->now().nanoseconds());
  reply->set_use_sim_time(ros_clock_->ros_time_is_active());
  reply->set_agent_steady_time_ns(steady_time_ns());
  reply->set_agent_send_time_ns(wall_time_ns());
  reactor->Finish(grpc::Status::OK);
  return reactor;
}

grpc::ServerUnaryReactor * AgentService::GetGraph(
  grpc::CallbackServerContext * context, const v1::GetGraphRequest * request, v1::Graph * reply)
{
  auto * reactor = context->DefaultReactor();
  const auto session = check_session(request->header());
  if (session.ok()) {
    *reply = graph_.snapshot();
  }
  reactor->Finish(session);
  return reactor;
}

grpc::ServerWriteReactor<v1::GraphDelta> * AgentService::WatchGraph(
  grpc::CallbackServerContext * /*context*/, const v1::WatchGraphRequest * request)
{
  const auto session = check_session(request->header());
  if (!session.ok()) {
    return new FailedWriter<v1::GraphDelta>(session);
  }
  RCLCPP_DEBUG(
    logger_, "[%s] watching the graph from cursor %llu",
    request->header().correlation_id().c_str(),
    static_cast<unsigned long long>(request->cursor()));
  auto link = std::make_shared<StreamLink>();
  auto * watch = new GraphWatch(
    graph_, graph_watches_, link, request->header().session_id(), request->cursor(), logger_,
    request->header().correlation_id());
  end_if_session_gone(request->header().session_id(), *link);
  return watch;
}

std::shared_ptr<SendQueue> AgentService::session_queue(const std::string & session_id)
{
  std::lock_guard<std::mutex> lock(queues_mutex_);
  for (auto it = queues_.begin(); it != queues_.end(); ) {
    it = it->second.expired() ? queues_.erase(it) : std::next(it);
  }
  auto queue = queues_[session_id].lock();
  if (!queue) {
    queue = std::make_shared<SendQueue>(config_.send_queue_messages, config_.send_queue_bytes);
    queues_[session_id] = queue;
  }
  return queue;
}

grpc::Status AgentService::subscribe(
  const v1::SubscribeRequest & request, SubscribeStream *& stream)
{
  const auto & header = request.header();
  auto status = check_session(header);
  if (!status.ok()) {
    return status;
  }
  if (!request.transform().name().empty()) {
    return error_status(
      grpc::StatusCode::UNIMPLEMENTED, v1::ERROR_CODE_UNIMPLEMENTED,
      "transform `" + request.transform().name() + "` is not available");
  }
  if (!std::isfinite(request.max_rate_hz()) || request.max_rate_hz() < 0.0 ||
    (request.max_rate_hz() > 0.0 && request.max_rate_hz() < kMinRateHz))
  {
    return error_status(
      grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT,
      "max_rate_hz must be 0 (the Agent's limit) or a finite number of at least " +
      std::to_string(kMinRateHz));
  }
  ChannelLimits limits;
  limits.max_rate_hz = within(request.max_rate_hz(), config_.max_rate_hz);
  limits.max_message_bytes = within(request.max_message_bytes(), config_.max_message_bytes);

  SubscribeParts parts;
  parts.registry = &subscriptions_;
  parts.link = std::make_shared<StreamLink>();
  parts.id = subscriptions_.add(header.session_id(), parts.link, config_.max_subscriptions);
  if (parts.id == 0) {
    return error_status(
      grpc::StatusCode::RESOURCE_EXHAUSTED, v1::ERROR_CODE_RESOURCE_EXHAUSTED,
      "too many subscriptions (max_subscriptions = " +
      std::to_string(config_.max_subscriptions) + ")");
  }
  parts.queue = session_queue(header.session_id());
  parts.channel = parts.queue->open(limits);
  TopicHub::Joined joined;
  status = topics_.join(
    request.topic(), request.type(), request.has_qos() ? &request.qos() : nullptr,
    queue_sink(parts.queue, parts.channel, parts.link), joined);
  if (!status.ok()) {
    parts.queue->close(parts.channel);
    subscriptions_.remove(parts.id);
    return status;
  }
  parts.membership = std::move(joined.membership);
  parts.subscribed.set_subscription_id(parts.id);
  parts.subscribed.set_type(joined.type);
  *parts.subscribed.mutable_qos() = joined.qos;
  const auto definition = types_.get(joined.type);
  if (definition) {
    *parts.subscribed.mutable_definition() = *definition;
  }
  parts.topic = request.topic();
  parts.correlation_id = header.correlation_id();
  RCLCPP_INFO(
    logger_, "[%s] subscription %llu: %s (%s)%s", header.correlation_id().c_str(),
    static_cast<unsigned long long>(parts.id), request.topic().c_str(), joined.type.c_str(),
    definition ? "" : ", no type definition installed");
  const auto link = parts.link;
  stream = new SubscribeStream(std::move(parts), logger_);
  end_if_session_gone(header.session_id(), *link);
  return grpc::Status::OK;
}

grpc::ServerWriteReactor<v1::SubscribeEvent> * AgentService::Subscribe(
  grpc::CallbackServerContext * /*context*/, const v1::SubscribeRequest * request)
{
  SubscribeStream * stream = nullptr;
  const auto status = subscribe(*request, stream);
  if (!status.ok()) {
    RCLCPP_INFO(
      logger_, "[%s] subscribe to %s refused: %s", request->header().correlation_id().c_str(),
      request->topic().c_str(), status.error_message().c_str());
    return new FailedWriter<v1::SubscribeEvent>(status);
  }
  return stream;
}

grpc::ServerUnaryReactor * AgentService::GetTypeDefinition(
  grpc::CallbackServerContext * context, const v1::GetTypeDefinitionRequest * request,
  v1::TypeDefinition * reply)
{
  auto * reactor = context->DefaultReactor();
  auto status = check_session(request->header());
  if (status.ok()) {
    if (!parse_interface_name(request->type())) {
      status = error_status(
        grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT,
        "`" + request->type() + "` is not a type name (package/msg/Name)");
    } else if (auto definition = types_.get(request->type())) {
      *reply = std::move(*definition);
    } else {
      status = error_status(
        grpc::StatusCode::NOT_FOUND, v1::ERROR_CODE_NOT_FOUND,
        "no definition of `" + request->type() + "` is installed on the Agent");
    }
  }
  reactor->Finish(status);
  return reactor;
}

}  // namespace ros2studio_agent
