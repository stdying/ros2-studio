#!/usr/bin/env bash
# Generates or checks the CDR compatibility samples in the official ROS container.
#
#   agent/tools/cdr_samples.sh generate [distro]   # rewrite tests/fixtures/cdr/<distro>/
#   agent/tools/cdr_samples.sh check [distro]      # compare them with what <distro> writes
#
# distro defaults to jazzy. Needs docker (or podman via DOCKER=podman) and network access
# for apt (test_msgs is not in the ros-base image).
set -euo pipefail

mode=${1:?usage: cdr_samples.sh generate|check [distro]}
distro=${2:-jazzy}
docker=${DOCKER:-docker}
repo=$(cd "$(dirname "$0")/../.." && pwd)

"$docker" run --rm -v "$repo:/ws" -w /ws -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
  "ros:$distro-ros-base" bash -c "
  set -e
  apt-get update -qq >/dev/null
  apt-get install -y -qq ros-$distro-test-msgs >/dev/null
  source /opt/ros/$distro/setup.bash
  status=0
  python3 agent/tools/cdr_samples.py $mode tests/fixtures/cdr/$distro || status=\$?
  if [ -d tests/fixtures/cdr/$distro ]; then
    chown -R \"\$HOST_UID:\$HOST_GID\" tests/fixtures/cdr
  fi
  exit \$status
"
