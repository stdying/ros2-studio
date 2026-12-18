//! Data sources (spec §8.2).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::ids::{ClockDomainId, RobotId, SourceId};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// The local Agent (loopback).
    Live,
    /// An Agent on a remote robot, or foxglove_bridge.
    Remote,
    /// A local MCAP or rosbag2 file.
    File,
    /// A recording on an Agent, read by byte ranges.
    RemoteFile,
    /// An Agent's system metrics and Topic statistics.
    Metrics,
    /// A WASM plugin.
    Plugin,
}

/// What a data source can do (spec §8.2 "能力").
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceCapability {
    Subscribe,
    RateLimit,
    Qos,
    /// Parameters, publishing and Service calls.
    Write,
    Record,
    Metrics,
    Seek,
    PlaybackRate,
    TimeRange,
    IndexedQuery,
}

/// A data source as the Data Engine knows it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DataSourceInfo {
    pub id: SourceId,
    pub kind: SourceKind,
    /// `None` for sources not tied to one robot (a file of several robots, a plugin).
    pub robot_id: Option<RobotId>,
    pub clock_domain: ClockDomainId,
    pub capabilities: BTreeSet<SourceCapability>,
}

impl DataSourceInfo {
    /// A local file (spec §8.2 File Source): its own clock domain, no robot, and what files
    /// can do.
    pub fn file(id: SourceId) -> DataSourceInfo {
        DataSourceInfo {
            clock_domain: ClockDomainId::new(id.as_str()),
            id,
            kind: SourceKind::File,
            robot_id: None,
            capabilities: [
                SourceCapability::Seek,
                SourceCapability::PlaybackRate,
                SourceCapability::TimeRange,
                SourceCapability::IndexedQuery,
            ]
            .into(),
        }
    }

    pub fn can(&self, capability: SourceCapability) -> bool {
        self.capabilities.contains(&capability)
    }
}
