//! What a workspace saves (spec §13.1). The JSON file is read and written by the
//! [`WorkspaceStore`](crate::port::WorkspaceStore); versioning and migration belong to
//! the WorkspaceService (P5-02).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::ids::{PluginId, SourceId};
use super::message::TimeAxis;
use super::panel::{PanelInstance, Provider};
use super::security::SecretRef;

/// The current `schema_version` of workspace files.
pub const WORKSPACE_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Workspace {
    pub schema_version: u32,
    /// The Panel types the instances use, with versions (plugin Panels included).
    pub panel_types: Vec<PanelTypeRef>,
    pub panels: Vec<PanelInstance>,
    /// Docks, tabs, sizes, order, dashboards; shaped by the desktop's layout (P5-02).
    pub layout: serde_json::Value,
    pub sources: Vec<SourceConfig>,
    pub timeline: Option<TimelineSettings>,
    /// User-added or changed monitor rules and mute states (shaped by P6-02).
    pub monitor_rules: Vec<serde_json::Value>,
    pub plugins: Vec<PluginSetting>,
}

impl Default for Workspace {
    fn default() -> Workspace {
        Workspace {
            schema_version: WORKSPACE_SCHEMA_VERSION,
            panel_types: Vec::new(),
            panels: Vec::new(),
            layout: serde_json::Value::Null,
            sources: Vec::new(),
            timeline: None,
            monitor_rules: Vec::new(),
            plugins: Vec::new(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct PanelTypeRef {
    pub type_id: String,
    pub version: String,
    pub provider: Provider,
}

/// How to open a data source again. Tokens are not here, only their keychain reference.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceConfig {
    Agent {
        id: SourceId,
        /// `http(s)://host:port`.
        address: String,
        tls: Option<TlsConfig>,
        token: Option<SecretRef>,
        #[serde(default)]
        clock_offset_ns: i64,
    },
    Foxglove {
        id: SourceId,
        /// `ws(s)://host:port`.
        url: String,
        /// Writes are off unless the user turns them on for this connection (spec §6.9).
        #[serde(default)]
        writes_enabled: bool,
    },
    File {
        id: SourceId,
        path: PathBuf,
        #[serde(default)]
        clock_offset_ns: i64,
    },
}

impl SourceConfig {
    pub fn id(&self) -> &SourceId {
        match self {
            SourceConfig::Agent { id, .. } | SourceConfig::Foxglove { id, .. } | SourceConfig::File { id, .. } => id,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TlsConfig {
    /// SHA-256 fingerprint of a self-signed certificate the user trusted (spec §14.2).
    pub pinned_fingerprint: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct TimelineSettings {
    pub axis: TimeAxis,
    pub playback_position_ns: Option<i64>,
    pub speed: f64,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PluginSetting {
    pub id: PluginId,
    pub enabled: bool,
    pub config: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ids::{NumericId, PanelInstanceId};
    use crate::model::panel::{PanelBinding, PanelState};
    use ros2studio_domain::msgdef::FieldPath;

    #[test]
    fn workspaces_round_trip_through_json() {
        let workspace = Workspace {
            panel_types: vec![PanelTypeRef { type_id: "plot".into(), version: "1.0".into(), provider: Provider::Builtin }],
            panels: vec![PanelInstance {
                id: PanelInstanceId::from_raw(1),
                type_id: "plot".into(),
                config: serde_json::json!({ "title": "odom x" }),
                bindings: vec![PanelBinding {
                    port: "series".into(),
                    source: SourceId::new("agent:robot1"),
                    topic: "/odom".into(),
                    field: Some(FieldPath::parse("pose.pose.position.x").unwrap()),
                }],
                state: PanelState::Active,
            }],
            sources: vec![
                SourceConfig::Agent {
                    id: SourceId::new("agent:robot1"),
                    address: "https://10.0.0.5:7600".into(),
                    tls: Some(TlsConfig { pinned_fingerprint: None }),
                    token: Some(SecretRef::new("ros2studio/robot1")),
                    clock_offset_ns: 0,
                },
                SourceConfig::File { id: SourceId::new("file:run3"), path: "/data/run3.mcap".into(), clock_offset_ns: -5 },
            ],
            timeline: Some(TimelineSettings { axis: TimeAxis::Header, playback_position_ns: Some(42), speed: 2.0 }),
            ..Workspace::default()
        };
        let json = serde_json::to_string_pretty(&workspace).unwrap();
        assert!(json.contains("\"field\": \"pose.pose.position.x\""));
        assert!(json.contains("\"kind\": \"agent\"") && json.contains("\"token\": \"ros2studio/robot1\""));
        assert!(!json.contains("state"), "runtime Panel state is not saved");
        let back: Workspace = serde_json::from_str(&json).unwrap();
        // Everything survives except the runtime state, which starts over.
        let mut expected = workspace;
        expected.panels[0].state = PanelState::Created;
        assert_eq!(back, expected);
        assert_eq!(back.sources[1].id().as_str(), "file:run3");
    }

    #[test]
    fn invalid_field_paths_are_rejected_on_load() {
        let json = r#"{"port":"p","source":"s","topic":"/t","field":"a..b"}"#;
        assert!(serde_json::from_str::<PanelBinding>(json).is_err());
        let json = r#"{"port":"p","source":"s","topic":"/t"}"#;
        assert_eq!(serde_json::from_str::<PanelBinding>(json).unwrap().field, None);
    }
}
