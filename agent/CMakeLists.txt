cmake_minimum_required(VERSION 3.16)
project(ros2studio_agent LANGUAGES CXX)

if(NOT CMAKE_CXX_STANDARD)
  set(CMAKE_CXX_STANDARD 17)
endif()
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(CMAKE_COMPILER_IS_GNUCXX OR CMAKE_CXX_COMPILER_ID MATCHES "Clang")
  set(AGENT_WARNINGS -Wall -Wextra -Wpedantic)
endif()

find_package(ament_cmake REQUIRED)
find_package(ament_index_cpp REQUIRED)
find_package(rclcpp REQUIRED)
find_package(rmw REQUIRED)

# gRPC and protobuf: the static build of the git submodule third_party/grpc, installed
# into ROS2STUDIO_GRPC_PREFIX by `cargo xtask agent`. Never the system packages, so every
# environment builds against the same version.
set(ROS2STUDIO_GRPC_PREFIX "" CACHE PATH
  "Install prefix of the gRPC built from third_party/grpc")
if(NOT EXISTS "${ROS2STUDIO_GRPC_PREFIX}/lib/cmake/grpc/gRPCConfig.cmake")
  message(FATAL_ERROR
    "ROS2STUDIO_GRPC_PREFIX (`${ROS2STUDIO_GRPC_PREFIX}`) holds no gRPC build. "
    "Build the Agent with `cargo xtask agent`, which builds third_party/grpc first.")
endif()
list(PREPEND CMAKE_PREFIX_PATH "${ROS2STUDIO_GRPC_PREFIX}")
find_package(protobuf CONFIG REQUIRED
  PATHS "${ROS2STUDIO_GRPC_PREFIX}" NO_DEFAULT_PATH NO_CMAKE_FIND_ROOT_PATH)
find_package(gRPC CONFIG REQUIRED
  PATHS "${ROS2STUDIO_GRPC_PREFIX}" NO_DEFAULT_PATH NO_CMAKE_FIND_ROOT_PATH)
message(STATUS "gRPC ${gRPC_VERSION}, protobuf ${protobuf_VERSION} from ${ROS2STUDIO_GRPC_PREFIX}")

# The code generators run on the build machine: when cross compiling they come from a
# gRPC build for the host (agent/cmake/aarch64-linux-gnu.cmake, `cargo xtask agent --arch`).
if(CMAKE_CROSSCOMPILING)
  set(ROS2STUDIO_GRPC_HOST_PREFIX "" CACHE PATH "Install prefix of a host build of gRPC")
  set(PROTOC "${ROS2STUDIO_GRPC_HOST_PREFIX}/bin/protoc")
  set(GRPC_CPP_PLUGIN "${ROS2STUDIO_GRPC_HOST_PREFIX}/bin/grpc_cpp_plugin")
  if(NOT EXISTS "${PROTOC}" OR NOT EXISTS "${GRPC_CPP_PLUGIN}")
    message(FATAL_ERROR "ROS2STUDIO_GRPC_HOST_PREFIX (`${ROS2STUDIO_GRPC_HOST_PREFIX}`) "
      "has no bin/protoc and bin/grpc_cpp_plugin")
  endif()
else()
  set(PROTOC "$<TARGET_FILE:protobuf::protoc>")
  set(GRPC_CPP_PLUGIN "$<TARGET_FILE:gRPC::grpc_cpp_plugin>")
endif()

ament_package_xml()

# ---------------------------------------------------------------- protocol code (§6.1)
# The protocol lives outside the package, in the repository's contracts/proto.
set(ROS2STUDIO_PROTO_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../contracts/proto"
  CACHE PATH "Root of the ros2studio .proto files")
set(PROTO_FILES common graph metrics operations parameters recording session subscribe agent)
set(PROTO_OUT "${CMAKE_CURRENT_BINARY_DIR}/proto")
set(PROTO_INPUTS)
set(PROTO_SOURCES)
foreach(name ${PROTO_FILES})
  set(rel "ros2studio/agent/v1/${name}")
  list(APPEND PROTO_INPUTS "${ROS2STUDIO_PROTO_DIR}/${rel}.proto")
  list(APPEND PROTO_SOURCES
    "${PROTO_OUT}/${rel}.pb.cc" "${PROTO_OUT}/${rel}.pb.h"
    "${PROTO_OUT}/${rel}.grpc.pb.cc" "${PROTO_OUT}/${rel}.grpc.pb.h")
endforeach()
file(MAKE_DIRECTORY "${PROTO_OUT}")
add_custom_command(
  OUTPUT ${PROTO_SOURCES}
  COMMAND "${PROTOC}"
    "--proto_path=${ROS2STUDIO_PROTO_DIR}"
    "--cpp_out=${PROTO_OUT}"
    "--grpc_out=${PROTO_OUT}"
    "--plugin=protoc-gen-grpc=${GRPC_CPP_PLUGIN}"
    ${PROTO_INPUTS}
  DEPENDS ${PROTO_INPUTS}
  COMMENT "Generating C++ code of ros2studio.agent.v1"
  VERBATIM)

add_library(ros2studio_agent_proto STATIC ${PROTO_SOURCES})
set_target_properties(ros2studio_agent_proto PROPERTIES POSITION_INDEPENDENT_CODE ON)
target_include_directories(ros2studio_agent_proto SYSTEM PUBLIC "${PROTO_OUT}")
target_link_libraries(ros2studio_agent_proto PUBLIC protobuf::libprotobuf gRPC::grpc++)

# ---------------------------------------------------------------- agent
add_library(ros2studio_agent_core STATIC
  src/agent.cpp
  src/agent_service.cpp
  src/config.cpp
  src/graph.cpp
  src/graph_monitor.cpp
  src/qos.cpp
  src/send_queue.cpp
  src/session.cpp
  src/streams.cpp
  src/subscribe_stream.cpp
  src/topic_hub.cpp
  src/type_definitions.cpp)
target_include_directories(ros2studio_agent_core PUBLIC
  "$<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>")
target_compile_options(ros2studio_agent_core PRIVATE ${AGENT_WARNINGS})
target_compile_definitions(ros2studio_agent_core PRIVATE
  ROS2STUDIO_AGENT_VERSION="${ros2studio_agent_VERSION}"
  ROS2STUDIO_ROS_DISTRO="$ENV{ROS_DISTRO}")
target_link_libraries(ros2studio_agent_core PUBLIC
  ros2studio_agent_proto ament_index_cpp::ament_index_cpp rclcpp::rclcpp rmw::rmw)

add_executable(agent src/main.cpp)
target_compile_options(agent PRIVATE ${AGENT_WARNINGS})
target_link_libraries(agent ros2studio_agent_core)

install(TARGETS agent DESTINATION lib/${PROJECT_NAME})
install(DIRECTORY config launch DESTINATION share/${PROJECT_NAME})

# ---------------------------------------------------------------- tests
if(BUILD_TESTING)
  # The linters listed in package.xml (not ament_lint_common: the license notice is in the
  # repository root, so ament_copyright and cpplint's per-file copyright check do not fit).
  # The native build runs them; a cross build checks the same sources.
  if(NOT CMAKE_CROSSCOMPILING)
    find_package(ament_lint_auto REQUIRED)
    ament_lint_auto_find_test_dependencies()
  endif()

  find_package(ament_cmake_gtest REQUIRED)
  foreach(name config session handshake graph send_queue)
    ament_add_gtest(test_${name} test/test_${name}.cpp TIMEOUT 60)
    target_compile_options(test_${name} PRIVATE ${AGENT_WARNINGS})
    target_link_libraries(test_${name} ros2studio_agent_core)
  endforeach()

  # The capability matrix of the target Distribution (§16.1), kept as a test.
  find_package(std_msgs REQUIRED)
  find_package(rcl_interfaces REQUIRED)
  find_package(rosidl_typesupport_introspection_cpp REQUIRED)
  find_package(type_description_interfaces REQUIRED)
  ament_add_gtest(test_capabilities test/test_capabilities.cpp TIMEOUT 120)
  target_compile_options(test_capabilities PRIVATE ${AGENT_WARNINGS})
  target_link_libraries(test_capabilities
    rclcpp::rclcpp
    ${rcl_interfaces_TARGETS}
    ${std_msgs_TARGETS}
    ${type_description_interfaces_TARGETS}
    rosidl_typesupport_introspection_cpp::rosidl_typesupport_introspection_cpp)

  # Subscribe and GetTypeDefinition with installed types, among them one the Agent is not
  # built with: the package ros2studio_agent_test_msgs in test_msgs/. colcon does not find a
  # package inside another one; `cargo xtask agent` names it. A plain colcon build of this
  # package alone skips these tests.
  find_package(ros2studio_agent_test_msgs QUIET)
  if(ros2studio_agent_test_msgs_FOUND)
    find_package(sensor_msgs REQUIRED)
    foreach(name type_definitions subscribe)
      ament_add_gtest(test_${name} test/test_${name}.cpp TIMEOUT 180)
      target_compile_options(test_${name} PRIVATE ${AGENT_WARNINGS})
      target_link_libraries(test_${name}
        ros2studio_agent_core
        ${ros2studio_agent_test_msgs_TARGETS}
        ${sensor_msgs_TARGETS}
        ${std_msgs_TARGETS})
    endforeach()
    # The definitions are compared with what rosbag2 writes into MCAP schemas.
    find_package(rosbag2_cpp REQUIRED)
    target_link_libraries(test_type_definitions rosbag2_cpp::rosbag2_cpp)
  else()
    message(STATUS
      "ros2studio_agent_test_msgs not found (build agent/test_msgs too, as cargo xtask agent "
      "does): test_type_definitions and test_subscribe are skipped")
  endif()

  # GetGraph / WatchGraph against peers in their own contexts (own DDS participants).
  find_package(rclcpp_action REQUIRED)
  find_package(tf2_msgs REQUIRED)
  ament_add_gtest(test_graph_watch test/test_graph_watch.cpp TIMEOUT 180)
  target_compile_options(test_graph_watch PRIVATE ${AGENT_WARNINGS})
  target_link_libraries(test_graph_watch
    ros2studio_agent_core
    rclcpp_action::rclcpp_action
    ${std_msgs_TARGETS}
    ${tf2_msgs_TARGETS})
endif()

ament_package()
