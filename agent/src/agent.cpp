#include "ros2studio_agent/agent.hpp"

#include <unistd.h>

#include <chrono>
#include <cstdint>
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

/// Microseconds since the epoch: cursors of a restarted Agent start above the old ones.
uint64_t first_graph_cursor()
{
  return static_cast<uint64_t>(
    std::chrono::duration_cast<std::chrono::microseconds>(
      std::chrono::system_clock::now().time_since_epoch()).count());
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
  graph_ = std::make_unique<GraphStore>(config_.graph_history, first_graph_cursor());
  topics_ = std::make_unique<TopicHub>(node_);
  types_ = std::make_unique<TypeDefinitions>();
  service_ = std::make_unique<AgentService>(
    config_, info, *sessions_, *graph_, *topics_, *types_, node_->get_clock(),
    node_->get_logger());
  graph_->set_listener([this]() {service_->graph_changed();});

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

  graph_monitor_ = std::make_unique<GraphMonitor>(
    node_, *graph_, std::chrono::milliseconds(config_.graph_poll_interval_ms));

  // Checked four times per interval: a session ends at most a quarter interval after its
  // three intervals without a heartbeat.
  expiry_timer_ = node_->create_wall_timer(
    interval / 4, [this]() {
      for (const auto & id : sessions_->expire()) {
        RCLCPP_INFO(
          node_->get_logger(), "session %s ended (no heartbeat, or replaced)",
          session_tag(id).c_str());
        service_->close_session(id);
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
  if (graph_monitor_) {
    graph_monitor_->stop();
  }
  if (server_) {
    service_->close_streams();
    server_->Shutdown(std::chrono::system_clock::now() + std::chrono::seconds(1));
    server_->Wait();
    server_.reset();
  }
}

}  // namespace ros2studio_agent
