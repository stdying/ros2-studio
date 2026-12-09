#include "ros2studio_agent/agent_service.hpp"

#include <chrono>
#include <memory>
#include <optional>
#include <string>
#include <utility>

#include "rclcpp/logging.hpp"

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
    const GraphStore & graph, StreamRegistry & registry, const std::string & session_id,
    uint64_t cursor, rclcpp::Logger logger, std::string correlation_id)
  : graph_(graph), registry_(registry), link_(std::make_shared<StreamLink>()), cursor_(cursor),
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
  const GraphStore & graph, rclcpp::Clock::SharedPtr ros_clock, rclcpp::Logger logger)
: config_(config), info_(std::move(info)), sessions_(sessions), graph_(graph),
  ros_clock_(std::move(ros_clock)), logger_(std::move(logger))
{
}

void AgentService::graph_changed()
{
  graph_watches_.wake_all();
}

void AgentService::close_session(const std::string & session_id)
{
  graph_watches_.close_session(session_id, unknown_session());
}

void AgentService::close_streams()
{
  graph_watches_.close_all(
    error_status(
      grpc::StatusCode::UNAVAILABLE, v1::ERROR_CODE_UNAVAILABLE, "the Agent is shutting down"));
}

grpc::Status AgentService::check_session(const v1::RequestHeader & header)
{
  if (sessions_.touch(header.session_id())) {
    return grpc::Status::OK;
  }
  RCLCPP_DEBUG(
    logger_, "[%s] unknown session `%s`", header.correlation_id().c_str(),
    header.session_id().c_str());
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

  const auto session_id = sessions_.open(request.client_id());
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
    session_id->c_str(), request.client_id().c_str(),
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
  return new GraphWatch(
    graph_, graph_watches_, request->header().session_id(), request->cursor(), logger_,
    request->header().correlation_id());
}

}  // namespace ros2studio_agent
