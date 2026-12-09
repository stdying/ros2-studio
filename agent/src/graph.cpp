#include "ros2studio_agent/graph.hpp"

#include <google/protobuf/util/message_differencer.h>

#include <algorithm>
#include <string>
#include <tuple>
#include <utility>
#include <vector>

namespace ros2studio_agent
{

namespace
{

using google::protobuf::util::MessageDifferencer;

constexpr const char * kFeedbackSuffix = "/_action/feedback";
constexpr const char * kFeedbackTypeSuffix = "_FeedbackMessage";

bool ends_with(const std::string & text, const std::string & suffix)
{
  return text.size() >= suffix.size() &&
         text.compare(text.size() - suffix.size(), suffix.size(), suffix) == 0;
}

template<typename Field>
void sort_unique(Field * field)
{
  std::sort(field->begin(), field->end());
  field->erase(std::unique(field->begin(), field->end()), field->end());
}

void sort_endpoints(google::protobuf::RepeatedPtrField<v1::Endpoint> * endpoints)
{
  std::sort(
    endpoints->begin(), endpoints->end(), [](const v1::Endpoint & a, const v1::Endpoint & b) {
      return std::tie(a.node(), a.gid(), a.type()) < std::tie(b.node(), b.gid(), b.type());
    });
}

template<typename Entity>
bool same(const std::map<std::string, Entity> & a, const std::map<std::string, Entity> & b)
{
  return a.size() == b.size() && std::equal(
    a.begin(), a.end(), b.begin(), [](const auto & x, const auto & y) {
      return x.first == y.first && MessageDifferencer::Equals(x.second, y.second);
    });
}

/// Appends changed entities to `changed` and the names of removed ones to `removed`.
template<typename Entity>
void diff_map(
  const std::map<std::string, Entity> & before, const std::map<std::string, Entity> & after,
  google::protobuf::RepeatedPtrField<Entity> * changed,
  google::protobuf::RepeatedPtrField<std::string> * removed)
{
  for (const auto & [name, entity] : after) {
    const auto old = before.find(name);
    if (old == before.end() || !MessageDifferencer::Equals(old->second, entity)) {
      *changed->Add() = entity;
    }
  }
  for (const auto & [name, entity] : before) {
    if (after.count(name) == 0) {
      removed->Add(std::string(name));
    }
  }
}

template<typename Entity>
void apply_map(
  std::map<std::string, Entity> & state, const google::protobuf::RepeatedPtrField<Entity> & changed,
  const google::protobuf::RepeatedPtrField<std::string> & removed)
{
  for (const auto & name : removed) {
    state.erase(name);
  }
  for (const auto & entity : changed) {
    state[entity.name()] = entity;
  }
}

template<typename Entity>
void fill(
  const google::protobuf::RepeatedPtrField<Entity> & entities, std::map<std::string, Entity> & map)
{
  for (const auto & entity : entities) {
    map[entity.name()] = entity;
  }
}

template<typename Entity>
void copy_to(
  const std::map<std::string, Entity> & map, google::protobuf::RepeatedPtrField<Entity> * entities)
{
  for (const auto & [name, entity] : map) {
    *entities->Add() = entity;
  }
}

}  // namespace

bool GraphState::operator==(const GraphState & other) const
{
  return same(nodes, other.nodes) && same(topics, other.topics) &&
         same(services, other.services) && same(actions, other.actions);
}

std::string qualified_name(const std::string & node_namespace, const std::string & name)
{
  if (node_namespace.empty() || node_namespace == "/") {
    return "/" + name;
  }
  return node_namespace + "/" + name;
}

void normalize(GraphState & state)
{
  for (auto & [name, topic] : state.topics) {
    sort_unique(topic.mutable_types());
    sort_endpoints(topic.mutable_publishers());
    sort_endpoints(topic.mutable_subscribers());
  }
  for (auto & [name, service] : state.services) {
    sort_unique(service.mutable_types());
    sort_unique(service.mutable_servers());
    sort_unique(service.mutable_clients());
  }
  for (auto & [name, action] : state.actions) {
    sort_unique(action.mutable_types());
    sort_unique(action.mutable_servers());
    sort_unique(action.mutable_clients());
  }
}

void infer_actions(GraphState & state)
{
  state.actions.clear();
  const std::string suffix = kFeedbackSuffix;
  const std::string type_suffix = kFeedbackTypeSuffix;
  for (const auto & [topic_name, topic] : state.topics) {
    if (!ends_with(topic_name, suffix) || topic_name.size() == suffix.size()) {
      continue;
    }
    v1::Action action;
    action.set_name(topic_name.substr(0, topic_name.size() - suffix.size()));
    for (const auto & type : topic.types()) {
      if (ends_with(type, type_suffix)) {
        action.add_types(type.substr(0, type.size() - type_suffix.size()));
      }
    }
    if (action.types().empty()) {
      continue;
    }
    for (const auto & publisher : topic.publishers()) {
      if (!publisher.node().empty()) {
        action.add_servers(publisher.node());
      }
    }
    for (const auto & subscriber : topic.subscribers()) {
      if (!subscriber.node().empty()) {
        action.add_clients(subscriber.node());
      }
    }
    sort_unique(action.mutable_types());
    sort_unique(action.mutable_servers());
    sort_unique(action.mutable_clients());
    state.actions[action.name()] = std::move(action);
  }
}

v1::GraphDelta diff(const GraphState & before, const GraphState & after)
{
  v1::GraphDelta delta;
  diff_map(before.nodes, after.nodes, delta.mutable_nodes_changed(), delta.mutable_nodes_removed());
  diff_map(
    before.topics, after.topics, delta.mutable_topics_changed(), delta.mutable_topics_removed());
  diff_map(
    before.services, after.services, delta.mutable_services_changed(),
    delta.mutable_services_removed());
  diff_map(
    before.actions, after.actions, delta.mutable_actions_changed(),
    delta.mutable_actions_removed());
  return delta;
}

bool is_empty(const v1::GraphDelta & d)
{
  return d.nodes_changed().empty() && d.nodes_removed().empty() && d.topics_changed().empty() &&
         d.topics_removed().empty() && d.services_changed().empty() &&
         d.services_removed().empty() && d.actions_changed().empty() &&
         d.actions_removed().empty();
}

void apply(GraphState & state, const v1::GraphDelta & d)
{
  apply_map(state.nodes, d.nodes_changed(), d.nodes_removed());
  apply_map(state.topics, d.topics_changed(), d.topics_removed());
  apply_map(state.services, d.services_changed(), d.services_removed());
  apply_map(state.actions, d.actions_changed(), d.actions_removed());
}

v1::Graph to_graph(const GraphState & state, uint64_t cursor)
{
  v1::Graph graph;
  graph.set_cursor(cursor);
  copy_to(state.nodes, graph.mutable_nodes());
  copy_to(state.topics, graph.mutable_topics());
  copy_to(state.services, graph.mutable_services());
  copy_to(state.actions, graph.mutable_actions());
  return graph;
}

GraphState from_graph(const v1::Graph & graph)
{
  GraphState state;
  fill(graph.nodes(), state.nodes);
  fill(graph.topics(), state.topics);
  fill(graph.services(), state.services);
  fill(graph.actions(), state.actions);
  return state;
}

GraphStore::GraphStore(std::size_t history, uint64_t first_cursor)
: history_(std::max<std::size_t>(history, 1)), cursor_(first_cursor)
{
}

v1::Graph GraphStore::snapshot() const
{
  std::lock_guard<std::mutex> lock(mutex_);
  return to_graph(state_, cursor_);
}

uint64_t GraphStore::cursor() const
{
  std::lock_guard<std::mutex> lock(mutex_);
  return cursor_;
}

bool GraphStore::update(GraphState state)
{
  std::function<void()> listener;
  {
    std::lock_guard<std::mutex> lock(mutex_);
    auto delta = diff(state_, state);
    if (is_empty(delta)) {
      return false;
    }
    delta.set_cursor(++cursor_);
    deltas_.push_back(std::move(delta));
    while (deltas_.size() > history_) {
      deltas_.pop_front();
    }
    state_ = std::move(state);
    listener = listener_;
  }
  if (listener) {
    listener();
  }
  return true;
}

GraphStore::Next GraphStore::next(uint64_t cursor) const
{
  std::lock_guard<std::mutex> lock(mutex_);
  Next next;
  if (cursor == cursor_) {
    return next;
  }
  // Deltas hold cursors (cursor_ - size, cursor_]; a client at cursor c needs c + 1.
  const uint64_t oldest = cursor_ - deltas_.size();
  if (cursor > cursor_ || cursor < oldest) {
    next.resync = true;
    return next;
  }
  next.delta = deltas_[static_cast<std::size_t>(cursor - oldest)];
  return next;
}

void GraphStore::set_listener(std::function<void()> listener)
{
  std::lock_guard<std::mutex> lock(mutex_);
  listener_ = std::move(listener);
}

}  // namespace ros2studio_agent
