#include "ros2studio_agent/config.hpp"

#include <arpa/inet.h>

#include <cmath>
#include <cstdint>
#include <limits>
#include <string>
#include <vector>

#include "rcl_interfaces/msg/parameter_descriptor.hpp"
#include "ros2studio_agent/send_queue.hpp"

namespace ros2studio_agent
{

namespace
{

rcl_interfaces::msg::ParameterDescriptor read_only(const char * description)
{
  rcl_interfaces::msg::ParameterDescriptor d;
  d.description = description;
  d.read_only = true;
  return d;
}

/// Declares an integer parameter and checks it fits [min, max].
int64_t declare_int(
  rclcpp::Node & node, const char * name, int64_t default_value, int64_t min, int64_t max,
  const char * description)
{
  const auto value = node.declare_parameter<int64_t>(name, default_value, read_only(description));
  if (value < min || value > max) {
    throw ConfigError(
            std::string("parameter `") + name + "` = " + std::to_string(value) +
            " is outside [" + std::to_string(min) + ", " + std::to_string(max) + "]");
  }
  return value;
}

}  // namespace

bool is_loopback(const std::string & address)
{
  if (address == "localhost") {
    return true;
  }
  in_addr v4{};
  if (inet_pton(AF_INET, address.c_str(), &v4) == 1) {
    return (ntohl(v4.s_addr) >> 24) == 127;
  }
  in6_addr v6{};
  if (inet_pton(AF_INET6, address.c_str(), &v6) == 1) {
    return IN6_IS_ADDR_LOOPBACK(&v6);
  }
  return false;
}

std::vector<std::string> validate(const AgentConfig & config)
{
  std::vector<std::string> problems;
  if (!is_loopback(config.listen_address)) {
    problems.push_back(
      "listen_address `" + config.listen_address +
      "` is not a loopback address: listening on other addresses requires TLS and tokens, "
      "which this Agent version cannot configure yet");
  }
  if (config.heartbeat_interval_ms < 100) {
    problems.push_back("heartbeat_interval_ms must be at least 100");
  }
  if (config.max_sessions == 0) {
    problems.push_back("max_sessions must be at least 1");
  }
  if (config.send_queue_messages == 0 || config.send_queue_bytes == 0) {
    problems.push_back("send_queue_messages and send_queue_bytes must be positive");
  }
  // Every forwarded message has a bound, which clients size their gRPC receive limit by,
  // and a message of that size must fit into the queue with its metadata.
  constexpr uint64_t overhead = SendQueue::kOverheadBytes;
  if (config.max_message_bytes == 0) {
    problems.push_back("max_message_bytes must be positive");
  } else if (config.send_queue_bytes < overhead ||
    config.send_queue_bytes - overhead < config.max_message_bytes)
  {
    problems.push_back(
      "send_queue_bytes must be at least max_message_bytes + " + std::to_string(overhead));
  }
  if (!std::isfinite(config.max_rate_hz) || !std::isfinite(config.max_publish_rate_hz) ||
    config.max_rate_hz < 0.0 || config.max_publish_rate_hz < 0.0)
  {
    problems.push_back("max_rate_hz and max_publish_rate_hz must be finite and not negative");
  } else if ((config.max_rate_hz > 0.0 && config.max_rate_hz < kMinRateHz) ||
    (config.max_publish_rate_hz > 0.0 && config.max_publish_rate_hz < kMinRateHz))
  {
    problems.push_back(
      "max_rate_hz and max_publish_rate_hz must be 0 (not limited) or at least " +
      std::to_string(kMinRateHz));
  }
  if (config.max_receive_message_bytes < 4096) {
    problems.push_back("max_receive_message_bytes must be at least 4096");
  }
  if (config.graph_history == 0) {
    problems.push_back("graph_history must be at least 1");
  }
  if (config.graph_poll_interval_ms != 0 && config.graph_poll_interval_ms < 100) {
    problems.push_back("graph_poll_interval_ms must be 0 (events only) or at least 100");
  }
  return problems;
}

AgentConfig declare_config(rclcpp::Node & node)
{
  constexpr int64_t u32 = std::numeric_limits<uint32_t>::max();
  constexpr int64_t i64 = std::numeric_limits<int64_t>::max();
  AgentConfig c;
  c.listen_address = node.declare_parameter<std::string>(
    "listen_address", c.listen_address, read_only("Address of the gRPC server (loopback only)"));
  c.port = static_cast<uint16_t>(declare_int(
      node, "port", c.port, 0, 65535, "gRPC port; 0 picks a free one"));
  c.robot_id = node.declare_parameter<std::string>(
    "robot_id", c.robot_id, read_only("Robot identifier reported in Welcome; empty: host name"));
  c.heartbeat_interval_ms = static_cast<uint32_t>(declare_int(
      node, "heartbeat_interval_ms", c.heartbeat_interval_ms, 0, u32,
      "Client heartbeat period; sessions end after three missed heartbeats"));
  c.max_sessions = static_cast<uint32_t>(declare_int(
      node, "max_sessions", c.max_sessions, 0, u32, "Concurrent client sessions"));
  c.max_subscriptions = static_cast<uint32_t>(declare_int(
      node, "max_subscriptions", c.max_subscriptions, 0, u32,
      "Subscriptions per session; 0: not limited"));
  c.max_message_bytes = static_cast<uint64_t>(declare_int(
      node, "max_message_bytes", static_cast<int64_t>(c.max_message_bytes), 0, i64,
      "Larger messages are forwarded as metadata only (at least 1)"));
  c.max_rate_hz = node.declare_parameter<double>(
    "max_rate_hz", c.max_rate_hz, read_only("Upper bound of a subscription's rate; 0: none"));
  c.max_publish_rate_hz = node.declare_parameter<double>(
    "max_publish_rate_hz", c.max_publish_rate_hz,
    read_only("Upper bound of Publish calls per second and topic; 0: none"));
  c.send_queue_messages = static_cast<uint32_t>(declare_int(
      node, "send_queue_messages", c.send_queue_messages, 0, u32,
      "Messages in each client's send queue (DropOldest)"));
  c.send_queue_bytes = static_cast<uint64_t>(declare_int(
      node, "send_queue_bytes", static_cast<int64_t>(c.send_queue_bytes), 0, i64,
      "Bytes in each client's send queue (DropOldest)"));
  c.max_receive_message_bytes = static_cast<uint32_t>(declare_int(
      node, "max_receive_message_bytes", c.max_receive_message_bytes, 0,
      std::numeric_limits<int32_t>::max(), "Largest gRPC request the Agent accepts"));
  c.graph_history = static_cast<uint32_t>(declare_int(
      node, "graph_history", c.graph_history, 0, u32,
      "Graph deltas kept for WatchGraph; older cursors must take a new snapshot"));
  c.graph_poll_interval_ms = static_cast<uint32_t>(declare_int(
      node, "graph_poll_interval_ms", c.graph_poll_interval_ms, 0, u32,
      "Also collect the graph this often, besides graph events; 0: events only"));

  const auto problems = validate(c);
  if (!problems.empty()) {
    std::string text = "invalid configuration:";
    for (const auto & p : problems) {
      text += "\n  - " + p;
    }
    throw ConfigError(text);
  }
  return c;
}

std::string listen_endpoint(const std::string & address, uint16_t port)
{
  const bool v6 = address.find(':') != std::string::npos;
  return (v6 ? "[" + address + "]" : address) + ":" + std::to_string(port);
}

}  // namespace ros2studio_agent
