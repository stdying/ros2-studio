#!/usr/bin/env bash
# Transport measurements over loopback (task P2-04, spec §16.1): Agent, a load publisher and
# the link_bench client on one host. Runs in a sourced ROS environment with the Agent built,
# usually the Agent build container:
#
#   cargo build --release -p ros2studio_agent_client --example link_bench
#   agent/tools/bench.sh target/release/examples/link_bench <colcon install dir> [seconds]
#
# Scenarios: 1 kHz × 100 B; 10 Hz × 1 MB; 10 Hz × 1 MB with GetGraph every 100 ms.
set -euo pipefail

bench=$(realpath "${1:?usage: bench.sh <link_bench> <install dir> [seconds]}")
install=${2:?usage: bench.sh <link_bench> <install dir> [seconds]}
seconds=${3:-10}
set +u
# shellcheck disable=SC1091
source "$install/setup.bash"
set -u
export ROS_DOMAIN_ID=${BENCH_DOMAIN_ID:-$((RANDOM % 100 + 1))}
export ROS_AUTOMATIC_DISCOVERY_RANGE=LOCALHOST
port=$((51200 + RANDOM % 1000))
tools=$(dirname "$(realpath "$0")")
"$(ros2 pkg prefix ros2studio_agent)/lib/ros2studio_agent/agent" --ros-args -p port:="$port" >/tmp/bench-agent.log 2>&1 &
agent=$!
trap 'kill $agent $(jobs -p) 2>/dev/null || true' EXIT
sleep 2

run() {
  local name=$1 rate=$2 size=$3
  shift 3
  python3 "$tools/load_pub.py" "/bench/$name" "$rate" "$size" &
  local pub=$!
  echo "== $name: $rate Hz × $size B"
  "$bench" "http://127.0.0.1:$port" "/bench/$name" --seconds "$seconds" --type std_msgs/msg/UInt8MultiArray "$@"
  kill $pub
  wait $pub 2>/dev/null || true
}

run small 1000 100
run large 10 1000000
run large_graph 10 1000000 --graph
