//! Fake Agent scripts (JSON) for the CLI's `--fake <script>`: a robot, its Graph, topics
//! publishing at a rate, and timed faults.
//!
//! ```json
//! {
//!   "robot_id": "robot1",
//!   "token": "s3cret",
//!   "protocol": [1, 0],
//!   "clock": { "offset_ns": 2000000, "drift_ppm": 50 },
//!   "types": { "std_msgs/msg/String": "string data" },
//!   "nodes": ["/talker"],
//!   "topics": [
//!     { "name": "/chatter", "type": "std_msgs/msg/String", "publishers": ["/talker"],
//!       "rate_hz": 2, "messages": [{ "data": "hello" }, { "data": "world" }] }
//!   ],
//!   "events": [
//!     { "after_ms": 3000, "action": "drop_connections" },
//!     { "after_ms": 5000, "action": "offline", "for_ms": 2000 },
//!     { "after_ms": 9000, "action": "expire_graph" },
//!     { "after_ms": 9500, "action": "bad_cdr", "topic": "/chatter" },
//!     { "after_ms": 9600, "action": "reorder", "topic": "/chatter" }
//!   ]
//! }
//! ```
//!
//! `types` holds full definition texts (dependencies appended as in MCAP / rosbag2).
//! Messages are in the `cdr::json` form; left-out fields keep their defaults. Topics
//! cycle through their messages. `events` happen once, `after_ms` from the start.

use std::time::Duration;

use bytes::Bytes;
use ros2studio_application::port::ProtocolVersion;
use serde::Deserialize;

use crate::{FakeAgent, FakeError};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    pub robot_id: String,
    #[serde(default)]
    pub token: Option<String>,
    /// `[major, minor]`; default this Studio's.
    #[serde(default)]
    pub protocol: Option<(u32, u32)>,
    #[serde(default)]
    pub clock: ClockSkew,
    #[serde(default)]
    pub heartbeat_ms: Option<u64>,
    #[serde(default)]
    pub types: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub nodes: Vec<String>,
    #[serde(default)]
    pub topics: Vec<TopicScript>,
    #[serde(default)]
    pub events: Vec<EventScript>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSkew {
    #[serde(default)]
    pub offset_ns: i64,
    #[serde(default)]
    pub drift_ppm: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicScript {
    pub name: String,
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(default)]
    pub publishers: Vec<String>,
    /// Messages per second; 0 publishes nothing.
    #[serde(default)]
    pub rate_hz: f64,
    #[serde(default)]
    pub messages: Vec<serde_json::Value>,
    /// Subscriptions to this topic are refused (`PERMISSION_DENIED`).
    #[serde(default)]
    pub denied: bool,
}

// No `deny_unknown_fields` here: serde does not support it with `flatten`; `Action`
// rejects unknown fields.
#[derive(Clone, Debug, Deserialize)]
pub struct EventScript {
    pub after_ms: u64,
    #[serde(flatten)]
    pub action: Action,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Streams end with `UNAVAILABLE`; the Agent stays reachable.
    DropConnections,
    /// Unreachable for `for_ms`.
    Offline {
        for_ms: u64,
    },
    /// Graph watches end with `RESYNC_REQUIRED`.
    ExpireGraph,
    /// One message of bytes that do not decode.
    BadCdr {
        topic: String,
    },
    /// The next two messages arrive in reverse sequence order.
    Reorder {
        topic: String,
    },
    AddNode {
        name: String,
    },
    RemoveNode {
        name: String,
    },
}

impl Script {
    pub fn parse(text: &str) -> Result<Script, FakeError> {
        serde_json::from_str(text).map_err(|e| FakeError::Script(e.to_string()))
    }

    /// A fake Agent set up as the script describes (without running its timeline).
    pub fn build(&self, agent: FakeAgent) -> Result<FakeAgent, FakeError> {
        if let Some((major, minor)) = self.protocol {
            agent.set_protocol(ProtocolVersion { major, minor });
        }
        agent.set_token(self.token.as_deref());
        agent.set_clock(self.clock.offset_ns, self.clock.drift_ppm);
        if let Some(ms) = self.heartbeat_ms {
            agent.set_heartbeat_interval(Duration::from_millis(ms));
        }
        for (name, text) in &self.types {
            agent.add_type(name, text)?;
        }
        for node in &self.nodes {
            agent.add_node(node);
        }
        for topic in &self.topics {
            let publishers: Vec<&str> = topic.publishers.iter().map(String::as_str).collect();
            agent.add_topic(&topic.name, &topic.type_name, &publishers)?;
            if topic.denied {
                agent.deny_topic(&topic.name);
            }
            // Fails early on messages that do not fit the type.
            for message in &topic.messages {
                agent.encode_json(&topic.name, message)?;
            }
        }
        Ok(agent)
    }

    /// Runs the script's timeline on `runtime`: topics publish at their rates, events
    /// happen at their times. Stops when the returned handle is aborted or the runtime
    /// shuts down.
    pub fn run(&self, agent: &FakeAgent, runtime: &tokio::runtime::Handle) -> Result<Vec<tokio::task::JoinHandle<()>>, FakeError> {
        let mut tasks = Vec::new();
        for topic in self.topics.iter().filter(|t| t.rate_hz > 0.0 && !t.messages.is_empty()) {
            let messages: Vec<Bytes> = topic.messages.iter().map(|m| agent.encode_json(&topic.name, m)).collect::<Result<_, _>>()?;
            let (agent, name, period) = (agent.clone(), topic.name.clone(), Duration::from_secs_f64(1.0 / topic.rate_hz));
            tasks.push(runtime.spawn(async move {
                let mut tick = tokio::time::interval(period);
                for message in messages.iter().cycle() {
                    tick.tick().await;
                    agent.publish_cdr(&name, message.clone());
                }
            }));
        }
        let mut events = self.events.clone();
        events.sort_by_key(|e| e.after_ms);
        let script = self.clone();
        let agent = agent.clone();
        tasks.push(runtime.spawn(async move {
            let start = tokio::time::Instant::now();
            for event in events {
                tokio::time::sleep_until(start + Duration::from_millis(event.after_ms)).await;
                apply(&agent, &script, &event.action).await;
            }
        }));
        Ok(tasks)
    }
}

async fn apply(agent: &FakeAgent, script: &Script, action: &Action) {
    match action {
        Action::DropConnections => agent.drop_connections(),
        Action::Offline { for_ms } => {
            agent.set_online(false);
            tokio::time::sleep(Duration::from_millis(*for_ms)).await;
            agent.set_online(true);
        }
        Action::ExpireGraph => agent.expire_graph_cursor(),
        Action::BadCdr { topic } => {
            agent.publish_cdr(topic, Bytes::from_static(&[0x00, 0x01, 0x00, 0x00, 0xff]));
        }
        Action::Reorder { topic } => {
            let Some(message) = script.topics.iter().find(|t| &t.name == topic).and_then(|t| t.messages.first()) else { return };
            if let Ok(cdr) = agent.encode_json(topic, message) {
                agent.publish_cdr(topic, cdr.clone());
                // An old sequence number arrives after a newer one.
                agent.publish_with_sequence(topic, cdr, 1);
            }
        }
        Action::AddNode { name } => agent.add_node(name),
        Action::RemoveNode { name } => agent.remove_node(name),
    }
}
