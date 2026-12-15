//! Core domain model shared by the services (spec §8.1–§8.3, §11.2, §13.1, §5.4).

mod ids;
mod message;
mod panel;
mod security;
mod source;
mod workspace;

pub use ids::{
    ClockDomainId, CorrelationId, EventId, IdAllocator, ListenerId, NumericId, OpId, PanelInstanceId, PluginId, RobotId, ServiceId,
    SourceId, StreamId, SubscriptionId, TopicLinkId,
};
pub use message::{MessageEnvelope, TimeAxis, TimeRange, TimelineMode};
pub use panel::{PanelBinding, PanelDataPort, PanelDefinition, PanelInstance, PanelState, Provider};
pub use security::{Capability, InvalidCapability, Principal, Secret, SecretRef};
pub use source::{DataSourceInfo, SourceCapability, SourceKind};
pub use workspace::{PanelTypeRef, PluginSetting, SourceConfig, TimelineSettings, TlsConfig, Workspace, WORKSPACE_SCHEMA_VERSION};
