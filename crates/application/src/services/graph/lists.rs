//! `NodeListService` and `TopicListService` (spec §13.3): filtered, sorted views of
//! GraphService for list views (Qt models, the CLI).
//!
//! A list belongs to its view (each view has its own filter and sort), so it is not a
//! Broker service; it reaches GraphService through a [`ServiceRef`]. Once per frame the
//! adapter calls [`GraphList::tick`]: if the Graph's revision, the filter or the sort
//! changed, the rows are recomputed and the difference is applied in one go
//! ([`sorted`](crate::list::sorted): a few removal, insertion and change runs, or a Reset
//! when the sort changed or the runs are too many). Rows of a connection that is down
//! stay, marked `connected: false`; the next snapshot only changes what really changed.

use std::cmp::Ordering;
use std::marker::PhantomData;

use crate::broker::ServiceRef;
use crate::interfaces::graph::{GraphService, NodeEntry, TopicEntry};
use crate::list::sorted::{self, Plan};
use crate::list::ListOps;
use crate::model::SourceId;

/// Which rows a list shows.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GraphFilter {
    /// Case-insensitive substring of the name (topics: or the type); empty matches all.
    pub text: String,
    /// Only this connection.
    pub source: Option<SourceId>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum SortOrder {
    #[default]
    Ascending,
    Descending,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum NodeSort {
    /// Name, then connection.
    #[default]
    Name,
    /// Robot ID, then connection and name.
    Robot,
    /// Conflicting names first, then name.
    Conflict,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum TopicSort {
    /// Name, then type, then robot.
    #[default]
    Name,
    Robot,
    Type,
    Publishers,
    Subscribers,
}

/// What a Graph list lists.
pub trait ListKind {
    type Row: Clone + PartialEq;
    type Sort: Copy + PartialEq + Default;
    fn fetch(graph: &dyn GraphService) -> Vec<Self::Row>;
    /// `needle` is lowercase and not empty.
    fn matches(row: &Self::Row, needle: &str) -> bool;
    fn source(row: &Self::Row) -> &SourceId;
    /// A total order: `Equal` only for the same entity.
    fn compare(a: &Self::Row, b: &Self::Row, sort: Self::Sort) -> Ordering;
}

pub struct Nodes;
pub struct Topics;

fn contains_lowercase(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(needle)
}

impl ListKind for Nodes {
    type Row = NodeEntry;
    type Sort = NodeSort;

    fn fetch(graph: &dyn GraphService) -> Vec<NodeEntry> {
        graph.nodes()
    }

    fn matches(row: &NodeEntry, needle: &str) -> bool {
        contains_lowercase(&row.key.name, needle)
    }

    fn source(row: &NodeEntry) -> &SourceId {
        &row.key.source
    }

    fn compare(a: &NodeEntry, b: &NodeEntry, sort: NodeSort) -> Ordering {
        let by_name = || a.key.name.cmp(&b.key.name).then_with(|| a.key.source.cmp(&b.key.source));
        match sort {
            NodeSort::Name => by_name(),
            NodeSort::Robot => a.robot.cmp(&b.robot).then_with(|| a.key.cmp(&b.key)),
            NodeSort::Conflict => b.conflict().cmp(&a.conflict()).then_with(by_name),
        }
    }
}

impl ListKind for Topics {
    type Row = TopicEntry;
    type Sort = TopicSort;

    fn fetch(graph: &dyn GraphService) -> Vec<TopicEntry> {
        graph.topics()
    }

    fn matches(row: &TopicEntry, needle: &str) -> bool {
        contains_lowercase(&row.key.name, needle) || contains_lowercase(&row.key.type_name, needle)
    }

    fn source(row: &TopicEntry) -> &SourceId {
        &row.key.source
    }

    fn compare(a: &TopicEntry, b: &TopicEntry, sort: TopicSort) -> Ordering {
        let (ka, kb) = (&a.key, &b.key);
        let by_name = || ka.name.cmp(&kb.name).then_with(|| ka.type_name.cmp(&kb.type_name)).then_with(|| ka.source.cmp(&kb.source));
        match sort {
            TopicSort::Name => by_name(),
            TopicSort::Robot => a.robot.cmp(&b.robot).then_with(|| ka.cmp(kb)),
            TopicSort::Type => ka.type_name.cmp(&kb.type_name).then_with(by_name),
            TopicSort::Publishers => a.publishers.cmp(&b.publishers).then_with(by_name),
            TopicSort::Subscribers => a.subscribers.cmp(&b.subscribers).then_with(by_name),
        }
    }
}

/// A filtered, sorted Graph list; see the module documentation.
pub struct GraphList<K: ListKind> {
    graph: ServiceRef<dyn GraphService>,
    filter: GraphFilter,
    sort: K::Sort,
    order: SortOrder,
    /// The Graph revision the rows show; `None` forces a recomputation.
    shown: Option<u64>,
    /// The order changed: the next update is a Reset.
    reorder: bool,
    rows: Vec<K::Row>,
    kind: PhantomData<K>,
}

pub type NodeListService = GraphList<Nodes>;
pub type TopicListService = GraphList<Topics>;

impl<K: ListKind> GraphList<K> {
    /// An empty list; the first [`tick`](Self::tick) fills it.
    pub fn new(graph: ServiceRef<dyn GraphService>) -> GraphList<K> {
        GraphList {
            graph,
            filter: GraphFilter::default(),
            sort: K::Sort::default(),
            order: SortOrder::default(),
            shown: None,
            reorder: false,
            rows: Vec::new(),
            kind: PhantomData,
        }
    }

    pub fn rows(&self) -> &[K::Row] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn row(&self, index: usize) -> Option<&K::Row> {
        self.rows.get(index)
    }

    pub fn filter(&self) -> &GraphFilter {
        &self.filter
    }

    /// Applies with the next tick (rows matching before and after stay put).
    pub fn set_filter(&mut self, filter: GraphFilter) {
        if self.filter != filter {
            self.filter = filter;
            self.shown = None;
        }
    }

    pub fn sort(&self) -> (K::Sort, SortOrder) {
        (self.sort, self.order)
    }

    /// Applies with the next tick, as a Reset.
    pub fn set_sort(&mut self, sort: K::Sort, order: SortOrder) {
        if (self.sort, self.order) != (sort, order) {
            (self.sort, self.order) = (sort, order);
            self.shown = None;
            self.reorder = true;
        }
    }

    fn compare(&self, a: &K::Row, b: &K::Row) -> Ordering {
        let ordering = K::compare(a, b, self.sort);
        match self.order {
            SortOrder::Ascending => ordering,
            SortOrder::Descending => ordering.reverse(),
        }
    }

    /// The rows for the current Graph, filter and sort, and the revision they show; `None`
    /// if nothing changed (or GraphService is not available). Read-only.
    pub fn plan(&self) -> Option<(Plan<K::Row>, u64)> {
        let (revision, rows) = self
            .graph
            .call(|graph, _| {
                let revision = graph.revision();
                (revision, (self.shown != Some(revision)).then(|| K::fetch(graph)))
            })
            .ok()?;
        let mut rows = rows?;
        let needle = self.filter.text.to_lowercase();
        rows.retain(|row| {
            self.filter.source.as_ref().is_none_or(|s| s == K::source(row)) && (needle.is_empty() || K::matches(row, &needle))
        });
        rows.sort_by(|a, b| self.compare(a, b));
        Some((sorted::plan(&self.rows, rows, |a, b| self.compare(a, b), self.reorder), revision))
    }

    /// Once per frame: shows what changed since the last tick in one go.
    pub fn tick(ops: &mut impl ListOps<GraphList<K>>) {
        let Some((plan, revision)) = ops.service().plan() else { return };
        sorted::apply(ops, plan, |list| &mut list.rows);
        ops.mutate(&mut |list| {
            list.shown = Some(revision);
            list.reorder = false;
        });
    }
}
