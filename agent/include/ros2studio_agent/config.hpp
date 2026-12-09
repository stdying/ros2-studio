// Agent configuration from ROS parameters (spec §6.8, §14.1).

#ifndef ROS2STUDIO_AGENT__CONFIG_HPP_
#define ROS2STUDIO_AGENT__CONFIG_HPP_

#include <cstdint>
#include <stdexcept>
#include <string>
#include <vector>

#include "rclcpp/node.hpp"

namespace ros2studio_agent
{

/// Settings of one Agent process. Defaults match config/agent.yaml.
struct AgentConfig
{
  /// Only loopback addresses until TLS and tokens exist (§14.1-1, task P7-02).
  std::string listen_address{"127.0.0.1"};
  /// 0 lets the system choose a free port (tests).
  uint16_t port{50151};
  /// Distinguishes robots (§6.2); empty means the host name.
  std::string robot_id;
  /// How often clients send Heartbeat; a session ends after three missed intervals.
  uint32_t heartbeat_interval_ms{1000};
  uint32_t max_sessions{8};
  // Limits per session (§14.1-5); 0 means "not limited" where the protocol allows it.
  uint32_t max_subscriptions{64};
  uint64_t max_message_bytes{8u << 20};
  double max_rate_hz{0.0};
  double max_publish_rate_hz{10.0};
  /// Bounded send queue of each client (DropOldest when full, §6.4).
  uint32_t send_queue_messages{1024};
  uint64_t send_queue_bytes{64u << 20};
  /// Largest gRPC message the Agent accepts.
  uint32_t max_receive_message_bytes{16u << 20};
  /// Graph deltas kept for WatchGraph; an older cursor gets RESYNC_REQUIRED.
  uint32_t graph_history{1000};
  /// Collect the graph this often in addition to graph events; 0: events only.
  uint32_t graph_poll_interval_ms{0};
};

/// The configuration cannot be used; the Agent refuses to start.
class ConfigError : public std::runtime_error
{
public:
  using std::runtime_error::runtime_error;
};

/// True for 127.0.0.0/8, ::1 and "localhost".
bool is_loopback(const std::string & address);

/// Problems of `config`; empty when it is usable.
std::vector<std::string> validate(const AgentConfig & config);

/// Declares the read-only parameters on `node` and reads them. Throws ConfigError when a
/// value is out of range or validate() finds problems.
AgentConfig declare_config(rclcpp::Node & node);

/// "host:port" for gRPC, with IPv6 addresses in brackets.
std::string listen_endpoint(const std::string & address, uint16_t port);

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__CONFIG_HPP_
