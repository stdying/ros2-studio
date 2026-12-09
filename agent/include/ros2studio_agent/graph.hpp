// The ROS graph as the Agent reports it: state, differences and the cursor history behind
// GetGraph / WatchGraph (spec §6.3, §10.1). Independent of rclcpp; see graph_monitor.hpp
// for where the state comes from.

#ifndef ROS2STUDIO_AGENT__GRAPH_HPP_
#define ROS2STUDIO_AGENT__GRAPH_HPP_

#include <cstddef>
#include <cstdint>
#include <deque>
#include <functional>
#include <map>
#include <mutex>
#include <optional>
#include <string>

#include "ros2studio/agent/v1/graph.pb.h"

namespace ros2studio_agent
{

namespace v1 = ::ros2studio::agent::v1;

/// One observation of the graph, every entity keyed by its name. Entities are normalized
/// (lists sorted) so that equal graphs compare equal.
struct GraphState
{
  std::map<std::string, v1::Node> nodes;
  std::map<std::string, v1::Topic> topics;
  std::map<std::string, v1::Service> services;
  std::map<std::string, v1::Action> actions;

  bool operator==(const GraphState & other) const;
  bool operator!=(const GraphState & other) const {return !(*this == other);}
};

/// "/ns" + "name" -> "/ns/name"; "/" + "name" -> "/name".
std::string qualified_name(const std::string & node_namespace, const std::string & name);

/// Sorts the lists inside every entity (types, endpoints, servers, clients).
void normalize(GraphState & state);

/// Fills `state.actions` from the hidden action topics: an action `/a` of type
/// `pkg/action/T` publishes `/a/_action/feedback` of type `pkg/action/T_FeedbackMessage`;
/// its servers publish that topic and its clients subscribe to it (as `ros2 action list`).
void infer_actions(GraphState & state);

/// Changes from `before` to `after`, without a cursor.
v1::GraphDelta diff(const GraphState & before, const GraphState & after);
bool is_empty(const v1::GraphDelta & delta);
/// Applies a delta as a client does: changed entities replace, removed ones disappear.
void apply(GraphState & state, const v1::GraphDelta & delta);

v1::Graph to_graph(const GraphState & state, uint64_t cursor);
GraphState from_graph(const v1::Graph & graph);

/// The current graph, its cursor and the last `history` deltas. Thread-safe.
///
/// Each change increments the cursor by one. The first cursor is chosen by the caller
/// (the Agent uses its start time in microseconds), so a cursor from an earlier Agent
/// process is older than every cursor of this one and gets RESYNC_REQUIRED.
class GraphStore
{
public:
  GraphStore(std::size_t history, uint64_t first_cursor);

  /// Snapshot and the cursor it corresponds to.
  v1::Graph snapshot() const;
  uint64_t cursor() const;

  /// Records `state`; when it differs from the current one, adds a delta, then calls the
  /// listener (outside the lock). Returns whether anything changed.
  bool update(GraphState state);

  /// What follows `cursor`.
  struct Next
  {
    /// The cursor is unknown (too old, or from another Agent process).
    bool resync{false};
    /// The delta right after `cursor`; empty when `cursor` is the current one.
    std::optional<v1::GraphDelta> delta;
  };
  Next next(uint64_t cursor) const;

  /// Called after every change, on the thread calling update().
  void set_listener(std::function<void()> listener);

private:
  const std::size_t history_;
  mutable std::mutex mutex_;
  GraphState state_;
  uint64_t cursor_;
  /// Deltas with consecutive cursors ending at `cursor_`.
  std::deque<v1::GraphDelta> deltas_;
  std::function<void()> listener_;
};

}  // namespace ros2studio_agent

#endif  // ROS2STUDIO_AGENT__GRAPH_HPP_
