// Capability probe of the target Distribution (task P2-01, spec §16.1 "Agent feasibility"):
// the rclcpp APIs later tasks rely on, exercised the way the Agent will use them, with
// CDR bytes in and out and no compiled-in message types on the Agent's side.

#include <gtest/gtest.h>

#include <algorithm>
#include <chrono>
#include <cstdlib>
#include <filesystem>
#include <memory>
#include <string>
#include <vector>

#include "rcl_interfaces/srv/list_parameters.hpp"
#include "rclcpp/rclcpp.hpp"
#include "rclcpp/serialization.hpp"
#include "rclcpp/typesupport_helpers.hpp"
#include "rmw/rmw.h"
#include "rosidl_typesupport_introspection_cpp/identifier.hpp"
#include "rosidl_typesupport_introspection_cpp/message_introspection.hpp"
#include "std_msgs/msg/string.hpp"

using namespace std::chrono_literals;

class Capabilities : public ::testing::Test
{
protected:
  static void SetUpTestSuite() {rclcpp::init(0, nullptr);}
  static void TearDownTestSuite() {rclcpp::shutdown();}

  void SetUp() override
  {
    node = std::make_shared<rclcpp::Node>("capability_probe");
    executor.add_node(node);
  }

  rclcpp::Node::SharedPtr node;
  rclcpp::executors::SingleThreadedExecutor executor;
};

// GenericSubscription + GenericPublisher: serialized messages with MessageInfo, which
// carries the source/receive timestamps and the publication sequence number (§6.4).
TEST_F(Capabilities, GenericPublishAndSubscribeWithMessageInfo)
{
  std::vector<std::string> received;
  rclcpp::MessageInfo info;
  auto sub = node->create_generic_subscription(
    "/probe_chatter", "std_msgs/msg/String", rclcpp::QoS(10),
    [&](std::shared_ptr<const rclcpp::SerializedMessage> msg, const rclcpp::MessageInfo & i) {
      std_msgs::msg::String text;
      rclcpp::Serialization<std_msgs::msg::String>().deserialize_message(msg.get(), &text);
      received.push_back(text.data);
      info = i;
    });
  auto pub = node->create_generic_publisher("/probe_chatter", "std_msgs/msg/String", 10);

  std_msgs::msg::String hello;
  hello.data = "hello";
  rclcpp::SerializedMessage cdr;
  rclcpp::Serialization<std_msgs::msg::String>().serialize_message(&hello, &cdr);
  const auto deadline = std::chrono::steady_clock::now() + 10s;
  while (received.empty() && std::chrono::steady_clock::now() < deadline) {
    pub->publish(cdr);
    executor.spin_some(100ms);
  }
  ASSERT_FALSE(received.empty());
  EXPECT_EQ(received.front(), "hello");
  const auto & rmw_info = info.get_rmw_message_info();
  EXPECT_GT(rmw_info.source_timestamp, 0);
  EXPECT_GT(rmw_info.received_timestamp, 0);
  // 0 when the rmw does not support it (RMW_MESSAGE_INFO_SEQUENCE_NUMBER_UNSUPPORTED).
  RecordProperty("publication_sequence_number",
    std::to_string(rmw_info.publication_sequence_number));
}

// GenericClient: the request is a message in memory, not CDR. The Agent can still stay
// type-agnostic: deserialize the CDR request through the dynamically loaded type support,
// call, and serialize the response back.
TEST_F(Capabilities, GenericServiceCallWithCdrInAndOut)
{
  const std::string type = "rcl_interfaces/srv/ListParameters";
  auto library = rclcpp::get_typesupport_library(type, "rosidl_typesupport_cpp");
  const auto * service_ts =
    rclcpp::get_service_typesupport_handle(type, "rosidl_typesupport_cpp", *library);
  ASSERT_NE(service_ts->request_typesupport, nullptr);
  ASSERT_NE(service_ts->response_typesupport, nullptr);
  const auto * request_introspection = get_message_typesupport_handle(
    service_ts->request_typesupport, rosidl_typesupport_introspection_cpp::typesupport_identifier);
  ASSERT_NE(request_introspection, nullptr);
  const auto * members = static_cast<const rosidl_typesupport_introspection_cpp::MessageMembers *>(
    request_introspection->data);

  // CDR of a request, as the client would send it.
  rcl_interfaces::srv::ListParameters::Request typed_request;
  typed_request.depth = 1;
  rclcpp::SerializedMessage request_cdr;
  rclcpp::Serialization<rcl_interfaces::srv::ListParameters::Request>().serialize_message(
    &typed_request, &request_cdr);

  // CDR -> message memory laid out by the introspection type support.
  std::vector<uint8_t> storage(members->size_of_);
  members->init_function(storage.data(), rosidl_runtime_cpp::MessageInitialization::ALL);
  ASSERT_EQ(
    rmw_deserialize(
      &request_cdr.get_rcl_serialized_message(), service_ts->request_typesupport,
      storage.data()), RMW_RET_OK);

  auto client = node->create_generic_client("/capability_probe/list_parameters", type);
  ASSERT_TRUE(client->wait_for_service(10s));
  auto future = client->async_send_request(storage.data());
  ASSERT_EQ(executor.spin_until_future_complete(future, 10s), rclcpp::FutureReturnCode::SUCCESS);
  members->fini_function(storage.data());

  // Response memory -> CDR, as the Agent would return it.
  const auto response = future.get();
  rclcpp::SerializedMessage response_cdr;
  ASSERT_EQ(
    rmw_serialize(
      response.get(), service_ts->response_typesupport,
      &response_cdr.get_rcl_serialized_message()), RMW_RET_OK);
  rcl_interfaces::srv::ListParameters::Response typed_response;
  rclcpp::Serialization<rcl_interfaces::srv::ListParameters::Response>().deserialize_message(
    &response_cdr, &typed_response);
  const auto & names = typed_response.result.names;
  EXPECT_NE(std::find(names.begin(), names.end(), "use_sim_time"), names.end());
}

// AsyncParametersClient against another node: list, get with descriptors, set.
TEST_F(Capabilities, AsyncParametersClient)
{
  auto target = std::make_shared<rclcpp::Node>("capability_target");
  target->declare_parameter<int64_t>("answer", 41);
  executor.add_node(target);
  auto client = std::make_shared<rclcpp::AsyncParametersClient>(node, "/capability_target");
  ASSERT_TRUE(client->wait_for_service(10s));

  auto listed = client->list_parameters({}, 1);
  ASSERT_EQ(executor.spin_until_future_complete(listed, 10s), rclcpp::FutureReturnCode::SUCCESS);
  const auto names = listed.get().names;
  EXPECT_NE(std::find(names.begin(), names.end(), "answer"), names.end());

  auto described = client->describe_parameters({"answer"});
  ASSERT_EQ(
    executor.spin_until_future_complete(described, 10s), rclcpp::FutureReturnCode::SUCCESS);
  EXPECT_EQ(described.get().at(0).type, rcl_interfaces::msg::ParameterType::PARAMETER_INTEGER);

  auto set = client->set_parameters({rclcpp::Parameter("answer", 42)});
  ASSERT_EQ(executor.spin_until_future_complete(set, 10s), rclcpp::FutureReturnCode::SUCCESS);
  EXPECT_TRUE(set.get().at(0).successful);
  EXPECT_EQ(target->get_parameter("answer").as_int(), 42);
}

// Graph: one coarse "something changed" event, no deltas; the Agent diffs snapshots.
// Endpoint info carries QoS and the type hash (REP-2011).
TEST_F(Capabilities, GraphEventsAndEndpointInfo)
{
  auto event = node->get_graph_event();
  auto other = std::make_shared<rclcpp::Node>("capability_graph_peer");
  auto pub = other->create_publisher<std_msgs::msg::String>(
    "/probe_graph_topic", rclcpp::QoS(5).reliable().transient_local());

  const auto deadline = std::chrono::steady_clock::now() + 10s;
  bool seen = false;
  while (!seen && std::chrono::steady_clock::now() < deadline) {
    node->wait_for_graph_change(event, 500ms);
    if (event->check_and_clear()) {
      const auto topics = node->get_topic_names_and_types();
      seen = topics.count("/probe_graph_topic") != 0;
    }
  }
  ASSERT_TRUE(seen);
  const auto endpoints = node->get_publishers_info_by_topic("/probe_graph_topic");
  ASSERT_EQ(endpoints.size(), 1u);
  EXPECT_EQ(endpoints[0].node_name(), "capability_graph_peer");
  EXPECT_EQ(endpoints[0].topic_type(), "std_msgs/msg/String");
  EXPECT_EQ(
    endpoints[0].qos_profile().durability(), rclcpp::DurabilityPolicy::TransientLocal);
  EXPECT_EQ(endpoints[0].topic_type_hash().version, 1);

  const auto nodes = node->get_node_graph_interface()->get_node_names_and_namespaces();
  EXPECT_FALSE(nodes.empty());
  const auto services = node->get_service_names_and_types_by_node(
    "capability_graph_peer", "/");
  // Type description service (REP-2011), started by default on Jazzy.
  EXPECT_NE(services.count("/capability_graph_peer/get_type_description"), 0u);
}

// Type definitions: rosidl installs the .msg/.srv text next to the package (§6.8).
TEST_F(Capabilities, MessageDefinitionsInTheAmentIndex)
{
  const char * prefixes = std::getenv("AMENT_PREFIX_PATH");
  ASSERT_NE(prefixes, nullptr);
  std::string all(prefixes);
  bool found = false;
  for (std::size_t start = 0; start <= all.size() && !found; ) {
    const auto end = std::min(all.find(':', start), all.size());
    const std::filesystem::path prefix = all.substr(start, end - start);
    found = std::filesystem::exists(prefix / "share/std_msgs/msg/String.msg") &&
      std::filesystem::exists(prefix / "share/rcl_interfaces/srv/ListParameters.srv");
    start = end + 1;
  }
  EXPECT_TRUE(found);
}
