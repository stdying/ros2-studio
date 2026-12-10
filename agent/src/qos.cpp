#include "ros2studio_agent/qos.hpp"

#include <algorithm>
#include <cstdint>
#include <limits>
#include <optional>
#include <string>
#include <vector>

namespace ros2studio_agent
{

namespace
{

/// rmw_time_t -> nanoseconds; INT64_MAX is "infinite". Unset for "unspecified" (0).
std::optional<int64_t> duration_ns(const rmw_time_t & time)
{
  if (time.sec == 0 && time.nsec == 0) {
    return std::nullopt;
  }
  constexpr uint64_t max = std::numeric_limits<int64_t>::max();
  if (time.sec >= max / 1000000000u) {
    return std::numeric_limits<int64_t>::max();
  }
  const uint64_t ns = time.sec * 1000000000u + time.nsec;
  return ns >= max ? std::numeric_limits<int64_t>::max() : static_cast<int64_t>(ns);
}

}  // namespace

v1::Qos to_qos(const rmw_qos_profile_t & p)
{
  v1::Qos qos;
  switch (p.reliability) {
    case RMW_QOS_POLICY_RELIABILITY_RELIABLE:
      qos.set_reliability(v1::Qos::RELIABILITY_RELIABLE);
      break;
    case RMW_QOS_POLICY_RELIABILITY_BEST_EFFORT:
      qos.set_reliability(v1::Qos::RELIABILITY_BEST_EFFORT);
      break;
    default:
      break;
  }
  switch (p.durability) {
    case RMW_QOS_POLICY_DURABILITY_VOLATILE:
      qos.set_durability(v1::Qos::DURABILITY_VOLATILE);
      break;
    case RMW_QOS_POLICY_DURABILITY_TRANSIENT_LOCAL:
      qos.set_durability(v1::Qos::DURABILITY_TRANSIENT_LOCAL);
      break;
    default:
      break;
  }
  switch (p.history) {
    case RMW_QOS_POLICY_HISTORY_KEEP_LAST:
      qos.set_history(v1::Qos::HISTORY_KEEP_LAST);
      break;
    case RMW_QOS_POLICY_HISTORY_KEEP_ALL:
      qos.set_history(v1::Qos::HISTORY_KEEP_ALL);
      break;
    default:
      break;
  }
  qos.set_depth(static_cast<uint32_t>(std::min<size_t>(p.depth, UINT32_MAX)));
  switch (p.liveliness) {
    case RMW_QOS_POLICY_LIVELINESS_AUTOMATIC:
      qos.set_liveliness(v1::Qos::LIVELINESS_AUTOMATIC);
      break;
    case RMW_QOS_POLICY_LIVELINESS_MANUAL_BY_TOPIC:
      qos.set_liveliness(v1::Qos::LIVELINESS_MANUAL_BY_TOPIC);
      break;
    default:
      break;
  }
  if (const auto ns = duration_ns(p.deadline)) {
    qos.set_deadline_ns(*ns);
  }
  if (const auto ns = duration_ns(p.lifespan)) {
    qos.set_lifespan_ns(*ns);
  }
  if (const auto ns = duration_ns(p.liveliness_lease_duration)) {
    qos.set_liveliness_lease_duration_ns(*ns);
  }
  return qos;
}

namespace
{

rmw_time_t to_rmw_time(int64_t ns)
{
  if (ns == std::numeric_limits<int64_t>::max()) {
    return RMW_DURATION_INFINITE;
  }
  return rmw_time_t{static_cast<uint64_t>(ns / 1000000000), static_cast<uint64_t>(ns % 1000000000)};
}

}  // namespace

rclcpp::QoS adapted_qos(const std::vector<rclcpp::TopicEndpointInfo> & publishers)
{
  rclcpp::QoS qos(kDefaultDepth);
  if (publishers.empty()) {
    qos.best_effort().durability_volatile();
    return qos;
  }
  bool all_reliable = true;
  bool all_transient_local = true;
  size_t depth = kDefaultDepth;
  for (const auto & publisher : publishers) {
    const auto & p = publisher.qos_profile().get_rmw_qos_profile();
    all_reliable = all_reliable && p.reliability == RMW_QOS_POLICY_RELIABILITY_RELIABLE;
    all_transient_local =
      all_transient_local && p.durability == RMW_QOS_POLICY_DURABILITY_TRANSIENT_LOCAL;
    if (p.history == RMW_QOS_POLICY_HISTORY_KEEP_LAST) {
      depth = std::max(depth, p.depth);
    }
  }
  qos.keep_last(std::min<size_t>(depth, kMaxDepth));
  if (all_reliable) {
    qos.reliable();
  } else {
    qos.best_effort();
  }
  if (all_transient_local) {
    qos.transient_local();
  } else {
    qos.durability_volatile();
  }
  return qos;
}

std::string apply_qos(const v1::Qos & request, rclcpp::QoS & qos)
{
  switch (request.history()) {
    case v1::Qos::HISTORY_KEEP_ALL:
      return "history KEEP_ALL is not allowed (unbounded); use KEEP_LAST";
    case v1::Qos::HISTORY_KEEP_LAST:
    case v1::Qos::HISTORY_UNSPECIFIED:
      break;
    default:
      return "unknown history";
  }
  if (request.depth() > kMaxDepth) {
    return "depth " + std::to_string(request.depth()) + " exceeds " + std::to_string(kMaxDepth);
  }
  if (request.depth() > 0) {
    qos.keep_last(request.depth());
  }
  switch (request.reliability()) {
    case v1::Qos::RELIABILITY_RELIABLE:
      qos.reliable();
      break;
    case v1::Qos::RELIABILITY_BEST_EFFORT:
      qos.best_effort();
      break;
    case v1::Qos::RELIABILITY_UNSPECIFIED:
      break;
    default:
      return "unknown reliability";
  }
  switch (request.durability()) {
    case v1::Qos::DURABILITY_VOLATILE:
      qos.durability_volatile();
      break;
    case v1::Qos::DURABILITY_TRANSIENT_LOCAL:
      qos.transient_local();
      break;
    case v1::Qos::DURABILITY_UNSPECIFIED:
      break;
    default:
      return "unknown durability";
  }
  switch (request.liveliness()) {
    case v1::Qos::LIVELINESS_AUTOMATIC:
      qos.liveliness(rclcpp::LivelinessPolicy::Automatic);
      break;
    case v1::Qos::LIVELINESS_MANUAL_BY_TOPIC:
      qos.liveliness(rclcpp::LivelinessPolicy::ManualByTopic);
      break;
    case v1::Qos::LIVELINESS_UNSPECIFIED:
      break;
    default:
      return "unknown liveliness";
  }
  if ((request.has_deadline_ns() && request.deadline_ns() < 0) ||
    (request.has_lifespan_ns() && request.lifespan_ns() < 0) ||
    (request.has_liveliness_lease_duration_ns() && request.liveliness_lease_duration_ns() < 0))
  {
    return "durations must not be negative";
  }
  if (request.has_deadline_ns()) {
    qos.deadline(to_rmw_time(request.deadline_ns()));
  }
  if (request.has_lifespan_ns()) {
    qos.lifespan(to_rmw_time(request.lifespan_ns()));
  }
  if (request.has_liveliness_lease_duration_ns()) {
    qos.liveliness_lease_duration(to_rmw_time(request.liveliness_lease_duration_ns()));
  }
  return {};
}

}  // namespace ros2studio_agent
