// The gRPC service `ros2studio.agent.v1.Agent` (spec §6.2, §6.3).

#ifndef ROS2STUDIO_AGENT__AGENT_SERVICE_HPP_
#define ROS2STUDIO_AGENT__AGENT_SERVICE_HPP_

#include <grpcpp/grpcpp.h>

#include <cstdint>
#include <string>
#include <vector>

#include "rclcpp/clock.hpp"
#include "rclcpp/logger.hpp"
#include "ros2studio/agent/v1/agent.grpc.pb.h"
#include "ros2studio_agent/config.hpp"
#include "ros2studio_agent/session.hpp"

namespace ros2studio_agent
{

namespace v1 = ::ros2studio::agent::v1;

/// The protocol version this Agent speaks; a client with another major is rejected.
constexpr uint32_t kProtocolMajor = 1;
constexpr uint32_t kProtocolMinor = 0;
/// Trailing metadata of a rejected Hello carrying the Agent's version ("1.0").
constexpr const char * kProtocolVersionTrailer = "ros2studio-protocol-version";

/// What Welcome reports about the Agent's ROS environment.
struct AgentInfo
{
  std::string agent_version;
  std::string ros_distro;
  std::string rmw;
  uint32_t domain_id{0};
  std::string robot_id;
  std::vector<std::string> capabilities;
};

/// A failed call: gRPC `code`, with an `Error` in the status details (common.proto).
grpc::Status error_status(
  grpc::StatusCode code, v1::ErrorCode error_code, const std::string & message);

/// Callback-API implementation. Handlers run on gRPC threads, never block and never touch
/// the rclcpp executor; everything they share is thread-safe.
class AgentService final : public v1::Agent::CallbackService
{
public:
  AgentService(
    const AgentConfig & config, AgentInfo info, SessionRegistry & sessions,
    rclcpp::Clock::SharedPtr ros_clock, rclcpp::Logger logger);

  grpc::ServerUnaryReactor * Hello(
    grpc::CallbackServerContext * context, const v1::HelloRequest * request,
    v1::Welcome * reply) override;
  grpc::ServerUnaryReactor * Heartbeat(
    grpc::CallbackServerContext * context, const v1::HeartbeatRequest * request,
    v1::HeartbeatReply * reply) override;

private:
  grpc::Status hello(
    grpc::CallbackServerContext & context, const v1::HelloRequest & request,
    v1::Welcome & reply);

  const AgentConfig config_;
  const AgentInfo info_;
  SessionRegistry & sessions_;
  rclcpp::Clock::SharedPtr ros_clock_;
  rclcpp::Logger logger_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__AGENT_SERVICE_HPP_
