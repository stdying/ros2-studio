#include "ros2studio_agent/agent_service.hpp"

#include <chrono>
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
  rclcpp::Clock::SharedPtr ros_clock, rclcpp::Logger logger)
: config_(config), info_(std::move(info)), sessions_(sessions), ros_clock_(std::move(ros_clock)),
  logger_(std::move(logger))
{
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
  if (!sessions_.touch(request->header().session_id())) {
    RCLCPP_DEBUG(
      logger_, "[%s] heartbeat for unknown session `%s`",
      request->header().correlation_id().c_str(), request->header().session_id().c_str());
    reactor->Finish(
      error_status(
        grpc::StatusCode::UNAVAILABLE, v1::ERROR_CODE_UNAVAILABLE,
        "unknown or expired session; open a new one with Hello"));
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

}  // namespace ros2studio_agent
