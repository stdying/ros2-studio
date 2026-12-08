// A gRPC test client against an in-process Agent: handshake, heartbeat, version check,
// visibility in the ROS graph, and gRPC staying responsive while the executor is busy.

#include <grpcpp/grpcpp.h>
#include <gtest/gtest.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdlib>
#include <memory>
#include <string>
#include <thread>
#include <vector>

#include "rclcpp/rclcpp.hpp"
#include "rmw/rmw.h"
#include "ros2studio/agent/v1/agent.grpc.pb.h"
#include "ros2studio_agent/agent.hpp"

namespace v1 = ::ros2studio::agent::v1;
using namespace std::chrono_literals;

namespace
{

int64_t wall_time_ns()
{
  return std::chrono::duration_cast<std::chrono::nanoseconds>(
    std::chrono::system_clock::now().time_since_epoch()).count();
}

v1::Error error_of(const grpc::Status & status)
{
  v1::Error error;
  EXPECT_TRUE(error.ParseFromString(status.error_details()));
  return error;
}

}  // namespace

class Handshake : public ::testing::Test
{
protected:
  static void SetUpTestSuite() {rclcpp::init(0, nullptr);}
  static void TearDownTestSuite() {rclcpp::shutdown();}

  void start(std::vector<rclcpp::Parameter> overrides = {})
  {
    overrides.emplace_back("port", 0);
    overrides.emplace_back("robot_id", "test-robot");
    agent = std::make_unique<ros2studio_agent::Agent>(
      rclcpp::NodeOptions().parameter_overrides(overrides));
    auto channel = grpc::CreateChannel(
      "127.0.0.1:" + std::to_string(agent->port()), grpc::InsecureChannelCredentials());
    stub = v1::Agent::NewStub(channel);
  }

  grpc::Status hello(uint32_t major, v1::Welcome & welcome, grpc::ClientContext * ctx = nullptr)
  {
    v1::HelloRequest request;
    request.mutable_header()->set_correlation_id("test-hello");
    request.mutable_protocol_version()->set_major(major);
    request.mutable_protocol_version()->set_minor(3);
    request.set_client_id("test-client");
    grpc::ClientContext own;
    return stub->Hello(ctx != nullptr ? ctx : &own, request, &welcome);
  }

  grpc::Status heartbeat(const std::string & session_id, int64_t send_time, v1::HeartbeatReply & r)
  {
    v1::HeartbeatRequest request;
    request.mutable_header()->set_session_id(session_id);
    request.set_client_send_time_ns(send_time);
    grpc::ClientContext ctx;
    ctx.set_deadline(std::chrono::system_clock::now() + 5s);
    return stub->Heartbeat(&ctx, request, &r);
  }

  std::unique_ptr<ros2studio_agent::Agent> agent;
  std::unique_ptr<v1::Agent::Stub> stub;
};

TEST_F(Handshake, WelcomeDescribesTheAgent)
{
  start();
  v1::Welcome welcome;
  const auto status = hello(1, welcome);
  ASSERT_TRUE(status.ok()) << status.error_message();
  EXPECT_EQ(welcome.session_id().size(), 32u);
  EXPECT_FALSE(welcome.agent_version().empty());
  EXPECT_EQ(welcome.protocol_version().major(), 1u);
  EXPECT_EQ(welcome.protocol_version().minor(), 0u);
  const char * distro = std::getenv("ROS_DISTRO");
  ASSERT_NE(distro, nullptr);
  EXPECT_EQ(welcome.ros_distro(), distro);
  EXPECT_EQ(welcome.rmw(), rmw_get_implementation_identifier());
  EXPECT_EQ(
    welcome.domain_id(),
    agent->node()->get_node_base_interface()->get_context()->get_domain_id());
  EXPECT_EQ(welcome.robot_id(), "test-robot");
  const std::vector<std::string> capabilities(
    welcome.capabilities().begin(), welcome.capabilities().end());
  EXPECT_EQ(capabilities, (std::vector<std::string>{"graph", "subscribe"}));
  EXPECT_EQ(welcome.permissions().access(), v1::ACCESS_READ);
  EXPECT_FALSE(welcome.permissions().record());
  EXPECT_EQ(welcome.heartbeat_interval_ms(), 1000u);
  EXPECT_EQ(welcome.limits().max_subscriptions(), 64u);
  EXPECT_EQ(welcome.limits().max_message_bytes(), 8u << 20);
}

TEST_F(Handshake, RejectsAnotherMajorVersion)
{
  start();
  for (uint32_t major : {0u, 2u}) {
    v1::Welcome welcome;
    grpc::ClientContext ctx;
    const auto status = hello(major, welcome, &ctx);
    EXPECT_EQ(status.error_code(), grpc::StatusCode::FAILED_PRECONDITION);
    EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_FAILED_PRECONDITION);
    const auto & trailers = ctx.GetServerTrailingMetadata();
    const auto it = trailers.find(ros2studio_agent::kProtocolVersionTrailer);
    ASSERT_NE(it, trailers.end());
    EXPECT_EQ(std::string(it->second.data(), it->second.size()), "1.0");
  }
}

TEST_F(Handshake, HeartbeatCarriesTheAgentClocks)
{
  start();
  v1::Welcome welcome;
  ASSERT_TRUE(hello(1, welcome).ok());
  for (int i = 0; i < 3; ++i) {
    const int64_t before = wall_time_ns();
    v1::HeartbeatReply reply;
    const auto status = heartbeat(welcome.session_id(), before, reply);
    const int64_t after = wall_time_ns();
    ASSERT_TRUE(status.ok()) << status.error_message();
    EXPECT_EQ(reply.client_send_time_ns(), before);
    // Same host, same wall clock: the Agent's times fall inside the round trip.
    EXPECT_LE(before, reply.agent_receive_time_ns());
    EXPECT_LE(reply.agent_receive_time_ns(), reply.agent_send_time_ns());
    EXPECT_LE(reply.agent_send_time_ns(), after);
    EXPECT_TRUE(reply.has_agent_ros_time_ns());
    EXPECT_FALSE(reply.use_sim_time());
    EXPECT_GT(reply.agent_steady_time_ns(), 0);
  }
}

TEST_F(Handshake, UnknownSessionIsUnavailable)
{
  start();
  v1::HeartbeatReply reply;
  const auto status = heartbeat("no-such-session", wall_time_ns(), reply);
  EXPECT_EQ(status.error_code(), grpc::StatusCode::UNAVAILABLE);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_UNAVAILABLE);
}

TEST_F(Handshake, SessionExpiresWithoutHeartbeats)
{
  start({rclcpp::Parameter("heartbeat_interval_ms", 100)});
  v1::Welcome welcome;
  ASSERT_TRUE(hello(1, welcome).ok());
  std::this_thread::sleep_for(400ms);  // more than three intervals
  v1::HeartbeatReply reply;
  EXPECT_EQ(
    heartbeat(welcome.session_id(), wall_time_ns(), reply).error_code(),
    grpc::StatusCode::UNAVAILABLE);
}

TEST_F(Handshake, LimitsTheNumberOfSessions)
{
  start({rclcpp::Parameter("max_sessions", 2)});
  v1::Welcome welcome;
  ASSERT_TRUE(hello(1, welcome).ok());
  ASSERT_TRUE(hello(1, welcome).ok());
  const auto status = hello(1, welcome);
  EXPECT_EQ(status.error_code(), grpc::StatusCode::RESOURCE_EXHAUSTED);
  EXPECT_EQ(error_of(status).code(), v1::ERROR_CODE_RESOURCE_EXHAUSTED);
}

TEST_F(Handshake, RefusesToListenOnOtherAddresses)
{
  EXPECT_THROW(
    start({rclcpp::Parameter("listen_address", "0.0.0.0")}), ros2studio_agent::ConfigError);
}

TEST_F(Handshake, NodeIsVisibleInTheRosGraph)
{
  start();
  auto observer = std::make_shared<rclcpp::Node>("handshake_observer");
  const auto deadline = std::chrono::steady_clock::now() + 10s;
  bool found = false;
  while (!found && std::chrono::steady_clock::now() < deadline) {
    const auto names = observer->get_node_names();
    found = std::find(names.begin(), names.end(), "/ros2studio_agent") != names.end();
    if (!found) {
      std::this_thread::sleep_for(100ms);
    }
  }
  EXPECT_TRUE(found);
}

TEST_F(Handshake, GrpcAnswersWhileTheExecutorIsBusy)
{
  start();
  std::atomic<bool> blocking{false};
  auto timer = agent->node()->create_wall_timer(
    1ms, [&blocking]() {
      if (!blocking.exchange(true)) {
        std::this_thread::sleep_for(2s);
      }
    });
  rclcpp::executors::SingleThreadedExecutor executor;
  executor.add_node(agent->node());
  std::thread spinner([&executor]() {executor.spin();});
  while (!blocking) {
    std::this_thread::sleep_for(1ms);
  }

  const auto t0 = std::chrono::steady_clock::now();
  v1::Welcome welcome;
  const auto hello_status = hello(1, welcome);
  v1::HeartbeatReply reply;
  const auto heartbeat_status = heartbeat(welcome.session_id(), wall_time_ns(), reply);
  const auto elapsed = std::chrono::steady_clock::now() - t0;
  EXPECT_TRUE(hello_status.ok());
  EXPECT_TRUE(heartbeat_status.ok());
  EXPECT_LT(elapsed, 1s);

  executor.cancel();
  spinner.join();
}
