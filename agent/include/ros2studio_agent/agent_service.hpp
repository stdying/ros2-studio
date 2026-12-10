// The gRPC service `ros2studio.agent.v1.Agent` (spec §6.2, §6.3).

#ifndef ROS2STUDIO_AGENT__AGENT_SERVICE_HPP_
#define ROS2STUDIO_AGENT__AGENT_SERVICE_HPP_

#include <grpcpp/grpcpp.h>

#include <atomic>
#include <cstdint>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

#include "rclcpp/clock.hpp"
#include "rclcpp/logger.hpp"
#include "ros2studio/agent/v1/agent.grpc.pb.h"
#include "ros2studio_agent/config.hpp"
#include "ros2studio_agent/graph.hpp"
#include "ros2studio_agent/send_queue.hpp"
#include "ros2studio_agent/session.hpp"
#include "ros2studio_agent/streams.hpp"
#include "ros2studio_agent/topic_hub.hpp"
#include "ros2studio_agent/type_definitions.hpp"

namespace ros2studio_agent
{

namespace v1 = ::ros2studio::agent::v1;

class SubscribeStream;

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
    const GraphStore & graph, TopicHub & topics, TypeDefinitions & types,
    rclcpp::Clock::SharedPtr ros_clock, rclcpp::Logger logger);

  /// The graph changed: running WatchGraph calls send what is new.
  void graph_changed();
  /// Ends the streams of a session that expired.
  void close_session(const std::string & session_id);
  /// Ends all streams, before the server shuts down.
  void close_streams();

  grpc::ServerUnaryReactor * Hello(
    grpc::CallbackServerContext * context, const v1::HelloRequest * request,
    v1::Welcome * reply) override;
  grpc::ServerUnaryReactor * Heartbeat(
    grpc::CallbackServerContext * context, const v1::HeartbeatRequest * request,
    v1::HeartbeatReply * reply) override;
  grpc::ServerUnaryReactor * GetGraph(
    grpc::CallbackServerContext * context, const v1::GetGraphRequest * request,
    v1::Graph * reply) override;
  grpc::ServerWriteReactor<v1::GraphDelta> * WatchGraph(
    grpc::CallbackServerContext * context, const v1::WatchGraphRequest * request) override;
  grpc::ServerWriteReactor<v1::SubscribeEvent> * Subscribe(
    grpc::CallbackServerContext * context, const v1::SubscribeRequest * request) override;
  grpc::ServerUnaryReactor * GetTypeDefinition(
    grpc::CallbackServerContext * context, const v1::GetTypeDefinitionRequest * request,
    v1::TypeDefinition * reply) override;

private:
  grpc::Status hello(
    grpc::CallbackServerContext & context, const v1::HelloRequest & request,
    v1::Welcome & reply);
  /// OK when `header` names a live session (and keeps it alive), else UNAVAILABLE.
  grpc::Status check_session(const v1::RequestHeader & header);
  /// Ends the just registered stream behind `link` when its session ended meanwhile (the
  /// session's streams were closed before this one was registered).
  void end_if_session_gone(const std::string & session_id, StreamLink & link);
  /// The send queue shared by the Subscribe calls of a session.
  std::shared_ptr<SendQueue> session_queue(const std::string & session_id);
  /// Validates the request and starts the stream, or returns why not.
  grpc::Status subscribe(const v1::SubscribeRequest & request, SubscribeStream *& stream);

  const AgentConfig config_;
  const AgentInfo info_;
  SessionRegistry & sessions_;
  const GraphStore & graph_;
  TopicHub & topics_;
  TypeDefinitions & types_;
  StreamRegistry graph_watches_;
  StreamRegistry subscriptions_;
  /// Set by close_streams(): streams that start later end at once.
  std::atomic<bool> shutting_down_{false};
  std::mutex queues_mutex_;
  std::map<std::string, std::weak_ptr<SendQueue>> queues_;
  rclcpp::Clock::SharedPtr ros_clock_;
  rclcpp::Logger logger_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__AGENT_SERVICE_HPP_
