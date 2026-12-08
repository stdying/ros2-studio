// ros2studio_agent: ROS node + gRPC server. Configuration comes from ROS parameters,
// usually config/agent.yaml (`--ros-args --params-file ...`).

#include <exception>

#include "rclcpp/rclcpp.hpp"
#include "ros2studio_agent/agent.hpp"

int main(int argc, char ** argv)
{
  rclcpp::init(argc, argv);
  int status = 0;
  try {
    ros2studio_agent::Agent agent;
    // The executor runs on this thread; gRPC uses its own threads.
    rclcpp::executors::SingleThreadedExecutor executor;
    executor.add_node(agent.node());
    executor.spin();
    agent.shutdown();
  } catch (const std::exception & e) {
    RCLCPP_FATAL(rclcpp::get_logger("ros2studio_agent"), "%s", e.what());
    status = 1;
  }
  rclcpp::shutdown();
  return status;
}
