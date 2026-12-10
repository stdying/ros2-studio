// Watches the ROS graph and feeds GraphStore (spec §6.3, §10.1).

#ifndef ROS2STUDIO_AGENT__GRAPH_MONITOR_HPP_
#define ROS2STUDIO_AGENT__GRAPH_MONITOR_HPP_

#include <atomic>
#include <chrono>
#include <thread>

#include "rclcpp/rclcpp.hpp"
#include "ros2studio_agent/graph.hpp"

namespace ros2studio_agent
{

/// Reads the whole graph through `node`'s graph interface. `complete` (if given) is set to
/// false when a per-node query failed, so that the servers and clients of that node are
/// missing (a node that is starting or stopping).
GraphState collect_graph(rclcpp::Node & node, bool * complete = nullptr);

/// A thread that collects the graph whenever rclcpp reports a graph change (the event
/// says only "something changed", so the store diffs snapshots), and additionally every
/// `poll_interval` as a safety net (0: events only). Never uses the node's executor.
/// An incomplete collection is repeated a few times before it is published, so that a node
/// in the middle of starting does not briefly lose its services; a collection that fails
/// (also the first one, in the constructor) is repeated by the thread.
class GraphMonitor
{
public:
  GraphMonitor(
    rclcpp::Node::SharedPtr node, GraphStore & store, std::chrono::milliseconds poll_interval);
  ~GraphMonitor();

  GraphMonitor(const GraphMonitor &) = delete;
  GraphMonitor & operator=(const GraphMonitor &) = delete;

  /// Stops the thread. Idempotent.
  void stop();

private:
  void run();
  /// Collects and stores the graph; false when it failed or came out incomplete while
  /// `attempt` (repetitions so far) is below the limit: to be repeated soon.
  bool collect(bool by_event, int attempt);

  rclcpp::Node::SharedPtr node_;
  GraphStore & store_;
  const std::chrono::milliseconds poll_interval_;
  rclcpp::Event::SharedPtr event_;
  std::atomic<bool> stop_{false};
  /// The constructor's collection failed: the thread collects at once.
  bool collect_first_{false};
  std::thread thread_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__GRAPH_MONITOR_HPP_
