//! The built-in Panels' logic (spec §11.1, §11.3): what a Panel shows, bound and shaped in
//! Core; the views (Qt list models, the CLI) only show rows and forward the user's choices.
//!
//! - [`TopicPanelService`] (Topic / Raw Messages): one topic's decoded messages as they
//!   arrive, with a [`ValueTree`] for one of them.
//! - [`GraphPanelService`] (Graph): Node ↔ Topic / Service / Action relations as a tree list.
//!
//! A Panel belongs to its view (each has its own binding, selection and expansion), so it is
//! not a Broker service: it reaches the services it uses through [`ServiceRef`](crate::broker::ServiceRef)s
//! taken from the Broker. Its lists change once per frame, in its `tick`. The Panel
//! system (registry, instances, layout) comes with PanelService (P5).

mod graph;
mod topic;
mod value;

pub use graph::{GraphKey, GraphPanelService, GraphRow, GraphRowKind, GraphView};
pub use topic::{MessageRow, TopicBinding, TopicPanelLimits, TopicPanelService, TopicPanelStatus};
pub use value::{approx_bytes, summary, ValueRow, ValueTree, MAX_TREE_ROWS, SUMMARY_CHARS};
