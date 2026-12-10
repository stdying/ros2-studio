// QoS profiles between rmw and the protocol (common.proto `Qos`), and the profile a
// subscription requests by default (spec §6.3, task P2-03).

#ifndef ROS2STUDIO_AGENT__QOS_HPP_
#define ROS2STUDIO_AGENT__QOS_HPP_

#include <string>
#include <vector>

#include "rclcpp/qos.hpp"
#include "rclcpp/node_interfaces/node_graph_interface.hpp"
#include "ros2studio/agent/v1/common.pb.h"

namespace ros2studio_agent
{

namespace v1 = ::ros2studio::agent::v1;

/// KEEP_LAST depth of the subscriptions the Agent makes, unless a client asks for another.
constexpr size_t kDefaultDepth = 10;
/// Largest KEEP_LAST depth a client may ask for; KEEP_ALL is refused (bounded memory).
constexpr uint32_t kMaxDepth = 1000;

/// rmw profile -> protocol. "System default" / unknown enums and zero durations stay unset;
/// infinite durations become INT64_MAX.
v1::Qos to_qos(const rmw_qos_profile_t & profile);

/// A profile compatible with all `publishers`, as rosbag2 chooses it: RELIABLE when every
/// publisher is reliable (else BEST_EFFORT), TRANSIENT_LOCAL when every publisher is
/// (else VOLATILE), KEEP_LAST with the larger of kDefaultDepth and the publishers' depth.
/// Without publishers: BEST_EFFORT and VOLATILE, which match any publisher that appears.
rclcpp::QoS adapted_qos(const std::vector<rclcpp::TopicEndpointInfo> & publishers);

/// `base` with every field `request` sets replaced. Returns an explanation instead when the
/// request cannot be honoured (KEEP_ALL, depth above kMaxDepth, negative durations, unknown
/// enum values); `base` is then partly changed and must not be used.
std::string apply_qos(const v1::Qos & request, rclcpp::QoS & base);

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__QOS_HPP_
