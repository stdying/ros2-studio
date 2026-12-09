// GraphState differences, action inference and the cursor history (no ROS needed).

#include <gtest/gtest.h>

#include <string>
#include <vector>

#include "ros2studio_agent/graph.hpp"

using ros2studio_agent::GraphState;
using ros2studio_agent::GraphStore;
namespace v1 = ::ros2studio::agent::v1;

namespace
{

v1::Node node(const std::string & name, uint32_t instances = 1)
{
  v1::Node n;
  n.set_name(name);
  n.set_instances(instances);
  return n;
}

v1::Endpoint endpoint(const std::string & node_name, const std::string & type, char gid)
{
  v1::Endpoint e;
  e.set_node(node_name);
  e.set_type(type);
  e.set_gid(std::string(16, gid));
  return e;
}

v1::Topic topic(
  const std::string & name, const std::string & type, std::vector<v1::Endpoint> publishers,
  std::vector<v1::Endpoint> subscribers = {})
{
  v1::Topic t;
  t.set_name(name);
  t.add_types(type);
  for (auto & p : publishers) {
    *t.add_publishers() = p;
  }
  for (auto & s : subscribers) {
    *t.add_subscribers() = s;
  }
  return t;
}

GraphState talker_graph()
{
  GraphState s;
  s.nodes["/talker"] = node("/talker");
  s.topics["/chatter"] =
    topic("/chatter", "std_msgs/msg/String", {endpoint("/talker", "std_msgs/msg/String", 1)});
  return s;
}

std::vector<std::string> names(const google::protobuf::RepeatedPtrField<std::string> & list)
{
  return {list.begin(), list.end()};
}

}  // namespace

TEST(GraphNames, AreFullyQualified)
{
  EXPECT_EQ(ros2studio_agent::qualified_name("/", "talker"), "/talker");
  EXPECT_EQ(ros2studio_agent::qualified_name("", "talker"), "/talker");
  EXPECT_EQ(ros2studio_agent::qualified_name("/robot1", "talker"), "/robot1/talker");
}

TEST(GraphDiff, ReportsAddedChangedAndRemovedEntities)
{
  const GraphState empty;
  auto added = ros2studio_agent::diff(empty, talker_graph());
  ASSERT_EQ(added.nodes_changed_size(), 1);
  EXPECT_EQ(added.nodes_changed(0).name(), "/talker");
  ASSERT_EQ(added.topics_changed_size(), 1);
  EXPECT_EQ(added.topics_changed(0).publishers(0).node(), "/talker");

  // A listener appears: the topic is sent whole again, the talker is unchanged.
  auto with_listener = talker_graph();
  with_listener.nodes["/listener"] = node("/listener");
  *with_listener.topics["/chatter"].add_subscribers() =
    endpoint("/listener", "std_msgs/msg/String", 2);
  auto changed = ros2studio_agent::diff(talker_graph(), with_listener);
  ASSERT_EQ(changed.nodes_changed_size(), 1);
  EXPECT_EQ(changed.nodes_changed(0).name(), "/listener");
  ASSERT_EQ(changed.topics_changed_size(), 1);
  EXPECT_EQ(changed.topics_changed(0).publishers_size(), 1);
  EXPECT_EQ(changed.topics_changed(0).subscribers_size(), 1);

  auto removed = ros2studio_agent::diff(with_listener, empty);
  EXPECT_EQ(names(removed.nodes_removed()), (std::vector<std::string>{"/listener", "/talker"}));
  EXPECT_EQ(names(removed.topics_removed()), (std::vector<std::string>{"/chatter"}));
  EXPECT_TRUE(removed.nodes_changed().empty());

  EXPECT_TRUE(ros2studio_agent::is_empty(ros2studio_agent::diff(with_listener, with_listener)));
}

TEST(GraphDiff, SameNamedNodesAreOneEntryWithInstances)
{
  auto twice = talker_graph();
  twice.nodes["/talker"] = node("/talker", 2);
  const auto delta = ros2studio_agent::diff(talker_graph(), twice);
  ASSERT_EQ(delta.nodes_changed_size(), 1);
  EXPECT_EQ(delta.nodes_changed(0).instances(), 2u);
}

TEST(GraphDiff, ApplyingTheDeltaReproducesTheNewState)
{
  GraphState before = talker_graph();
  before.services["/talker/get_parameters"].set_name("/talker/get_parameters");
  GraphState after;
  after.nodes["/listener"] = node("/listener");
  after.topics["/chatter"] =
    topic("/chatter", "std_msgs/msg/String", {}, {endpoint("/listener", "std_msgs/msg/String", 2)});

  GraphState state = before;
  ros2studio_agent::apply(state, ros2studio_agent::diff(before, after));
  EXPECT_EQ(state, after);

  const auto graph = ros2studio_agent::to_graph(after, 42);
  EXPECT_EQ(graph.cursor(), 42u);
  EXPECT_EQ(ros2studio_agent::from_graph(graph), after);
}

TEST(GraphNormalize, MakesEndpointOrderIrrelevant)
{
  GraphState a;
  a.topics["/t"] = topic(
    "/t", "std_msgs/msg/String",
    {endpoint("/b", "std_msgs/msg/String", 2), endpoint("/a", "std_msgs/msg/String", 1)});
  GraphState b;
  b.topics["/t"] = topic(
    "/t", "std_msgs/msg/String",
    {endpoint("/a", "std_msgs/msg/String", 1), endpoint("/b", "std_msgs/msg/String", 2)});
  EXPECT_NE(a, b);
  ros2studio_agent::normalize(a);
  ros2studio_agent::normalize(b);
  EXPECT_EQ(a, b);
  EXPECT_EQ(a.topics["/t"].publishers(0).node(), "/a");
}

TEST(GraphActions, AreInferredFromTheFeedbackTopic)
{
  const std::string feedback = "tf2_msgs/action/LookupTransform_FeedbackMessage";
  GraphState s;
  s.topics["/lookup/_action/feedback"] = topic(
    "/lookup/_action/feedback", feedback, {endpoint("/server", feedback, 1)},
    {endpoint("/client_b", feedback, 2), endpoint("/client_a", feedback, 3),
      endpoint("/client_a", feedback, 4), endpoint("", feedback, 5)});
  s.topics["/lookup/_action/status"] =
    topic("/lookup/_action/status", "action_msgs/msg/GoalStatusArray", {});
  // The endpoint with an empty node is one whose node is not yet discovered.
  // Not an action: the type does not follow the convention.
  s.topics["/odd/_action/feedback"] = topic("/odd/_action/feedback", "std_msgs/msg/String", {});
  ros2studio_agent::infer_actions(s);

  ASSERT_EQ(s.actions.size(), 1u);
  const auto & action = s.actions.at("/lookup");
  EXPECT_EQ(names(action.types()), (std::vector<std::string>{"tf2_msgs/action/LookupTransform"}));
  EXPECT_EQ(names(action.servers()), (std::vector<std::string>{"/server"}));
  EXPECT_EQ(names(action.clients()), (std::vector<std::string>{"/client_a", "/client_b"}));
}

TEST(GraphStore, SnapshotCarriesTheCursorOfItsState)
{
  GraphStore store(10, 1000);
  EXPECT_EQ(store.snapshot().cursor(), 1000u);
  EXPECT_TRUE(store.update(talker_graph()));
  EXPECT_FALSE(store.update(talker_graph()));
  const auto snapshot = store.snapshot();
  EXPECT_EQ(snapshot.cursor(), 1001u);
  EXPECT_EQ(ros2studio_agent::from_graph(snapshot), talker_graph());
}

TEST(GraphStore, DeltasFollowTheCursorWithoutGaps)
{
  GraphStore store(10, 1000);
  const auto start = store.snapshot();
  store.update(talker_graph());
  store.update(GraphState{});

  GraphState state = ros2studio_agent::from_graph(start);
  uint64_t cursor = start.cursor();
  std::vector<uint64_t> cursors;
  for (auto next = store.next(cursor); next.delta; next = store.next(cursor)) {
    EXPECT_FALSE(next.resync);
    cursors.push_back(next.delta->cursor());
    ros2studio_agent::apply(state, *next.delta);
    cursor = next.delta->cursor();
    if (cursor == 1001) {
      EXPECT_EQ(state, talker_graph());
    }
  }
  EXPECT_EQ(cursors, (std::vector<uint64_t>{1001, 1002}));
  EXPECT_EQ(state, GraphState{});
}

TEST(GraphStore, UnknownCursorsRequireAResync)
{
  GraphStore store(2, 1000);
  auto a = talker_graph();
  auto b = a;
  b.nodes["/b"] = node("/b");
  auto c = b;
  c.nodes["/c"] = node("/c");
  store.update(a);  // 1001
  store.update(b);  // 1002
  store.update(c);  // 1003; the history keeps 1002 and 1003
  EXPECT_TRUE(store.next(1000).resync);
  EXPECT_FALSE(store.next(1001).resync);
  EXPECT_EQ(store.next(1001).delta->cursor(), 1002u);
  EXPECT_FALSE(store.next(1003).resync);
  EXPECT_FALSE(store.next(1003).delta);
  // From the future, e.g. another Agent process, and from before this one started.
  EXPECT_TRUE(store.next(1004).resync);
  EXPECT_TRUE(store.next(0).resync);
}

TEST(GraphStore, CallsTheListenerAfterEachChange)
{
  GraphStore store(10, 1);
  int calls = 0;
  store.set_listener(
    [&]() {
      ++calls;
      EXPECT_EQ(store.cursor(), 1u + calls);  // the lock is released
    });
  store.update(talker_graph());
  store.update(talker_graph());
  store.update(GraphState{});
  EXPECT_EQ(calls, 2);
}
