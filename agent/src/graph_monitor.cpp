#include "ros2studio_agent/graph_monitor.hpp"

#include <algorithm>
#include <cstdint>
#include <limits>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace ros2studio_agent
{

namespace
{

/// Graph events come in bursts (one per discovered endpoint); one collection after a short
/// pause covers a whole burst.
constexpr std::chrono::milliseconds kSettle{50};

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

/// rmw_dds_common's placeholder for an endpoint whose participant has not yet announced its
/// nodes; a later graph event fills in the name.
constexpr const char * kUnknownNodeName = "_NODE_NAME_UNKNOWN_";

void add_endpoints(
  const std::vector<rclcpp::TopicEndpointInfo> & infos,
  google::protobuf::RepeatedPtrField<v1::Endpoint> * endpoints)
{
  for (const auto & info : infos) {
    auto * endpoint = endpoints->Add();
    if (info.node_name() != kUnknownNodeName) {
      endpoint->set_node(qualified_name(info.node_namespace(), info.node_name()));
    }
    endpoint->set_type(info.topic_type());
    *endpoint->mutable_qos() = to_qos(info.qos_profile().get_rmw_qos_profile());
    const auto & gid = info.endpoint_gid();
    endpoint->set_gid(gid.data(), gid.size());
  }
}

}  // namespace

GraphState collect_graph(rclcpp::Node & node)
{
  // Entities may disappear between two queries; a query about a vanished node throws, and
  // the event of that change triggers the next collection, so it is simply skipped.
  auto graph = node.get_node_graph_interface();
  GraphState state;

  std::map<std::pair<std::string, std::string>, uint32_t> instances;
  for (const auto & [name, ns] : graph->get_node_names_and_namespaces()) {
    ++instances[{ns, name}];
  }
  for (const auto & [key, count] : instances) {
    v1::Node entry;
    entry.set_name(qualified_name(key.first, key.second));
    entry.set_instances(count);
    state.nodes[entry.name()] = std::move(entry);
  }

  for (const auto & [name, types] : graph->get_topic_names_and_types()) {
    v1::Topic topic;
    topic.set_name(name);
    for (const auto & type : types) {
      topic.add_types(type);
    }
    add_endpoints(graph->get_publishers_info_by_topic(name), topic.mutable_publishers());
    add_endpoints(graph->get_subscriptions_info_by_topic(name), topic.mutable_subscribers());
    state.topics[name] = std::move(topic);
  }

  for (const auto & [name, types] : graph->get_service_names_and_types()) {
    auto & service = state.services[name];
    service.set_name(name);
    for (const auto & type : types) {
      service.add_types(type);
    }
  }
  for (const auto & [key, count] : instances) {
    const auto & [ns, name] = key;
    const auto node_name = qualified_name(ns, name);
    std::map<std::string, std::vector<std::string>> servers;
    std::map<std::string, std::vector<std::string>> clients;
    try {
      servers = graph->get_service_names_and_types_by_node(name, ns);
      clients = graph->get_client_names_and_types_by_node(name, ns);
    } catch (const std::exception &) {
      continue;
    }
    for (const auto & [service_name, types] : servers) {
      auto & service = state.services[service_name];
      service.set_name(service_name);
      service.add_servers(node_name);
      for (const auto & type : types) {
        service.add_types(type);
      }
    }
    for (const auto & [service_name, types] : clients) {
      auto & service = state.services[service_name];
      service.set_name(service_name);
      service.add_clients(node_name);
      for (const auto & type : types) {
        service.add_types(type);
      }
    }
  }

  infer_actions(state);
  normalize(state);
  return state;
}

GraphMonitor::GraphMonitor(
  rclcpp::Node::SharedPtr node, GraphStore & store, std::chrono::milliseconds poll_interval)
: node_(std::move(node)), store_(store), poll_interval_(poll_interval),
  event_(node_->get_graph_event())
{
  store_.update(collect_graph(*node_));
  thread_ = std::thread([this]() {run();});
}

GraphMonitor::~GraphMonitor()
{
  stop();
}

void GraphMonitor::stop()
{
  stop_ = true;
  // Wakes wait_for_graph_change(), which waits on the node's graph condition variable.
  // Throws once the context is shut down; then the wait ends by itself.
  try {
    node_->get_node_graph_interface()->notify_graph_change();
  } catch (const std::exception &) {
  }
  if (thread_.joinable()) {
    thread_.join();
  }
}

void GraphMonitor::run()
{
  // Without polling, wake up now and then anyway to notice stop() and shutdown.
  const auto wait = poll_interval_.count() > 0 ? poll_interval_ : std::chrono::milliseconds(1000);
  const auto context = node_->get_node_base_interface()->get_context();
  while (!stop_ && context->is_valid()) {
    try {
      node_->wait_for_graph_change(event_, wait);
    } catch (const std::exception & e) {
      RCLCPP_ERROR(node_->get_logger(), "graph monitor stopped: %s", e.what());
      return;
    }
    if (stop_) {
      return;
    }
    const bool by_event = event_->check_and_clear();
    if (!by_event && poll_interval_.count() == 0) {
      continue;
    }
    if (by_event) {
      std::this_thread::sleep_for(kSettle);
      event_->check_and_clear();
    }
    try {
      if (store_.update(collect_graph(*node_)) && !by_event) {
        RCLCPP_DEBUG(node_->get_logger(), "graph change found by polling");
      }
    } catch (const std::exception & e) {
      // E.g. the context is shutting down; the loop condition decides.
      RCLCPP_DEBUG(node_->get_logger(), "graph collection failed: %s", e.what());
    }
  }
}

}  // namespace ros2studio_agent
