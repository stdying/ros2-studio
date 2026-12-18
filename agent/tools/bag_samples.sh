#!/usr/bin/env bash
# Generates or checks the recording samples (rosbag2 bags) in the official ROS container.
#
#   agent/tools/bag_samples.sh generate [distro]   # rewrite tests/fixtures/bags/<distro>/
#   agent/tools/bag_samples.sh check [distro]      # does the official reader still agree?
#
# distro defaults to jazzy. Needs docker (or podman via DOCKER=podman); the ros-base image
# has the MCAP storage and zstd compression plugins.
set -euo pipefail

mode=${1:?usage: bag_samples.sh generate|check [distro]}
distro=${2:-jazzy}
docker=${DOCKER:-docker}
repo=$(cd "$(dirname "$0")/../.." && pwd)

"$docker" run --rm -v "$repo:/ws" -w /ws -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
  "ros:$distro-ros-base" bash -c "
  set -e
  source /opt/ros/$distro/setup.bash
  status=0
  python3 agent/tools/bag_samples.py $mode tests/fixtures/bags/$distro || status=\$?
  if [ -d tests/fixtures/bags/$distro ]; then
    chown -R \"\$HOST_UID:\$HOST_GID\" tests/fixtures/bags
  fi
  exit \$status
"
