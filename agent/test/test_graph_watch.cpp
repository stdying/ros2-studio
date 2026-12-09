// GetGraph / WatchGraph against an in-process Agent (task P2-02). Peers live in their own
// rclcpp contexts, i.e. their own DDS participants, as separate processes would. The Agent
// runs with graph events only (no polling, except where noted), so these tests also show
// that events are enough to see every change.

#include <grpcpp/grpcpp.h>
#include <gtest/gtest.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <functional>
#include <memory>
#include <string>
#include <thread>
#include <vector>

#include "rclcpp/rclcpp.hpp"
#include "rclcpp_action/rclcpp_action.hpp"
#include "ros2studio/agent/v1/agent.grpc.pb.h"
#include "ros2studio_agent/agent.hpp"
#include "ros2studio_agent/graph.hpp"
#include "std_msgs/msg/string.hpp"
#include "tf2_msgs/action/lookup_transform.hpp"

namespace v1 = ::ros2studio::agent::v1;
using ros2studio_agent::GraphState;
using namespace std::chrono_literals;
using LookupTransform = tf2_msgs::action::LookupTransform;

namespace
{

/// A node with its own context (DDS participant), like a node of another process.
struct Peer
{
  explicit Peer(const std::string & name, const std::string & ns = "/")
  {
    context = std::make_shared<rclcpp::Context>();
    context->init(0, nullptr);
    node = std::make_shared<rclcpp::Node>(name, ns, rclcpp::NodeOptions().context(context));
  }

  ~Peer()
  {
    action_server.reset();
    action_client.reset();
    publisher.reset();
    subscription.reset();
    node.reset();
    context->shutdown("test done");
  }

  std::shared_ptr<rclcpp::Context> context;
  rclcpp::Node::SharedPtr node;
  rclcpp::Publisher<std_msgs::msg::String>::SharedPtr publisher;
  rclcpp::Subscription<std_msgs::msg::String>::SharedPtr subscription;
  rclcpp_action::Server<LookupTransform>::SharedPtr action_server;
  rclcpp_action::Client<LookupTransform>::SharedPtr action_client;
};

v1::Error error_of(const grpc::Status & status)
{
  v1::Error error;
  EXPECT_TRUE(error.ParseFromString(status.error_details()));
  return error;
}

std::vector<std::string> list(const google::protobuf::RepeatedPtrField<std::string> & items)
{
  return {items.begin(), items.end()};
}

bool contains(const google::protobuf::RepeatedPtrField<std::string> & items, const std::string & s)
{
  return std::find(items.begin(), items.end(), s) != items.end();
}

/// A WatchGraph call applied to a snapshot, as a client keeps its copy of the graph.
struct Watch
{
  grpc::ClientContext context;
  std::unique_ptr<grpc::ClientReader<v1::GraphDelta>> reader;
  GraphState state;
  uint64_t cursor{0};

  /// Reads deltas until `done(state)`; false when the stream ends first.
  bool read_until(const std::function<bool(const GraphState &)> & done)
  {
    v1::GraphDelta delta;
    while (!done(state)) {
      if (!reader->Read(&delta)) {
        return false;
      }
      // Consecutive cursors: nothing between snapshot and deltas, nor between deltas.
      EXPECT_EQ(delta.cursor(), cursor + 1);
      cursor = delta.cursor();
      ros2studio_agent::apply(state, delta);
    }
    return true;
  }
};

}  // namespace

class GraphWatch : public ::testing::Test
{
protected:
  static void SetUpTestSuite() {rclcpp::init(0, nullptr);}
  static void TearDownTestSuite() {rclcpp::shutdown();}

  void TearDown() override
  {
    if (executor) {
      executor->cancel();
      spinner.join();
      executor.reset();
    }
    agent.reset();
  }

  void start(std::vector<rclcpp::Parameter> overrides = {}, int poll_interval_ms = 0)
  {
    overrides.emplace_back("port", 0);
    overrides.emplace_back("graph_poll_interval_ms", poll_interval_ms);
    agent = std::make_unique<ros2studio_agent::Agent>(
      rclcpp::NodeOptions().parameter_overrides(overrides));
    // The executor runs the session expiry timer; the graph does not need it.
    executor = std::make_unique<rclcpp::executors::SingleThreadedExecutor>();
    executor->add_node(agent->node());
    spinner = std::thread([this]() {executor->spin();});
    stub = v1::Agent::NewStub(
      grpc::CreateChannel(
        "127.0.0.1:" + std::to_string(agent->port()), grpc::InsecureChannelCredentials()));
    v1::HelloRequest hello;
    hello.mutable_protocol_version()->set_major(1);
    hello.set_client_id("graph-test");
    v1::Welcome welcome;
    grpc::ClientContext ctx;
    ASSERT_TRUE(stub->Hello(&ctx, hello, &welcome).ok());
    session_id = welcome.session_id();
  }

  grpc::Status get_graph(v1::Graph & graph, const std::string & session)
  {
    v1::GetGraphRequest request;
    request.mutable_header()->set_session_id(session);
    request.mutable_header()->set_correlation_id("test-get-graph");
    grpc::ClientContext ctx;
    ctx.set_deadline(std::chrono::system_clock::now() + 5s);
    return stub->GetGraph(&ctx, request, &graph);
  }

  v1::Graph graph()
  {
    v1::Graph g;
    const auto status = get_graph(g, session_id);
    EXPECT_TRUE(status.ok()) << status.error_message();
    return g;
  }

  /// Polls GetGraph until `done`; the last snapshot.
  v1::Graph graph_when(const std::function<bool(const GraphState &)> & done)
  {
    const auto deadline = std::chrono::steady_clock::now() + 20s;
    v1::Graph g = graph();
    while (!done(ros2studio_agent::from_graph(g)) && std::chrono::steady_clock::now() < deadline) {
      std::this_thread::sleep_for(50ms);
      g = graph();
    }
    return g;
  }

  std::unique_ptr<Watch> watch(uint64_t cursor, const GraphState & state = {})
  {
    auto w = std::make_unique<Watch>();
    w->state = state;
    w->cursor = cursor;
    w->context.set_deadline(std::chrono::system_clock::now() + 60s);
    v1::WatchGraphRequest request;
    request.mutable_header()->set_session_id(session_id);
    request.mutable_header()->set_correlation_id("test-watch-graph");
    request.set_cursor(cursor);
    w->reader = stub->WatchGraph(&w->context, request);
    return w;
  }

  /// Snapshot, then watch from its cursor.
  std::unique_ptr<Watch> sync()
  {
    const auto snapshot = graph();
    return watch(snapshot.cursor(), ros2studio_agent::from_graph(snapshot));
  }

  /// Reads until the watch is at the Agent's current cursor once the graph is quiet; the
  /// watched state must then equal the snapshot.
  void expect_converged(Watch & w)
  {
    const auto deadline = std::chrono::steady_clock::now() + 20s;
    while (std::chrono::steady_clock::now() < deadline) {
      const auto snapshot = graph();
      ASSERT_TRUE(w.read_until([&](const GraphState &) {return w.cursor >= snapshot.cursor();}));
      if (w.cursor == snapshot.cursor()) {
        EXPECT_EQ(w.state, ros2studio_agent::from_graph(snapshot));
        return;
      }
    }
    FAIL() << "the graph did not settle";
  }

  std::unique_ptr<ros2studio_agent::Agent> agent;
  std::unique_ptr<rclcpp::executors::SingleThreadedExecutor> executor;
  std::thread spinner;
  std::unique_ptr<v1::Agent::Stub> stub;
  std::string session_id;
};

/// Tests with peers in other contexts need DDS discovery between participants, which does
/// not work under qemu-user; the arm64 cross build skips them (they run natively on arm64).
class GraphWatchWithPeers : public GraphWatch
{
};

TEST_F(GraphWatch, RequiresASession)
{
  start();
  v1::Graph g;
  const auto status = get_graph(g, "not-a-session");
  EXPECT_EQ(status.error_code(), grpc::StatusCode::UNAVAILABLE);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_UNAVAILABLE);

  session_id = "not-a-session";
  auto w = watch(1);
  v1::GraphDelta delta;
  EXPECT_FALSE(w->reader->Read(&delta));
  const auto finished = w->reader->Finish();
  EXPECT_EQ(finished.error_code(), grpc::StatusCode::UNAVAILABLE);
}

TEST_F(GraphWatchWithPeers, SnapshotDescribesNodesTopicsServicesAndActions)
{
  start();
  Peer server("graph_demo", "/demo");
  server.publisher = server.node->create_publisher<std_msgs::msg::String>(
    "/demo_chatter", rclcpp::QoS(5).reliable().transient_local());
  server.action_server = rclcpp_action::create_server<LookupTransform>(
    server.node, "/demo_lookup",
    [](const auto &, auto) {return rclcpp_action::GoalResponse::REJECT;},
    [](auto) {return rclcpp_action::CancelResponse::REJECT;},
    [](auto) {});
  Peer client("graph_demo_client");
  client.subscription = client.node->create_subscription<std_msgs::msg::String>(
    "/demo_chatter", rclcpp::QoS(5).reliable().transient_local(),
    [](std_msgs::msg::String::ConstSharedPtr) {});
  client.action_client = rclcpp_action::create_client<LookupTransform>(client.node, "/demo_lookup");

  // Endpoints are discovered before their node names (empty until then), so wait for the
  // names, which a later graph event brings.
  const auto g = ros2studio_agent::from_graph(
    graph_when(
      [](const GraphState & s) {
        const auto t = s.topics.find("/demo_chatter");
        const auto a = s.actions.find("/demo_lookup");
        const auto goal = s.services.find("/demo_lookup/_action/send_goal");
        return t != s.topics.end() && t->second.publishers_size() == 1 &&
               t->second.subscribers_size() == 1 &&
               !t->second.publishers(0).node().empty() &&
               !t->second.subscribers(0).node().empty() &&
               a != s.actions.end() && !a->second.servers().empty() &&
               !a->second.clients().empty() && goal != s.services.end() &&
               !goal->second.servers().empty() && !goal->second.clients().empty();
      }));

  EXPECT_EQ(g.nodes.count("/ros2studio_agent"), 1u);
  ASSERT_EQ(g.nodes.count("/demo/graph_demo"), 1u);
  EXPECT_EQ(g.nodes.at("/demo/graph_demo").instances(), 1u);

  const auto & topic = g.topics.at("/demo_chatter");
  EXPECT_EQ(list(topic.types()), (std::vector<std::string>{"std_msgs/msg/String"}));
  ASSERT_EQ(topic.publishers_size(), 1);
  const auto & publisher = topic.publishers(0);
  EXPECT_EQ(publisher.node(), "/demo/graph_demo");
  EXPECT_EQ(publisher.type(), "std_msgs/msg/String");
  EXPECT_EQ(publisher.gid().size(), 16u);
  EXPECT_EQ(publisher.qos().reliability(), v1::Qos::RELIABILITY_RELIABLE);
  EXPECT_EQ(publisher.qos().durability(), v1::Qos::DURABILITY_TRANSIENT_LOCAL);
  ASSERT_EQ(topic.subscribers_size(), 1);
  EXPECT_EQ(topic.subscribers(0).node(), "/graph_demo_client");

  const auto & parameters = g.services.at("/demo/graph_demo/get_parameters");
  EXPECT_EQ(
    list(parameters.types()), (std::vector<std::string>{"rcl_interfaces/srv/GetParameters"}));
  EXPECT_TRUE(contains(parameters.servers(), "/demo/graph_demo"));

  const auto & send_goal = g.services.at("/demo_lookup/_action/send_goal");
  EXPECT_TRUE(contains(send_goal.servers(), "/demo/graph_demo"));
  EXPECT_TRUE(contains(send_goal.clients(), "/graph_demo_client"));

  const auto & action = g.actions.at("/demo_lookup");
  EXPECT_EQ(list(action.types()), (std::vector<std::string>{"tf2_msgs/action/LookupTransform"}));
  EXPECT_EQ(list(action.servers()), (std::vector<std::string>{"/demo/graph_demo"}));
  EXPECT_EQ(list(action.clients()), (std::vector<std::string>{"/graph_demo_client"}));
}

TEST_F(GraphWatchWithPeers, ReportsNodesStartingAndStopping)
{
  start();
  auto w = sync();
  auto talker = std::make_unique<Peer>("watch_talker");
  talker->publisher = talker->node->create_publisher<std_msgs::msg::String>("/watch_chatter", 10);
  ASSERT_TRUE(
    w->read_until(
      [](const GraphState & s) {
        return s.nodes.count("/watch_talker") != 0 && s.topics.count("/watch_chatter") != 0;
      }));
  EXPECT_EQ(
    w->state.topics.at("/watch_chatter").publishers(0).node(), "/watch_talker");

  talker.reset();
  ASSERT_TRUE(
    w->read_until(
      [](const GraphState & s) {
        return s.nodes.count("/watch_talker") == 0 && s.topics.count("/watch_chatter") == 0;
      }));
  expect_converged(*w);
}

TEST_F(GraphWatchWithPeers, ConcurrentStartsAndStopsLoseNothing)
{
  start();
  constexpr int kPeers = 8;
  std::vector<std::unique_ptr<Peer>> peers(kPeers);
  std::vector<std::thread> starters;
  for (int i = 0; i < kPeers; ++i) {
    starters.emplace_back(
      [&peers, i]() {
        std::this_thread::sleep_for(std::chrono::milliseconds(5 * i));
        auto peer = std::make_unique<Peer>("crowd_" + std::to_string(i));
        peer->publisher = peer->node->create_publisher<std_msgs::msg::String>(
          "/crowd_" + std::to_string(i), 10);
        peer->subscription = peer->node->create_subscription<std_msgs::msg::String>(
          "/crowd_all", 10, [](std_msgs::msg::String::ConstSharedPtr) {});
        peers[i] = std::move(peer);
      });
  }
  // The snapshot is taken while the peers start.
  auto w = sync();
  for (auto & t : starters) {
    t.join();
  }
  ASSERT_TRUE(
    w->read_until(
      [&](const GraphState & s) {
        for (int i = 0; i < kPeers; ++i) {
          if (s.nodes.count("/crowd_" + std::to_string(i)) == 0 ||
          s.topics.count("/crowd_" + std::to_string(i)) == 0)
          {
            return false;
          }
        }
        const auto all = s.topics.find("/crowd_all");
        return all != s.topics.end() && all->second.subscribers_size() == kPeers;
      }));
  expect_converged(*w);

  std::vector<std::thread> stoppers;
  for (int i = 0; i < kPeers; ++i) {
    stoppers.emplace_back([&peers, i]() {peers[i].reset();});
  }
  for (auto & t : stoppers) {
    t.join();
  }
  ASSERT_TRUE(
    w->read_until(
      [&](const GraphState & s) {
        for (int i = 0; i < kPeers; ++i) {
          if (s.nodes.count("/crowd_" + std::to_string(i)) != 0) {
            return false;
          }
        }
        return s.topics.count("/crowd_all") == 0;
      }));
  expect_converged(*w);
}

TEST_F(GraphWatchWithPeers, OldCursorAfterHistoryOverflowRequiresAResync)
{
  start({rclcpp::Parameter("graph_history", 2)});
  const auto old = graph();
  std::vector<std::unique_ptr<Peer>> peers;
  for (int i = 0; i < 3; ++i) {
    const auto before = graph().cursor();
    peers.push_back(std::make_unique<Peer>("history_" + std::to_string(i)));
    const auto name = "/history_" + std::to_string(i);
    graph_when([&](const GraphState & s) {return s.nodes.count(name) != 0;});
    ASSERT_GT(graph().cursor(), before);
  }
  ASSERT_GE(graph().cursor(), old.cursor() + 3);

  auto stale = watch(old.cursor());
  v1::GraphDelta delta;
  EXPECT_FALSE(stale->reader->Read(&delta));
  const auto status = stale->reader->Finish();
  EXPECT_EQ(status.error_code(), grpc::StatusCode::ABORTED);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_RESYNC_REQUIRED);

  // A new snapshot works again.
  auto w = sync();
  peers.clear();
  ASSERT_TRUE(
    w->read_until([](const GraphState & s) {return s.nodes.count("/history_0") == 0;}));
}

TEST_F(GraphWatchWithPeers, SameNamedNodesAreReportedAsInstances)
{
  // Also runs the optional polling next to the events.
  start({}, 100);
  Peer first("twin");
  Peer second("twin");
  const auto g = graph_when(
    [](const GraphState & s) {
      const auto twin = s.nodes.find("/twin");
      return twin != s.nodes.end() && twin->second.instances() == 2;
    });
  EXPECT_EQ(ros2studio_agent::from_graph(g).nodes.at("/twin").instances(), 2u);
}

TEST_F(GraphWatch, EndsWhenTheSessionExpires)
{
  start({rclcpp::Parameter("heartbeat_interval_ms", 100)});
  auto w = sync();
  // No heartbeats: the session expires after 300 ms and the watch ends.
  const auto begin = std::chrono::steady_clock::now();
  v1::GraphDelta delta;
  while (w->reader->Read(&delta)) {
  }
  const auto status = w->reader->Finish();
  EXPECT_EQ(status.error_code(), grpc::StatusCode::UNAVAILABLE);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_UNAVAILABLE);
  EXPECT_LT(std::chrono::steady_clock::now() - begin, 5s);
}

TEST_F(GraphWatch, EndsWhenTheAgentShutsDown)
{
  start();
  auto w = sync();
  std::thread stopper([this]() {
      std::this_thread::sleep_for(200ms);
      agent->shutdown();
    });
  v1::GraphDelta delta;
  while (w->reader->Read(&delta)) {
  }
  stopper.join();
  const auto status = w->reader->Finish();
  EXPECT_EQ(status.error_code(), grpc::StatusCode::UNAVAILABLE);
}
