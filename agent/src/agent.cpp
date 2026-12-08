#include "ros2studio_agent/agent.hpp"

#include <unistd.h>

#include <chrono>
#include <cstdlib>
#include <memory>
#include <string>

#include "rmw/rmw.h"

namespace ros2studio_agent
{

namespace
{

std::string host_name()
{
  char name[256] = {};
  if (gethostname(name, sizeof(name) - 1) != 0) {
    return {};
  }
  return name;
}

/// ROS_DISTRO of the running environment, else of the build environment.
std::string ros_distro()
{
  const char * distro = std::getenv("ROS_DISTRO");
  return distro != nullptr && distro[0] != '\0' ? distro : ROS2STUDIO_ROS_DISTRO;
}

}  // namespace

Agent::Agent(const rclcpp::NodeOptions & options)
: node_(std::make_shared<rclcpp::Node>("ros2studio_agent", options)),
  config_(declare_config(*node_))
{
  const auto interval = std::chrono::milliseconds(config_.heartbeat_interval_ms);
  sessions_ = std::make_unique<SessionRegistry>(config_.max_sessions, 3 * interval);

  AgentInfo info;
  info.agent_version = ROS2STUDIO_AGENT_VERSION;
  info.ros_distro = ros_distro();
  info.rmw = rmw_get_implementation_identifier();
  info.domain_id =
    static_cast<uint32_t>(node_->get_node_base_interface()->get_context()->get_domain_id());
  info.robot_id = config_.robot_id.empty() ? host_name() : config_.robot_id;
  // Grows with the tasks that implement them (P2-02 graph, P2-03 subscribe, ...).
  info.capabilities = {"graph", "subscribe"};
  service_ = std::make_unique<AgentService>(
    config_, info, *sessions_, node_->get_clock(), node_->get_logger());

  const std::string endpoint = listen_endpoint(config_.listen_address, config_.port);
  grpc::ServerBuilder builder;
  builder.AddListeningPort(endpoint, grpc::InsecureServerCredentials(), &port_);
  builder.RegisterService(service_.get());
  builder.SetMaxReceiveMessageSize(static_cast<int>(config_.max_receive_message_bytes));
  server_ = builder.BuildAndStart();
  if (!server_ || port_ == 0) {
    server_.reset();
    throw ConfigError("cannot listen on " + endpoint);
  }

  expiry_timer_ = node_->create_wall_timer(
    interval, [this]() {
      for (const auto & id : sessions_->expire()) {
        RCLCPP_INFO(node_->get_logger(), "session %s expired (no heartbeat)", id.c_str());
      }
    });

  RCLCPP_INFO(
    node_->get_logger(),
    "ros2studio_agent %s listening on %s (robot `%s`, %s, %s, domain %u)",
    info.agent_version.c_str(), listen_endpoint(config_.listen_address,
    static_cast<uint16_t>(port_)).c_str(), info.robot_id.c_str(), info.ros_distro.c_str(),
    info.rmw.c_str(), info.domain_id);
}

Agent::~Agent()
{
  shutdown();
}

void Agent::shutdown()
{
  if (expiry_timer_) {
    expiry_timer_->cancel();
  }
  if (server_) {
    server_->Shutdown(std::chrono::system_clock::now() + std::chrono::seconds(1));
    server_->Wait();
    server_.reset();
  }
}

}  // namespace ros2studio_agent
