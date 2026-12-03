//! The Panel model (spec §11.2).

use ros2studio_domain::msgdef::FieldPath;
use serde::{Deserialize, Serialize};

use super::ids::{PanelInstanceId, PluginId, SourceId};
use super::security::Capability;

/// Who provides a Panel type (or a service, spec §5.1).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Builtin,
    Plugin(PluginId),
}

/// A data input of a Panel type.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PanelDataPort {
    pub name: String,
    /// Accepted message types (`sensor_msgs/msg/Image`); empty accepts any type.
    pub accepts: Vec<String>,
    /// The rate the Panel needs; feeds the subscription's `max_rate_hz` (spec §8.8).
    pub max_rate_hz: Option<f64>,
}

/// A Panel type (spec §11.2).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PanelDefinition {
    pub type_id: String,
    pub version: String,
    pub provider: Provider,
    pub config_schema: serde_json::Value,
    pub data_ports: Vec<PanelDataPort>,
    pub requires: Vec<Capability>,
}

/// A Panel on screen (spec §11.2); saved in the workspace without its `state`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PanelInstance {
    pub id: PanelInstanceId,
    pub type_id: String,
    pub config: serde_json::Value,
    pub bindings: Vec<PanelBinding>,
    #[serde(skip)]
    pub state: PanelState,
}

/// Port → data source + topic + field path.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PanelBinding {
    pub port: String,
    pub source: SourceId,
    pub topic: String,
    /// `None` binds the whole message.
    #[serde(default, with = "field_path_text")]
    pub field: Option<FieldPath>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum PanelState {
    #[default]
    Created,
    /// Visible: its bindings hold subscriptions.
    Active,
    /// Not visible: subscriptions released.
    Suspended,
    /// Its binding or type failed; other Panels are unaffected.
    Error,
    Disposed,
}

/// Field paths are stored as their text (`pose.position.x`).
mod field_path_text {
    use ros2studio_domain::msgdef::FieldPath;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(path: &Option<FieldPath>, serializer: S) -> Result<S::Ok, S::Error> {
        match path {
            Some(path) => serializer.collect_str(path),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<FieldPath>, D::Error> {
        Option::<String>::deserialize(deserializer)?.map(|text| FieldPath::parse(&text).map_err(serde::de::Error::custom)).transpose()
    }
}
