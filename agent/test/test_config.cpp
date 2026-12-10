#include <gtest/gtest.h>

#include <limits>
#include <memory>
#include <string>
#include <vector>

#include "rclcpp/rclcpp.hpp"
#include "ros2studio_agent/config.hpp"
#include "ros2studio_agent/send_queue.hpp"

using ros2studio_agent::AgentConfig;
using ros2studio_agent::ConfigError;

TEST(Config, RecognizesLoopbackAddresses)
{
  using ros2studio_agent::is_loopback;
  EXPECT_TRUE(is_loopback("127.0.0.1"));
  EXPECT_TRUE(is_loopback("127.1.2.3"));
  EXPECT_TRUE(is_loopback("::1"));
  EXPECT_TRUE(is_loopback("localhost"));
  EXPECT_FALSE(is_loopback("0.0.0.0"));
  EXPECT_FALSE(is_loopback("::"));
  EXPECT_FALSE(is_loopback("192.168.1.10"));
  EXPECT_FALSE(is_loopback("robot.local"));
  EXPECT_FALSE(is_loopback(""));
}

TEST(Config, DefaultsAreValid)
{
  EXPECT_TRUE(ros2studio_agent::validate(AgentConfig{}).empty());
}

TEST(Config, RefusesNonLoopbackWithoutTls)
{
  AgentConfig c;
  c.listen_address = "0.0.0.0";
  const auto problems = ros2studio_agent::validate(c);
  ASSERT_EQ(problems.size(), 1u);
  EXPECT_NE(problems[0].find("TLS"), std::string::npos);
}

TEST(Config, RejectsUnusableLimits)
{
  AgentConfig c;
  c.heartbeat_interval_ms = 10;
  c.max_sessions = 0;
  c.send_queue_messages = 0;
  c.max_rate_hz = -1.0;
  c.max_receive_message_bytes = 100;
  c.graph_history = 0;
  c.graph_poll_interval_ms = 50;
  EXPECT_EQ(ros2studio_agent::validate(c).size(), 7u);
}

TEST(Config, SendQueueHoldsTheLargestMessage)
{
  AgentConfig c;
  c.max_message_bytes = 1000;
  c.send_queue_bytes = 1000 + ros2studio_agent::SendQueue::kOverheadBytes - 1;
  EXPECT_EQ(ros2studio_agent::validate(c).size(), 1u);
  c.send_queue_bytes = 1000 + ros2studio_agent::SendQueue::kOverheadBytes;
  EXPECT_TRUE(ros2studio_agent::validate(c).empty());
  // Every message has a bound: clients size their receive limit by it.
  c.max_message_bytes = 0;
  EXPECT_EQ(ros2studio_agent::validate(c).size(), 1u);
}

TEST(Config, RateLimitsAreZeroOrUsable)
{
  AgentConfig c;
  c.max_rate_hz = std::numeric_limits<double>::infinity();
  EXPECT_EQ(ros2studio_agent::validate(c).size(), 1u);
  // Tiny rates would overflow the rate limiter's time arithmetic.
  c.max_rate_hz = 1e-12;
  EXPECT_EQ(ros2studio_agent::validate(c).size(), 1u);
  c.max_rate_hz = 0.0;
  c.max_publish_rate_hz = ros2studio_agent::kMinRateHz / 2;
  EXPECT_EQ(ros2studio_agent::validate(c).size(), 1u);
  c.max_rate_hz = ros2studio_agent::kMinRateHz;
  c.max_publish_rate_hz = 0.0;
  EXPECT_TRUE(ros2studio_agent::validate(c).empty());
}

TEST(Config, FormatsEndpoints)
{
  EXPECT_EQ(ros2studio_agent::listen_endpoint("127.0.0.1", 50151), "127.0.0.1:50151");
  EXPECT_EQ(ros2studio_agent::listen_endpoint("::1", 7), "[::1]:7");
}

class ConfigFromParameters : public ::testing::Test
{
protected:
  static void SetUpTestSuite() {rclcpp::init(0, nullptr);}
  static void TearDownTestSuite() {rclcpp::shutdown();}

  static AgentConfig read(const std::vector<rclcpp::Parameter> & overrides)
  {
    auto node = std::make_shared<rclcpp::Node>(
      "config_test", rclcpp::NodeOptions().parameter_overrides(overrides));
    return ros2studio_agent::declare_config(*node);
  }
};

TEST_F(ConfigFromParameters, ReadsDefaultsAndOverrides)
{
  const auto defaults = read({});
  EXPECT_EQ(defaults.listen_address, "127.0.0.1");
  EXPECT_EQ(defaults.port, 50151);

  const auto c = read(
    {rclcpp::Parameter("port", 0), rclcpp::Parameter("robot_id", "r1"),
      rclcpp::Parameter("max_message_bytes", 1024), rclcpp::Parameter("max_rate_hz", 5.0),
      rclcpp::Parameter("graph_history", 3), rclcpp::Parameter("graph_poll_interval_ms", 500)});
  EXPECT_EQ(c.port, 0);
  EXPECT_EQ(c.graph_history, 3u);
  EXPECT_EQ(c.graph_poll_interval_ms, 500u);
  EXPECT_EQ(c.robot_id, "r1");
  EXPECT_EQ(c.max_message_bytes, 1024u);
  EXPECT_DOUBLE_EQ(c.max_rate_hz, 5.0);
}

TEST_F(ConfigFromParameters, RejectsOutOfRangeAndInvalidValues)
{
  EXPECT_THROW(read({rclcpp::Parameter("port", 70000)}), ConfigError);
  EXPECT_THROW(read({rclcpp::Parameter("max_sessions", -1)}), ConfigError);
  EXPECT_THROW(read({rclcpp::Parameter("listen_address", "0.0.0.0")}), ConfigError);
}
