//! GraphService (spec §10.1): every connection's Graph, its relations and QoS, built from
//! what ConnectionService fetched; and the Node / Topic list services on top of it.
//!
//! ConnectionService owns the Graph I/O, because its state machine depends on it (§13.4:
//! `Syncing` takes the snapshot, then `Live`; `RESYNC_REQUIRED` goes back to `Syncing`).
//! It emits `connection.graph_changed` at most once per batch of deltas; this service then
//! reads the snapshot (shared, not copied) and rebuilds that connection's model.

mod lists;
mod model;

use std::collections::BTreeMap;

use crate::broker::{Event, Interface, Service, ServiceContext, ServiceDescriptor, ServiceRef};
use crate::error::ErrorInfo;
use crate::interfaces::connection::{ConnectionRemoved, ConnectionService, ConnectionStateChanged, GraphChanged};
use crate::interfaces::graph::{
    GraphService, GraphSource, GraphUpdated, NodeDetail, NodeEntry, NodeKey, ServiceEntry, ServiceKind, TopicDetail, TopicEntry, TopicKey,
};
use crate::model::{Provider, RobotId, ServiceId, SourceId};
use model::SourceGraph;

pub use lists::{GraphFilter, GraphList, ListKind, NodeListService, NodeSort, Nodes, SortOrder, TopicListService, TopicSort, Topics};

/// The descriptor to register [`GraphServiceImpl`] under.
pub fn descriptor() -> ServiceDescriptor {
    ServiceDescriptor {
        id: ServiceId::new("graph"),
        interface: <dyn GraphService>::id(),
        provider: Provider::Builtin,
        requires: vec![],
        depends_on: vec![<dyn ConnectionService>::id()],
    }
}

#[derive(Default)]
pub struct GraphServiceImpl {
    ctx: Option<ServiceContext>,
    connections: Option<ServiceRef<dyn ConnectionService>>,
    sources: BTreeMap<SourceId, SourceGraph>,
    revision: u64,
}

impl GraphServiceImpl {
    pub fn new() -> GraphServiceImpl {
        GraphServiceImpl::default()
    }

    /// Reads the connection's state and Graph again.
    fn sync(&mut self, source: &SourceId) {
        let Some(connections) = &self.connections else { return };
        let Ok(found) = connections.call(|c, _| c.connection(source).map(|info| (info, c.graph(source)))) else { return };
        let updated = match found {
            None => self.sources.remove(source).is_some(),
            Some((info, graph)) => {
                let previous = self.sources.get(source);
                let robot = info
                    .welcome
                    .map(|w| w.robot_id)
                    .or_else(|| previous.map(|p| p.robot.clone()))
                    .unwrap_or_else(|| RobotId::new(source.as_str()));
                let built = match graph {
                    // Built and dropped right away: ConnectionService applies the next
                    // delta in place when nobody else holds the snapshot.
                    Some(graph) => Some(SourceGraph::build(robot, info.state, &graph)),
                    None => previous.cloned().map(|mut p| {
                        p.state = info.state;
                        p
                    }),
                };
                match built {
                    Some(built) if previous != Some(&built) => {
                        self.sources.insert(source.clone(), built);
                        true
                    }
                    _ => false,
                }
            }
        };
        if updated {
            self.revision += 1;
            if let Some(ctx) = &self.ctx {
                ctx.emit(GraphUpdated { source: source.clone(), revision: self.revision });
            }
        }
    }
}

impl Service for GraphServiceImpl {
    fn start(&mut self, ctx: &ServiceContext) -> Result<(), ErrorInfo> {
        let connections: ServiceRef<dyn ConnectionService> = ctx.get(&<dyn ConnectionService>::id()).map_err(ErrorInfo::from)?;
        for pattern in ["connection.state_changed", "connection.graph_changed", "connection.removed"] {
            ctx.subscribe(pattern);
        }
        let existing: Vec<SourceId> =
            connections.call(|c, _| c.connections().into_iter().map(|i| i.source_id).collect()).map_err(ErrorInfo::from)?;
        self.ctx = Some(ctx.clone());
        self.connections = Some(connections);
        for source in existing {
            self.sync(&source);
        }
        Ok(())
    }

    fn stop(&mut self) {
        self.connections = None;
    }

    fn on_event(&mut self, event: &Event) {
        let source = if let Some(e) = event.data::<ConnectionStateChanged>() {
            e.source.clone()
        } else if let Some(e) = event.data::<GraphChanged>() {
            e.source.clone()
        } else if let Some(e) = event.data::<ConnectionRemoved>() {
            e.source.clone()
        } else {
            return;
        };
        self.sync(&source);
    }
}

impl GraphService for GraphServiceImpl {
    fn revision(&self) -> u64 {
        self.revision
    }

    fn sources(&self) -> Vec<GraphSource> {
        self.sources.iter().map(|(source, graph)| graph.info(source)).collect()
    }

    fn nodes(&self) -> Vec<NodeEntry> {
        self.sources.iter().flat_map(|(source, graph)| graph.nodes(source)).collect()
    }

    fn topics(&self) -> Vec<TopicEntry> {
        self.sources.iter().flat_map(|(source, graph)| graph.topics(source)).collect()
    }

    fn services(&self) -> Vec<ServiceEntry> {
        self.sources.iter().flat_map(|(source, graph)| graph.servers(source, ServiceKind::Service)).collect()
    }

    fn actions(&self) -> Vec<ServiceEntry> {
        self.sources.iter().flat_map(|(source, graph)| graph.servers(source, ServiceKind::Action)).collect()
    }

    fn node(&self, key: &NodeKey) -> Option<NodeDetail> {
        self.sources.get(&key.source)?.node(key)
    }

    fn topic(&self, key: &TopicKey) -> Option<TopicDetail> {
        self.sources.get(&key.source)?.topic(key)
    }
}
