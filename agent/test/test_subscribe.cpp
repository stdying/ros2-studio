// Subscribe and GetTypeDefinition against an in-process Agent (task P2-03). The `Subscribe`
// cases publish from a second node of the Agent's own context (one DDS participant, so they
// also run under qemu); the `SubscribeWithPeers` cases publish from their own contexts, i.e.
// over DDS between participants, as other processes would.

#include <grpcpp/grpcpp.h>
#include <gtest/gtest.h>

#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <functional>
#include <memory>
#include <string>
#include <thread>
#include <vector>

#include "rclcpp/rclcpp.hpp"
#include "rclcpp/serialization.hpp"
#include "ros2studio/agent/v1/agent.grpc.pb.h"
#include "ros2studio_agent/agent.hpp"
#include "ros2studio_agent_test_msgs/msg/custom.hpp"
#include "sensor_msgs/msg/laser_scan.hpp"
#include "std_msgs/msg/string.hpp"

namespace v1 = ::ros2studio::agent::v1;
using namespace std::chrono_literals;
using Custom = ros2studio_agent_test_msgs::msg::Custom;
using LaserScan = sensor_msgs::msg::LaserScan;
using String = std_msgs::msg::String;

namespace
{

bool wait_for(const std::function<bool()> & done, std::chrono::milliseconds timeout = 20s)
{
  const auto deadline = std::chrono::steady_clock::now() + timeout;
  while (!done()) {
    if (std::chrono::steady_clock::now() > deadline) {
      return false;
    }
    std::this_thread::sleep_for(10ms);
  }
  return true;
}

template<typename T>
std::string cdr_of(const T & message)
{
  rclcpp::SerializedMessage serialized;
  rclcpp::Serialization<T>().serialize_message(&message, &serialized);
  const auto & raw = serialized.get_rcl_serialized_message();
  return std::string(reinterpret_cast<const char *>(raw.buffer), raw.buffer_length);
}

String text(const std::string & data)
{
  String s;
  s.data = data;
  return s;
}

v1::Error error_of(const grpc::Status & status)
{
  v1::Error error;
  EXPECT_TRUE(error.ParseFromString(status.error_details()));
  return error;
}

/// A node with its own context (DDS participant), like a node of another process.
struct Peer
{
  explicit Peer(const std::string & name)
  {
    context = std::make_shared<rclcpp::Context>();
    context->init(0, nullptr);
    node = std::make_shared<rclcpp::Node>(name, rclcpp::NodeOptions().context(context));
  }
  ~Peer()
  {
    publishers.clear();
    node.reset();
    context->shutdown("test done");
  }

  std::shared_ptr<rclcpp::Context> context;
  rclcpp::Node::SharedPtr node;
  std::vector<rclcpp::PublisherBase::SharedPtr> publishers;
};

/// A Subscribe call and what it delivered so far.
struct Subscription
{
  grpc::ClientContext context;
  std::unique_ptr<grpc::ClientReader<v1::SubscribeEvent>> reader;
  v1::Subscribed subscribed;
  std::vector<v1::RawMessage> messages;
  uint64_t dropped{0};
  uint64_t rate_limited{0};
  uint64_t batches{0};

  /// Reads the first event; false (with `status`) when the call fails instead.
  bool start(grpc::Status & status)
  {
    v1::SubscribeEvent event;
    if (!reader->Read(&event)) {
      status = reader->Finish();
      return false;
    }
    EXPECT_TRUE(event.has_subscribed());
    subscribed = event.subscribed();
    return true;
  }

  /// Reads batches until `done`; false when the stream ends first.
  bool read_until(const std::function<bool()> & done)
  {
    v1::SubscribeEvent event;
    while (!done()) {
      if (!reader->Read(&event)) {
        return false;
      }
      EXPECT_TRUE(event.has_batch());
      const auto & batch = event.batch();
      EXPECT_EQ(batch.subscription_id(), subscribed.subscription_id());
      EXPECT_FALSE(batch.has_transform_applied());
      ++batches;
      dropped += batch.dropped_since_last();
      rate_limited += batch.rate_limited_since_last();
      messages.insert(messages.end(), batch.messages().begin(), batch.messages().end());
    }
    return true;
  }

  bool read(std::size_t count)
  {
    return read_until([&]() {return messages.size() >= count;});
  }

  grpc::Status cancel()
  {
    context.TryCancel();
    v1::SubscribeEvent event;
    while (reader->Read(&event)) {
    }
    return reader->Finish();
  }
};

}  // namespace

class Subscribe : public ::testing::Test
{
protected:
  static void SetUpTestSuite() {rclcpp::init(0, nullptr);}
  static void TearDownTestSuite() {rclcpp::shutdown();}

  void TearDown() override
  {
    publisher_node.reset();
    if (executor) {
      executor->cancel();
      spinner.join();
      executor.reset();
    }
    agent.reset();
  }

  void start(std::vector<rclcpp::Parameter> overrides = {})
  {
    overrides.emplace_back("port", 0);
    agent = std::make_unique<ros2studio_agent::Agent>(
      rclcpp::NodeOptions().parameter_overrides(overrides));
    executor = std::make_unique<rclcpp::executors::SingleThreadedExecutor>();
    executor->add_node(agent->node());
    spinner = std::thread([this]() {executor->spin();});
    // A small, fixed HTTP/2 window, so that a client that does not read stalls the stream.
    grpc::ChannelArguments args;
    args.SetInt(GRPC_ARG_HTTP2_BDP_PROBE, 0);
    args.SetInt(GRPC_ARG_HTTP2_STREAM_LOOKAHEAD_BYTES, 64 * 1024);
    args.SetMaxReceiveMessageSize(16 << 20);
    stub = v1::Agent::NewStub(
      grpc::CreateCustomChannel(
        "127.0.0.1:" + std::to_string(agent->port()), grpc::InsecureChannelCredentials(), args));
    session_id = hello();
    publisher_node = std::make_shared<rclcpp::Node>("subscribe_test_publisher");
  }

  std::string hello(const std::string & previous = {})
  {
    v1::HelloRequest request;
    request.mutable_protocol_version()->set_major(1);
    request.set_client_id("subscribe-test");
    request.set_previous_session_id(previous);
    v1::Welcome welcome;
    grpc::ClientContext ctx;
    EXPECT_TRUE(stub->Hello(&ctx, request, &welcome).ok());
    return welcome.session_id();
  }

  /// Starts a Subscribe call; `configure` adjusts the request.
  std::unique_ptr<Subscription> subscribe(
    const std::string & topic, const std::string & type,
    const std::function<void(v1::SubscribeRequest &)> & configure = {},
    const std::string & session = {})
  {
    v1::SubscribeRequest request;
    request.mutable_header()->set_session_id(session.empty() ? session_id : session);
    request.mutable_header()->set_correlation_id("test-subscribe");
    request.set_topic(topic);
    request.set_type(type);
    if (configure) {
      configure(request);
    }
    auto s = std::make_unique<Subscription>();
    s->context.set_deadline(std::chrono::system_clock::now() + 60s);
    s->reader = stub->Subscribe(&s->context, request);
    return s;
  }

  /// A Subscribe call that must start.
  std::unique_ptr<Subscription> subscribed(
    const std::string & topic, const std::string & type,
    const std::function<void(v1::SubscribeRequest &)> & configure = {},
    const std::string & session = {})
  {
    auto s = subscribe(topic, type, configure, session);
    grpc::Status status;
    EXPECT_TRUE(s->start(status)) << status.error_message();
    return s;
  }

  /// The status of a Subscribe call that must fail.
  grpc::Status refused(
    const std::string & topic, const std::string & type,
    const std::function<void(v1::SubscribeRequest &)> & configure = {})
  {
    auto s = subscribe(topic, type, configure);
    grpc::Status status;
    EXPECT_FALSE(s->start(status));
    return status;
  }

  std::unique_ptr<ros2studio_agent::Agent> agent;
  std::unique_ptr<rclcpp::executors::SingleThreadedExecutor> executor;
  std::thread spinner;
  std::unique_ptr<v1::Agent::Stub> stub;
  std::string session_id;
  rclcpp::Node::SharedPtr publisher_node;
};

class SubscribeWithPeers : public Subscribe
{
protected:
  /// Publishes the serialized message `cdr` (of type T) from `peer` every 50 ms until
  /// `subscription` received one, then returns the first message received. The serialized
  /// bytes go on the wire as they are: serializing the same message twice may give bytes
  /// that differ in the alignment padding, which Fast CDR leaves uninitialized.
  template<typename T>
  v1::RawMessage first_message(
    Peer & peer, const std::string & topic, const std::string & cdr,
    Subscription & subscription)
  {
    rclcpp::SerializedMessage serialized(cdr.size());
    auto & raw = serialized.get_rcl_serialized_message();
    std::memcpy(raw.buffer, cdr.data(), cdr.size());
    raw.buffer_length = cdr.size();
    auto publisher = peer.node->create_publisher<T>(topic, 10);
    peer.publishers.push_back(publisher);
    std::atomic<bool> stop{false};
    std::thread publishing([&]() {
        while (!stop) {
          publisher->publish(serialized);
          std::this_thread::sleep_for(50ms);
        }
      });
    const bool ok = subscription.read(1);
    stop = true;
    publishing.join();
    EXPECT_TRUE(ok);
    return ok ? subscription.messages.front() : v1::RawMessage();
  }
};

// Acceptance: String, LaserScan and a custom message arrive with the publisher's CDR bytes.
TEST_F(SubscribeWithPeers, ForwardsCdrByteForByte)
{
  start();
  Peer peer("byte_publisher");

  String string = text("hello from a peer");
  LaserScan scan;
  scan.header.frame_id = "laser";
  scan.header.stamp.sec = 1234;
  scan.header.stamp.nanosec = 5678;
  scan.angle_min = -1.5f;
  scan.angle_max = 1.5f;
  scan.angle_increment = 0.01f;
  scan.range_max = 30.0f;
  for (int i = 0; i < 300; ++i) {
    scan.ranges.push_back(0.5f + 0.01f * static_cast<float>(i));
  }
  scan.intensities = {1.0f, 2.0f, 3.0f};
  Custom custom;
  custom.header.frame_id = "base";
  custom.mode = Custom::MODE_RUN;
  custom.items.resize(2);
  custom.items[0].id = 7;
  custom.items[0].label = "seven";
  custom.items[0].codes = {1, -2, 3};
  custom.items[1].label = "eight";
  custom.bounded_items.resize(1);
  custom.corners[1].z = 2.5f;
  custom.name = "custom";
  custom.values = {3.25, -1.0};

  struct Case
  {
    std::string topic;
    std::string type;
    std::string cdr;
    std::function<v1::RawMessage(Subscription &, const std::string &)> publish;
  };
  const std::vector<Case> cases = {
    {"/bytes/string", "std_msgs/msg/String", cdr_of(string),
      [&](Subscription & s, const std::string & cdr) {
        return first_message<String>(peer, "/bytes/string", cdr, s);
      }},
    {"/bytes/scan", "sensor_msgs/msg/LaserScan", cdr_of(scan),
      [&](Subscription & s, const std::string & cdr) {
        return first_message<LaserScan>(peer, "/bytes/scan", cdr, s);
      }},
    {"/bytes/custom", "ros2studio_agent_test_msgs/msg/Custom", cdr_of(custom),
      [&](Subscription & s, const std::string & cdr) {
        return first_message<Custom>(peer, "/bytes/custom", cdr, s);
      }},
  };
  for (const auto & c : cases) {
    SCOPED_TRACE(c.type);
    auto subscription = subscribed(c.topic, c.type);
    EXPECT_EQ(subscription->subscribed.type(), c.type);
    // Installed types come with their definition.
    ASSERT_TRUE(subscription->subscribed.has_definition());
    EXPECT_EQ(subscription->subscribed.definition().type(), c.type);
    EXPECT_EQ(subscription->subscribed.definition().encoding(), "ros2msg");

    const auto message = c.publish(*subscription, c.cdr);
    EXPECT_EQ(message.cdr(), c.cdr);
    EXPECT_EQ(message.size(), c.cdr.size());
    EXPECT_FALSE(message.omitted());
    ASSERT_TRUE(message.has_publish_time_ns());
    EXPECT_GT(message.publish_time_ns(), 0);
    EXPECT_GE(message.receive_time_ns(), message.publish_time_ns() - 1000000000);
    // Fast DDS reports publication sequence numbers.
    EXPECT_TRUE(message.has_sequence());
    subscription->cancel();
  }
}

TEST_F(SubscribeWithPeers, ATopicWithSeveralTypesNeedsAChoice)
{
  start();
  Peer a("typed_a");
  Peer b("typed_b");
  a.publishers.push_back(a.node->create_publisher<String>("/mixed", 10));
  b.publishers.push_back(b.node->create_publisher<LaserScan>("/mixed", 10));
  ASSERT_TRUE(
    wait_for(
      [&]() {return agent->node()->get_publishers_info_by_topic("/mixed").size() == 2;}));
  const auto status = refused("/mixed", "");
  EXPECT_EQ(status.error_code(), grpc::StatusCode::FAILED_PRECONDITION);
  auto chosen = subscribed("/mixed", "sensor_msgs/msg/LaserScan");
  EXPECT_EQ(chosen->subscribed.type(), "sensor_msgs/msg/LaserScan");
}

// Acceptance: two clients on one topic make one ROS subscription, released with the last.
TEST_F(Subscribe, ClientsShareOneRosSubscription)
{
  start();
  auto publisher = publisher_node->create_publisher<String>("/shared", 10);
  const std::string other_session = hello();
  auto first = subscribed("/shared", "");
  auto second = subscribed("/shared", "std_msgs/msg/String", {}, other_session);
  EXPECT_EQ(first->subscribed.type(), "std_msgs/msg/String");
  EXPECT_NE(first->subscribed.subscription_id(), second->subscribed.subscription_id());
  EXPECT_EQ(agent->topics().size(), 1u);
  ASSERT_TRUE(wait_for([&]() {return publisher->get_subscription_count() == 1;}));
  EXPECT_EQ(publisher_node->count_subscribers("/shared"), 1u);

  publisher->publish(text("for both"));
  ASSERT_TRUE(first->read(1));
  ASSERT_TRUE(second->read(1));
  EXPECT_EQ(first->messages[0].cdr(), second->messages[0].cdr());

  // One client leaves: the other keeps receiving from the same subscription.
  EXPECT_EQ(first->cancel().error_code(), grpc::StatusCode::CANCELLED);
  ASSERT_TRUE(wait_for([&]() {return agent->topics().size() == 1;}));
  publisher->publish(text("for one"));
  ASSERT_TRUE(second->read(2));
  EXPECT_EQ(publisher->get_subscription_count(), 1u);

  second->cancel();
  ASSERT_TRUE(wait_for([&]() {return agent->topics().size() == 0;}));
  ASSERT_TRUE(wait_for([&]() {return publisher->get_subscription_count() == 0;}));
}

TEST_F(Subscribe, DifferentQosMeansAnotherRosSubscription)
{
  start();
  auto publisher = publisher_node->create_publisher<String>("/two_qos", 10);
  auto adapted = subscribed("/two_qos", "");
  auto best_effort = subscribed(
    "/two_qos", "", [](v1::SubscribeRequest & r) {
      r.mutable_qos()->set_reliability(v1::Qos::RELIABILITY_BEST_EFFORT);
    });
  EXPECT_EQ(agent->topics().size(), 2u);
  EXPECT_EQ(adapted->subscribed.qos().reliability(), v1::Qos::RELIABILITY_RELIABLE);
  EXPECT_EQ(best_effort->subscribed.qos().reliability(), v1::Qos::RELIABILITY_BEST_EFFORT);
}

TEST_F(Subscribe, QosAdaptsToThePublishersAndCanBeOverridden)
{
  start();
  // A latched topic: the subscription is transient local and gets the earlier message.
  rclcpp::QoS latched(1);
  latched.reliable().transient_local();
  auto map = publisher_node->create_publisher<String>("/latched", latched);
  map->publish(text("published before anyone subscribed"));
  auto latched_sub = subscribed("/latched", "");
  EXPECT_EQ(latched_sub->subscribed.qos().reliability(), v1::Qos::RELIABILITY_RELIABLE);
  EXPECT_EQ(latched_sub->subscribed.qos().durability(), v1::Qos::DURABILITY_TRANSIENT_LOCAL);
  EXPECT_EQ(latched_sub->subscribed.qos().history(), v1::Qos::HISTORY_KEEP_LAST);
  EXPECT_EQ(latched_sub->subscribed.qos().depth(), 10u);
  ASSERT_TRUE(latched_sub->read(1));
  EXPECT_EQ(latched_sub->messages[0].cdr(), cdr_of(text("published before anyone subscribed")));

  // Sensor data: best effort.
  auto sensor = publisher_node->create_publisher<String>("/sensor", rclcpp::SensorDataQoS());
  auto sensor_sub = subscribed("/sensor", "");
  EXPECT_EQ(sensor_sub->subscribed.qos().reliability(), v1::Qos::RELIABILITY_BEST_EFFORT);
  EXPECT_EQ(sensor_sub->subscribed.qos().durability(), v1::Qos::DURABILITY_VOLATILE);

  // Fields the client sets replace the adapted ones; the reply shows what is used.
  auto custom = subscribed(
    "/latched", "", [](v1::SubscribeRequest & r) {
      r.mutable_qos()->set_durability(v1::Qos::DURABILITY_VOLATILE);
      r.mutable_qos()->set_depth(3);
      r.mutable_qos()->set_deadline_ns(2000000000);
    });
  EXPECT_EQ(custom->subscribed.qos().reliability(), v1::Qos::RELIABILITY_RELIABLE);
  EXPECT_EQ(custom->subscribed.qos().durability(), v1::Qos::DURABILITY_VOLATILE);
  EXPECT_EQ(custom->subscribed.qos().depth(), 3u);
  EXPECT_EQ(custom->subscribed.qos().deadline_ns(), 2000000000);
}

// Latched data reaches every client: a transient local subscription is not shared, so each
// client gets the publisher's history, also one that comes after another.
TEST_F(Subscribe, LatchedTopicsAreNotShared)
{
  start();
  rclcpp::QoS latched(1);
  latched.reliable().transient_local();
  auto publisher = publisher_node->create_publisher<String>("/static", latched);
  publisher->publish(text("latched"));
  const auto expected = cdr_of(text("latched"));
  auto first = subscribed("/static", "");
  ASSERT_TRUE(first->read(1));
  EXPECT_EQ(first->messages[0].cdr(), expected);
  // Later, from the same session and from another (a client that reconnected).
  auto second = subscribed("/static", "");
  auto third = subscribed("/static", "", {}, hello());
  ASSERT_TRUE(second->read(1));
  ASSERT_TRUE(third->read(1));
  EXPECT_EQ(second->messages[0].cdr(), expected);
  EXPECT_EQ(third->messages[0].cdr(), expected);
  EXPECT_EQ(agent->topics().size(), 3u);

  // New messages reach all of them once.
  publisher->publish(text("update"));
  for (auto * s : {first.get(), second.get(), third.get()}) {
    ASSERT_TRUE(s->read(2));
    EXPECT_EQ(s->messages[1].cdr(), cdr_of(text("update")));
  }
  first->cancel();
  second->cancel();
  third->cancel();
  ASSERT_TRUE(wait_for([&]() {return agent->topics().size() == 0;}));
}

TEST_F(Subscribe, SubscribesBeforeThePublisherExists)
{
  start();
  auto early = subscribed("/later", "std_msgs/msg/String");
  // Compatible with whatever publisher comes.
  EXPECT_EQ(early->subscribed.qos().reliability(), v1::Qos::RELIABILITY_BEST_EFFORT);
  EXPECT_EQ(early->subscribed.qos().durability(), v1::Qos::DURABILITY_VOLATILE);
  rclcpp::QoS latched(1);
  latched.reliable().transient_local();
  auto publisher = publisher_node->create_publisher<String>("/later", latched);
  ASSERT_TRUE(wait_for([&]() {return publisher->get_subscription_count() == 1;}));
  publisher->publish(text("now"));
  ASSERT_TRUE(early->read(1));
  EXPECT_EQ(early->messages[0].cdr(), cdr_of(text("now")));
}

TEST_F(Subscribe, RateIsLimitedPerClient)
{
  start();
  auto publisher = publisher_node->create_publisher<String>("/fast", 1000);
  auto limited = subscribed("/fast", "", [](v1::SubscribeRequest & r) {r.set_max_rate_hz(10.0);});
  auto full = subscribed("/fast", "");
  ASSERT_TRUE(wait_for([&]() {return publisher->get_subscription_count() == 1;}));
  // 100 Hz for 2 s, then, after a pause, one message that the limit lets through.
  constexpr int kPublished = 200;
  for (int i = 0; i < kPublished; ++i) {
    publisher->publish(text("tick " + std::to_string(i)));
    std::this_thread::sleep_for(10ms);
  }
  std::this_thread::sleep_for(300ms);
  publisher->publish(text("last"));
  const auto last = cdr_of(text("last"));
  ASSERT_TRUE(full->read(kPublished + 1));
  EXPECT_EQ(full->rate_limited, 0u);
  ASSERT_TRUE(
    limited->read_until(
      [&]() {return !limited->messages.empty() && limited->messages.back().cdr() == last;}));
  // About 10 Hz over the 2 s and more it took; what was skipped is reported.
  EXPECT_GE(limited->messages.size(), 15u);
  EXPECT_LE(limited->messages.size(), 35u);
  EXPECT_EQ(limited->messages.size() + limited->rate_limited, kPublished + 1u);
  EXPECT_EQ(limited->dropped, 0u);
}

TEST_F(Subscribe, TheAgentLimitsApplyToEveryClient)
{
  start({rclcpp::Parameter("max_rate_hz", 5.0), rclcpp::Parameter("max_message_bytes", 1000)});
  auto publisher = publisher_node->create_publisher<String>("/capped", 1000);
  auto s = subscribed(
    "/capped", "", [](v1::SubscribeRequest & r) {
      r.set_max_rate_hz(100.0);
      r.set_max_message_bytes(1 << 20);
    });
  ASSERT_TRUE(wait_for([&]() {return publisher->get_subscription_count() == 1;}));
  for (int i = 0; i < 100; ++i) {
    publisher->publish(text(std::string(2000, 'x')));
    std::this_thread::sleep_for(10ms);
  }
  std::this_thread::sleep_for(600ms);
  const auto last = text(std::string(3000, 'y'));
  publisher->publish(last);
  ASSERT_TRUE(
    s->read_until(
      [&]() {return !s->messages.empty() && s->messages.back().size() == cdr_of(last).size();}));
  // 5 Hz over about 1 s; all larger than the Agent's 1000 bytes.
  EXPECT_LE(s->messages.size(), 12u);
  EXPECT_EQ(s->messages.size() + s->rate_limited, 101u);
  for (const auto & m : s->messages) {
    EXPECT_TRUE(m.omitted());
  }
}

// Acceptance: messages above max_message_bytes are sent as metadata only.
TEST_F(Subscribe, LargerMessagesAreMetadataOnly)
{
  start();
  auto publisher = publisher_node->create_publisher<String>("/sizes", 10);
  auto s = subscribed("/sizes", "", [](v1::SubscribeRequest & r) {r.set_max_message_bytes(64);});
  ASSERT_TRUE(wait_for([&]() {return publisher->get_subscription_count() == 1;}));
  const auto small = text("small");
  const auto large = text(std::string(1000, 'L'));
  publisher->publish(small);
  publisher->publish(large);
  ASSERT_TRUE(s->read(2));
  EXPECT_FALSE(s->messages[0].omitted());
  EXPECT_EQ(s->messages[0].cdr(), cdr_of(small));
  EXPECT_TRUE(s->messages[1].omitted());
  EXPECT_TRUE(s->messages[1].cdr().empty());
  EXPECT_EQ(s->messages[1].size(), cdr_of(large).size());
  EXPECT_TRUE(s->messages[1].has_publish_time_ns());
  EXPECT_GT(s->messages[1].receive_time_ns(), 0);
}

// Acceptance: a client that does not keep up loses the oldest messages, and is told so.
TEST_F(Subscribe, ASlowClientLosesTheOldestMessages)
{
  start({rclcpp::Parameter("send_queue_messages", 4)});
  auto publisher = publisher_node->create_publisher<String>("/flood", 1000);
  auto s = subscribed("/flood", "");
  ASSERT_TRUE(wait_for([&]() {return publisher->get_subscription_count() == 1;}));
  // 50 MB while the client reads nothing; its HTTP/2 window is 64 KiB.
  constexpr int kPublished = 200;
  const std::string payload(256 * 1024, 'p');
  for (int i = 0; i < kPublished; ++i) {
    publisher->publish(text(std::to_string(i) + ":" + payload));
    std::this_thread::sleep_for(2ms);
  }
  const auto last = cdr_of(text(std::to_string(kPublished - 1) + ":" + payload));
  ASSERT_TRUE(s->read_until([&]() {
      return !s->messages.empty() && s->messages.back().cdr() == last;
    }));
  EXPECT_GT(s->dropped, 0u);
  EXPECT_LT(s->messages.size(), static_cast<std::size_t>(kPublished));
  // What arrives is in order, the newest last.
  int previous = -1;
  for (const auto & m : s->messages) {
    // CDR of a string: 4-byte encapsulation, 4-byte length, then the text.
    const int index = std::stoi(m.cdr().substr(8, m.cdr().find(':') - 8));
    EXPECT_GT(index, previous);
    previous = index;
  }
}

TEST_F(Subscribe, SessionEndReleasesItsSubscriptions)
{
  start({rclcpp::Parameter("heartbeat_interval_ms", 100)});
  auto publisher = publisher_node->create_publisher<String>("/expiring", 10);
  auto s = subscribed("/expiring", "");
  EXPECT_EQ(agent->topics().size(), 1u);
  // No heartbeats: the session expires after three intervals and its streams end.
  v1::SubscribeEvent event;
  while (s->reader->Read(&event)) {
  }
  const auto status = s->reader->Finish();
  EXPECT_EQ(status.error_code(), grpc::StatusCode::UNAVAILABLE);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_UNAVAILABLE);
  ASSERT_TRUE(wait_for([&]() {return agent->topics().size() == 0;}));
}

// A client that reconnects names its previous session: its streams end at once, without
// waiting for the session to expire.
TEST_F(Subscribe, AReplacedSessionEndsItsStreamsAtOnce)
{
  start({rclcpp::Parameter("heartbeat_interval_ms", 60000)});
  auto publisher = publisher_node->create_publisher<String>("/replaced", 10);
  auto old = subscribed("/replaced", "");
  EXPECT_EQ(agent->topics().size(), 1u);
  const auto started = std::chrono::steady_clock::now();
  session_id = hello(session_id);
  v1::SubscribeEvent event;
  while (old->reader->Read(&event)) {
  }
  EXPECT_EQ(old->reader->Finish().error_code(), grpc::StatusCode::UNAVAILABLE);
  EXPECT_LT(std::chrono::steady_clock::now() - started, 5s);
  ASSERT_TRUE(wait_for([&]() {return agent->topics().size() == 0;}));
  // The new session works.
  auto fresh = subscribed("/replaced", "");
  EXPECT_EQ(agent->topics().size(), 1u);
}

TEST_F(Subscribe, SubscriptionsPerSessionAreLimited)
{
  start({rclcpp::Parameter("max_subscriptions", 1)});
  auto publisher = publisher_node->create_publisher<String>("/limited", 10);
  auto first = subscribed("/limited", "");
  const auto status = refused("/limited", "");
  EXPECT_EQ(status.error_code(), grpc::StatusCode::RESOURCE_EXHAUSTED);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_RESOURCE_EXHAUSTED);
  // Another session has its own allowance.
  auto other = subscribed("/limited", "", {}, hello());
  first->cancel();
  std::unique_ptr<Subscription> again;
  ASSERT_TRUE(
    wait_for(
      [&]() {
        again = subscribe("/limited", "");
        grpc::Status status;
        return again->start(status);
      }));
}

TEST_F(Subscribe, RefusesWhatItCannotSubscribe)
{
  start();
  auto publisher = publisher_node->create_publisher<String>("/exists", 10);
  struct Case
  {
    std::string topic;
    std::string type;
    std::function<void(v1::SubscribeRequest &)> configure;
    grpc::StatusCode code;
    v1::ErrorCode error;
  };
  const std::vector<Case> cases = {
    {"relative", "std_msgs/msg/String", {}, grpc::StatusCode::INVALID_ARGUMENT,
      v1::ERROR_CODE_INVALID_ARGUMENT},
    {"/bad name!", "std_msgs/msg/String", {}, grpc::StatusCode::INVALID_ARGUMENT,
      v1::ERROR_CODE_INVALID_ARGUMENT},
    {"/exists", "not a type", {}, grpc::StatusCode::INVALID_ARGUMENT,
      v1::ERROR_CODE_INVALID_ARGUMENT},
    {"/nowhere", "", {}, grpc::StatusCode::NOT_FOUND, v1::ERROR_CODE_NOT_FOUND},
    {"/exists", "no_such_package/msg/Thing", {}, grpc::StatusCode::NOT_FOUND,
      v1::ERROR_CODE_NOT_FOUND},
    {"/exists", "std_msgs/msg/NoSuchType", {}, grpc::StatusCode::NOT_FOUND,
      v1::ERROR_CODE_NOT_FOUND},
    {"/exists", "", [](v1::SubscribeRequest & r) {
        r.mutable_qos()->set_history(v1::Qos::HISTORY_KEEP_ALL);
      }, grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT},
    {"/exists", "", [](v1::SubscribeRequest & r) {r.mutable_qos()->set_depth(100000);},
      grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT},
    {"/exists", "", [](v1::SubscribeRequest & r) {r.set_max_rate_hz(-1.0);},
      grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT},
    {"/exists", "", [](v1::SubscribeRequest & r) {r.set_max_rate_hz(1e-12);},
      grpc::StatusCode::INVALID_ARGUMENT, v1::ERROR_CODE_INVALID_ARGUMENT},
    {"/exists", "", [](v1::SubscribeRequest & r) {r.mutable_transform()->set_name("voxel");},
      grpc::StatusCode::UNIMPLEMENTED, v1::ERROR_CODE_UNIMPLEMENTED},
    {"/exists", "", [](v1::SubscribeRequest & r) {
        r.mutable_header()->set_session_id("unknown");
      }, grpc::StatusCode::UNAVAILABLE, v1::ERROR_CODE_UNAVAILABLE},
  };
  for (const auto & c : cases) {
    SCOPED_TRACE(c.topic + " " + c.type);
    const auto status = refused(c.topic, c.type, c.configure);
    EXPECT_EQ(status.error_code(), c.code) << status.error_message();
    EXPECT_EQ(error_of(status).code(), c.error);
  }
  EXPECT_EQ(agent->topics().size(), 0u);
}

TEST_F(Subscribe, GetTypeDefinition)
{
  start();
  const auto get = [&](const std::string & type, v1::TypeDefinition & definition,
    const std::string & session) {
      v1::GetTypeDefinitionRequest request;
      request.mutable_header()->set_session_id(session);
      request.set_type(type);
      grpc::ClientContext ctx;
      ctx.set_deadline(std::chrono::system_clock::now() + 5s);
      return stub->GetTypeDefinition(&ctx, request, &definition);
    };
  v1::TypeDefinition definition;
  auto status = get("ros2studio_agent_test_msgs/msg/Custom", definition, session_id);
  ASSERT_TRUE(status.ok()) << status.error_message();
  EXPECT_EQ(definition.type(), "ros2studio_agent_test_msgs/msg/Custom");
  EXPECT_EQ(definition.encoding(), "ros2msg");
  EXPECT_NE(definition.text().find("MSG: ros2studio_agent_test_msgs/Item\n"), std::string::npos);

  status = get("std_msgs/msg/NoSuchType", definition, session_id);
  EXPECT_EQ(status.error_code(), grpc::StatusCode::NOT_FOUND);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_NOT_FOUND);
  status = get("../../etc/passwd", definition, session_id);
  EXPECT_EQ(status.error_code(), grpc::StatusCode::INVALID_ARGUMENT);
  status = get("std_msgs/msg/String", definition, "unknown");
  EXPECT_EQ(status.error_code(), grpc::StatusCode::UNAVAILABLE);
}
