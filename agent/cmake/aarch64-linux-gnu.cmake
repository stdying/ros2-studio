# Cross compilation to arm64 (aarch64) Linux, used by `cargo xtask agent --arch arm64`.
#
# ROS2STUDIO_SYSROOT (environment) is the root file system of the target: the arm64 image
# ros:<distro>-ros-base plus the Agent's dependencies. ROS_DISTRO selects /opt/ros/<distro>.
# Tests run with qemu-aarch64 against the same sysroot.

set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR aarch64)
set(CMAKE_C_COMPILER aarch64-linux-gnu-gcc)
set(CMAKE_CXX_COMPILER aarch64-linux-gnu-g++)

if(NOT DEFINED ENV{ROS2STUDIO_SYSROOT} OR NOT DEFINED ENV{ROS_DISTRO})
  message(FATAL_ERROR "ROS2STUDIO_SYSROOT and ROS_DISTRO must be set")
endif()
set(_sysroot "$ENV{ROS2STUDIO_SYSROOT}")
set(_ros "${_sysroot}/opt/ros/$ENV{ROS_DISTRO}")

set(CMAKE_SYSROOT "${_sysroot}")
set(CMAKE_FIND_ROOT_PATH "${_sysroot}")
# Programs (python, protoc of the host gRPC) from the host; libraries and headers only
# from the target. Packages from both: ROS packages are found in the sysroot first, the
# host gRPC tools by explicit path.
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE BOTH)

# Shared libraries of ROS and the system load further libraries from these directories.
set(_rpath_link
  "-Wl,-rpath-link,${_ros}/lib:${_sysroot}/usr/lib/aarch64-linux-gnu:${_sysroot}/lib/aarch64-linux-gnu")
set(CMAKE_EXE_LINKER_FLAGS_INIT "${_rpath_link}")
set(CMAKE_SHARED_LINKER_FLAGS_INIT "${_rpath_link}")

set(CMAKE_CROSSCOMPILING_EMULATOR qemu-aarch64 -L "${_sysroot}")
