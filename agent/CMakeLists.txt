cmake_minimum_required(VERSION 3.16)
project(ros2studio_agent LANGUAGES CXX)

# Skeleton package so the agent CI job has something to build (task P0-03).
# Sources, gRPC code generation and tests come with P2-01.

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(ament_cmake REQUIRED)

ament_package()
