#include "ros2studio_agent/graph_monitor.hpp"

#include <algorithm>
#include <map>
#include <memory>
#include <string>
#include <utility>
#include <vector>

#include "ros2studio_agent/qos.hpp"

namespace ros2studio_agent
{

namespace
{

/// Graph events come in bursts (one per discovered endpoint); one collection after a short
/// pause covers a whole burst.
constexpr std::chrono::milliseconds kSettle{50};
/// Collections of one change that may come out incomplete before the result is used.
constexpr int kMaxIncomplete = 3;
/// Longest pause between two repetitions of a failing collection.
constexpr std::chrono::milliseconds kMaxRetryDelay{1000};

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

GraphState collect_graph(rclcpp::Node & node, bool * complete)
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
      if (complete != nullptr) {
        *complete = false;
      }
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
  // Nodes coming and going while the Agent starts must not stop it: what fails here, the
  // thread repeats.
  collect_first_ = !collect(true, 0);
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

bool GraphMonitor::collect(bool by_event, int attempt)
{
  try {
    bool complete = true;
    auto state = collect_graph(*node_, &complete);
    if (!complete && attempt < kMaxIncomplete) {
      return false;
    }
    if (store_.update(std::move(state)) && !by_event) {
      RCLCPP_DEBUG(node_->get_logger(), "graph change found by polling");
    }
    return true;
  } catch (const std::exception & e) {
    // E.g. the context is shutting down (the loop condition decides), or a node vanished
    // in the middle of a query.
    RCLCPP_DEBUG(node_->get_logger(), "graph collection failed: %s", e.what());
    return false;
  }
}

void GraphMonitor::run()
{
  // Without polling, wake up now and then anyway to notice stop() and shutdown.
  const auto wait = poll_interval_.count() > 0 ? poll_interval_ : std::chrono::milliseconds(1000);
  const auto context = node_->get_node_base_interface()->get_context();
  // Collections of the current change so far that had to be repeated.
  int repeated = collect_first_ ? 1 : 0;
  // Until one collection has succeeded, the store has no graph at all: keep trying (the
  // event that would trigger the next try may be long in coming).
  bool collected = !collect_first_;
  while (!stop_ && context->is_valid()) {
    bool by_event = true;
    if (repeated > 0) {
      const std::chrono::milliseconds pause = kSettle * repeated;
      std::this_thread::sleep_for(std::min(pause, kMaxRetryDelay));
    } else {
      try {
        node_->wait_for_graph_change(event_, wait);
      } catch (const std::exception & e) {
        RCLCPP_ERROR(node_->get_logger(), "graph monitor stopped: %s", e.what());
        return;
      }
      if (stop_) {
        return;
      }
      by_event = event_->check_and_clear();
      if (!by_event && poll_interval_.count() == 0) {
        continue;
      }
      if (by_event) {
        std::this_thread::sleep_for(kSettle);
      }
    }
    if (stop_) {
      return;
    }
    // Events of the change being collected are covered by this collection.
    event_->check_and_clear();
    // Repeated until it succeeds; one that keeps failing waits for the next change, unless
    // there has never been a graph.
    if (collect(by_event, repeated)) {
      repeated = 0;
      collected = true;
    } else if (collected && repeated >= kMaxIncomplete) {
      repeated = 0;
    } else {
      repeated = std::min(repeated + 1, 1000);
    }
  }
}

}  // namespace ros2studio_agent
