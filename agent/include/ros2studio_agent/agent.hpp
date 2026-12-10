// The Agent process: a ROS node plus the gRPC server (spec §6).

#ifndef ROS2STUDIO_AGENT__AGENT_HPP_
#define ROS2STUDIO_AGENT__AGENT_HPP_

#include <grpcpp/grpcpp.h>

#include <memory>

#include "rclcpp/rclcpp.hpp"
#include "ros2studio_agent/agent_service.hpp"
#include "ros2studio_agent/config.hpp"
#include "ros2studio_agent/graph.hpp"
#include "ros2studio_agent/graph_monitor.hpp"
#include "ros2studio_agent/session.hpp"
#include "ros2studio_agent/topic_hub.hpp"
#include "ros2studio_agent/type_definitions.hpp"

namespace ros2studio_agent
{

/// Owns the node `ros2studio_agent` and the gRPC server. The server runs on its own
/// threads; the node is spun by whoever owns the Agent (main() or a test), so neither
/// blocks the other.
class Agent
{
public:
  /// Reads the configuration from the node's parameters and starts listening. Throws
  /// ConfigError for an unusable configuration or when the address cannot be bound.
  explicit Agent(const rclcpp::NodeOptions & options = rclcpp::NodeOptions());
  ~Agent();

  Agent(const Agent &) = delete;
  Agent & operator=(const Agent &) = delete;

  rclcpp::Node::SharedPtr node() const {return node_;}
  const AgentConfig & config() const {return config_;}
  /// The port actually bound (differs from the configured one when that is 0).
  int port() const {return port_;}
  const GraphStore & graph() const {return *graph_;}
  /// The shared ROS subscriptions of all clients.
  const TopicHub & topics() const {return *topics_;}
  /// Stops accepting calls and waits briefly for running ones. Idempotent.
  void shutdown();

private:
  rclcpp::Node::SharedPtr node_;
  AgentConfig config_;
  std::unique_ptr<SessionRegistry> sessions_;
  std::unique_ptr<GraphStore> graph_;
  std::unique_ptr<TopicHub> topics_;
  std::unique_ptr<TypeDefinitions> types_;
  std::unique_ptr<AgentService> service_;
  std::unique_ptr<grpc::Server> server_;
  std::unique_ptr<GraphMonitor> graph_monitor_;
  rclcpp::TimerBase::SharedPtr expiry_timer_;
  int port_{0};
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__AGENT_HPP_
