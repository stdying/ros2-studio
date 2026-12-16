#!/usr/bin/env bash
# Agent + CLI end-to-end test (task P2-04, spec §15.1 "Agent E2E"). Runs in a sourced ROS
# environment, usually the Agent build container (`cargo xtask agent --container --e2e`):
#
#   agent/tools/e2e.sh <ros2studio-cli> <colcon install dir>
#
# Starts the Agent and publishers (a standard and a custom type, from `ros2 topic pub`), then
# checks with the CLI: connect, graph, echo (text and JSON, the custom type decoded from the
# definition the Agent sends), and that echo carries on by itself after the Agent restarts.
# Then the Panels' logic through the CLI (task P3-04): the Graph Panel tree, the Topic Panel
# with its value tree, at 1 kHz (no drops, one list commit per frame at most), and across an
# Agent restart (rows go on in order, nothing of the old session).
# Logs of every process are printed when a check fails.
set -euo pipefail

cli=$(realpath "${1:?usage: e2e.sh <ros2studio-cli> <install dir>}")
install=${2:?usage: e2e.sh <ros2studio-cli> <install dir>}
set +u
# shellcheck disable=SC1091
source "$install/setup.bash"
set -u

# A domain and port of their own, discovery on this host only.
export ROS_DOMAIN_ID=${E2E_DOMAIN_ID:-$((RANDOM % 100 + 1))}
export ROS_AUTOMATIC_DISCOVERY_RANGE=LOCALHOST
port=${E2E_PORT:-$((50200 + RANDOM % 1000))}
agent="http://127.0.0.1:$port"
logs=$(mktemp -d)
pids=()
agent_pid=

cleanup() {
  for pid in "${pids[@]}" $agent_pid; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*" >&2
  for f in "$logs"/*; do
    echo "----- $(basename "$f")" >&2
    tail -n 40 "$f" >&2
  done
  exit 1
}

# The executable itself, not `ros2 run`: the restart below must reach the Agent process.
agent_exe="$(ros2 pkg prefix ros2studio_agent)/lib/ros2studio_agent/agent"
start_agent() {
  "$agent_exe" --ros-args -p port:="$port" -p robot_id:=e2e-robot >>"$logs/agent.log" 2>&1 &
  agent_pid=$!
}

# SIGTERM (background jobs of a script ignore SIGINT); SIGKILL if it hangs.
stop_agent() {
  kill -TERM "$agent_pid"
  for _ in $(seq 50); do
    kill -0 "$agent_pid" 2>/dev/null || break
    sleep 0.1
  done
  kill -KILL "$agent_pid" 2>/dev/null && echo "the Agent did not stop on SIGTERM" >&2
  wait "$agent_pid" 2>/dev/null || true
}

# The CLI with a time limit; stdout to $logs/<name>.out, stderr to $logs/<name>.err.
cli() {
  local name=$1 limit=$2
  shift 2
  timeout "$limit" "$cli" --agent "$agent" "$@" >"$logs/$name.out" 2>"$logs/$name.err"
}

start_agent
ros2 topic pub -r 10 /e2e/chatter std_msgs/msg/String "{data: hello e2e}" >"$logs/pub-chatter.log" 2>&1 &
pids+=($!)
ros2 topic pub -r 10 /e2e/custom ros2studio_agent_test_msgs/msg/Custom \
  "{mode: 1, name: e2e, items: [{id: 7, label: seven, codes: [1, -2]}], values: [0.5, 1.5]}" \
  >"$logs/pub-custom.log" 2>&1 &
pids+=($!)

echo "== connect (Agent on port $port, ROS_DOMAIN_ID $ROS_DOMAIN_ID)"
for _ in $(seq 30); do
  if cli connect 10 connect; then break; fi
  sleep 1
done
grep -q "robot e2e-robot, ROS $ROS_DISTRO" "$logs/connect.out" || fail "connect: no Welcome"
cat "$logs/connect.out"

echo "== graph"
for _ in $(seq 20); do
  cli graph 20 graph || fail "graph exited with $?"
  if grep -q "/e2e/chatter" "$logs/graph.out" && grep -q "/e2e/custom" "$logs/graph.out"; then break; fi
  sleep 1
done
grep -q "/e2e/chatter" "$logs/graph.out" || fail "graph: /e2e/chatter missing"
grep -q "ros2studio_agent_test_msgs/msg/Custom" "$logs/graph.out" || fail "graph: the custom type is missing"

echo "== echo (text)"
cli echo-text 30 echo /e2e/chatter --count 3 || fail "echo exited with $?"
[ "$(grep -c "data: hello e2e" "$logs/echo-text.out")" -eq 3 ] || fail "echo: expected 3 messages"

echo "== echo (JSON, custom type)"
cli echo-custom 30 echo /e2e/custom --json --count 2 || fail "echo --json exited with $?"
[ "$(wc -l <"$logs/echo-custom.out")" -eq 2 ] || fail "echo --json: expected 2 lines"
python3 - "$logs/echo-custom.out" <<'EOF' || fail "echo --json: wrong message"
import json, sys
for line in open(sys.argv[1]):
    m = json.loads(line)
    assert m["type"] == "ros2studio_agent_test_msgs/msg/Custom", m["type"]
    v = m["message"]
    assert v["mode"] == 1 and v["name"] == "e2e", v
    assert v["items"][0]["id"] == 7 and v["items"][0]["codes"] == [1, -2], v["items"]
    assert v["values"] == [0.5, 1.5], v["values"]
    assert m["sequence"] is None or isinstance(m["sequence"], int)
EOF

echo "== graph panel (tree)"
cli graph-tree 20 graph --tree --view topics || fail "graph --tree exited with $?"
grep -q "^/e2e/chatter  std_msgs/msg/String" "$logs/graph-tree.out" || fail "graph --tree: /e2e/chatter missing"
grep -A1 "^/e2e/chatter " "$logs/graph-tree.out" | grep -q "^  Publishers  1" || fail "graph --tree: no publisher of /e2e/chatter"

echo "== topic panel"
cli topic-text 30 topic /e2e/chatter --count 3 --tree || fail "topic exited with $?"
[ "$(grep -c '^#[0-9]* [0-9]*\.[0-9]* data: "hello e2e"$' "$logs/topic-text.out")" -eq 3 ] || fail "topic: expected 3 rows"
grep -q '^data: "hello e2e"  (string)$' "$logs/topic-text.out" || fail "topic --tree: no value tree"

echo "== topic panel at 1 kHz"
python3 "$(dirname "$0")/load_pub.py" /e2e/fast 1000 100 >"$logs/pub-fast.log" 2>&1 &
fast_pid=$!
pids+=($fast_pid)
for _ in $(seq 20); do
  cli graph-fast 20 graph || fail "graph exited with $?"
  grep -q "/e2e/fast" "$logs/graph-fast.out" && break
  sleep 1
done
cli topic-fast 60 topic /e2e/fast --count 5000 || fail "topic at 1 kHz exited with $?"
python3 - "$logs/topic-fast.out" "$logs/topic-fast.err" <<'PY' || fail "topic at 1 kHz"
import re, sys
rows = [line.split(" ", 2) for line in open(sys.argv[1]) if line.startswith("#")]
assert [int(r[0][1:]) for r in rows] == list(range(1, 5001)), "rows not numbered 1..5000"
span = float(rows[-1][1]) - float(rows[0][1])
assert 4999 / span > 800, f"{4999 / span:.0f} Hz"
summary = open(sys.argv[2]).read()
m = re.search(r"dropped Agent (\d+) Studio (\d+); at most (\d+) list changes in a frame, (\d+) bytes kept", summary)
assert m, summary
agent, studio, changes, kept = map(int, m.groups())
assert (agent, studio) == (0, 0), summary
# One commit per frame: a head removal plus a tail insertion, or one Reset.
assert changes <= 2, summary
assert kept <= 64 << 20, summary
print(f"    {4999 / span:.0f} Hz; " + summary.strip().splitlines()[-1])
PY
# The restarts below run without the load, as before.
kill "$fast_pid" 2>/dev/null || true

echo "== topic panel across an Agent restart"
"$cli" --agent "$agent" topic /e2e/chatter --count 40 >"$logs/topic-restart.out" 2>"$logs/topic-restart.err" &
topic_pid=$!
for _ in $(seq 100); do
  [ "$(grep -c "^#" "$logs/topic-restart.out" || true)" -ge 5 ] && break
  sleep 0.1
done
[ "$(grep -c "^#" "$logs/topic-restart.out" || true)" -ge 5 ] || fail "topic restart: no rows"
stop_agent
sleep 2
start_agent
for _ in $(seq 300); do
  kill -0 "$topic_pid" 2>/dev/null || break
  sleep 0.1
done
if kill -0 "$topic_pid" 2>/dev/null; then
  kill "$topic_pid"
  fail "topic restart: the panel did not finish after the Agent came back"
fi
wait "$topic_pid" || fail "topic restart: exited with $?"
grep -q ": reconnecting" "$logs/topic-restart.err" || fail "topic restart: the connection never went to Reconnecting"
python3 - "$logs/topic-restart.out" <<'PY' || fail "topic restart: rows"
import sys
rows = [line.rstrip("\n").split(" ", 2) for line in open(sys.argv[1]) if line.startswith("#")]
assert [int(r[0][1:]) for r in rows] == list(range(1, 41)), "rows not numbered 1..40"
times = [float(r[1]) for r in rows]
assert times == sorted(times), "rows out of time order"
assert all(r[2] == 'data: "hello e2e"' for r in rows), rows
PY

echo "== echo across an Agent restart"
"$cli" --agent "$agent" echo /e2e/chatter --count 40 >"$logs/restart.out" 2>"$logs/restart.err" &
echo_pid=$!
for _ in $(seq 100); do
  [ "$(grep -c "data:" "$logs/restart.out" || true)" -ge 5 ] && break
  sleep 0.1
done
[ "$(grep -c "data:" "$logs/restart.out" || true)" -ge 5 ] || fail "restart: echo did not start"
stop_agent
sleep 2
start_agent
# 40 messages at 10 Hz plus the restart and the reconnect backoff.
for _ in $(seq 300); do
  kill -0 "$echo_pid" 2>/dev/null || break
  sleep 0.1
done
if kill -0 "$echo_pid" 2>/dev/null; then
  kill "$echo_pid"
  fail "restart: echo did not finish after the Agent came back"
fi
wait "$echo_pid" || fail "restart: echo exited with $?"
grep -q ": reconnecting" "$logs/restart.err" || fail "restart: the connection never went to Reconnecting"
[ "$(grep -c "data: hello e2e" "$logs/restart.out")" -eq 40 ] || fail "restart: expected 40 messages"
sed 's/^/    /' "$logs/restart.err"

echo "e2e: all checks passed"
