//! The Qt adapters of the built-in Panels (spec §11.1, §13.3): `TopicPanelModel` (the
//! message rows of `TopicPanelService`), `ValueTreeModel` (a `ValueTree`) and
//! `GraphPanelModel` (`GraphPanelService`). Forwarding only: the QML calls go to the
//! Panel's logic in Core, which changes its lists once per frame in `tick`; the status
//! follows as properties after the rows.
//!
//! The value tree is its own model, so it cannot reach the Topic Panel's service directly:
//! each `TopicPanelModel` has an opaque `handle`, under which it leaves the message its value
//! tree should show (`TopicPanelService::shown`) after every tick; a `ValueTreeModel` whose
//! `panel` is that handle picks it up in its own tick (spec §11.1: large data by opaque ID).

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qvariant.h");
        type QVariant = cxx_qt_lib::QVariant;
        include!("cxx-qt-lib/qmodelindex.h");
        type QModelIndex = cxx_qt_lib::QModelIndex;
        include!("cxx-qt-lib/qhash.h");
        type QHash_i32_QByteArray = cxx_qt_lib::QHash<cxx_qt_lib::QHashPair_i32_QByteArray>;
        include!("cxx-qt-lib/qvector.h");
        type QVector_i32 = cxx_qt_lib::QVector<i32>;
    }

    // Declared as a QObject (`#[qobject]`) only in connection_controller.rs (see there).
    unsafe extern "C++" {
        include!(<QtCore/QAbstractListModel>);
        type QAbstractListModel;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[base = QAbstractListModel]
        #[qproperty(i32, count)]
        /// The binding; empty when unbound.
        #[qproperty(QString, source_id, cxx_name = "sourceId")]
        #[qproperty(QString, topic)]
        /// The type of the last message.
        #[qproperty(QString, type_name, cxx_name = "typeName")]
        /// The source has an Agent session (otherwise the rows are the last data seen).
        #[qproperty(bool, online)]
        /// The stream is open (it closes when the connection is removed).
        #[qproperty(bool, open)]
        #[qproperty(bool, paused)]
        #[qproperty(f64, rate_hz, cxx_name = "rateHz")]
        #[qproperty(i64, received)]
        #[qproperty(i64, agent_dropped, cxx_name = "agentDropped")]
        #[qproperty(i64, studio_dropped, cxx_name = "studioDropped")]
        /// Why the Agent subscription is stopped; empty when it runs.
        #[qproperty(QString, stream_error, cxx_name = "streamError")]
        #[qproperty(bool, retrying)]
        /// Why the last call failed; empty when it succeeded.
        #[qproperty(QString, error_string, cxx_name = "errorString")]
        /// Opaque, fixed for the object's life; a `ValueTreeModel` with this `panel` shows this
        /// panel's message.
        #[qproperty(i32, handle, READ, CONSTANT)]
        type TopicPanelModel = super::TopicPanelModelRust;

        #[qobject]
        #[qml_element]
        #[base = QAbstractListModel]
        #[qproperty(i32, count)]
        /// The `handle` of the Topic Panel whose message is shown.
        #[qproperty(i32, panel)]
        type ValueTreeModel = super::ValueTreeModelRust;

        #[qobject]
        #[qml_element]
        #[base = QAbstractListModel]
        #[qproperty(i32, count)]
        type GraphPanelModel = super::GraphPanelModelRust;
    }

    extern "RustQt" {
        #[inherit]
        #[cxx_name = "beginInsertRows"]
        unsafe fn begin_insert_rows(self: Pin<&mut TopicPanelModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endInsertRows"]
        unsafe fn end_insert_rows(self: Pin<&mut TopicPanelModel>);
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        unsafe fn begin_remove_rows(self: Pin<&mut TopicPanelModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        unsafe fn end_remove_rows(self: Pin<&mut TopicPanelModel>);
        #[inherit]
        #[cxx_name = "beginResetModel"]
        unsafe fn begin_reset_model(self: Pin<&mut TopicPanelModel>);
        #[inherit]
        #[cxx_name = "endResetModel"]
        unsafe fn end_reset_model(self: Pin<&mut TopicPanelModel>);

        #[inherit]
        #[cxx_name = "beginInsertRows"]
        unsafe fn begin_insert_rows(self: Pin<&mut ValueTreeModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endInsertRows"]
        unsafe fn end_insert_rows(self: Pin<&mut ValueTreeModel>);
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        unsafe fn begin_remove_rows(self: Pin<&mut ValueTreeModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        unsafe fn end_remove_rows(self: Pin<&mut ValueTreeModel>);
        #[inherit]
        #[cxx_name = "beginResetModel"]
        unsafe fn begin_reset_model(self: Pin<&mut ValueTreeModel>);
        #[inherit]
        #[cxx_name = "endResetModel"]
        unsafe fn end_reset_model(self: Pin<&mut ValueTreeModel>);

        #[inherit]
        #[cxx_name = "beginInsertRows"]
        unsafe fn begin_insert_rows(self: Pin<&mut GraphPanelModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endInsertRows"]
        unsafe fn end_insert_rows(self: Pin<&mut GraphPanelModel>);
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        unsafe fn begin_remove_rows(self: Pin<&mut GraphPanelModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        unsafe fn end_remove_rows(self: Pin<&mut GraphPanelModel>);
        #[inherit]
        #[cxx_name = "beginResetModel"]
        unsafe fn begin_reset_model(self: Pin<&mut GraphPanelModel>);
        #[inherit]
        #[cxx_name = "endResetModel"]
        unsafe fn end_reset_model(self: Pin<&mut GraphPanelModel>);
    }

    unsafe extern "RustQt" {
        #[inherit]
        fn index(self: &TopicPanelModel, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;
        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(self: Pin<&mut TopicPanelModel>, top_left: &QModelIndex, bottom_right: &QModelIndex, roles: &QVector_i32);

        #[inherit]
        fn index(self: &ValueTreeModel, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;
        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(self: Pin<&mut ValueTreeModel>, top_left: &QModelIndex, bottom_right: &QModelIndex, roles: &QVector_i32);

        #[inherit]
        fn index(self: &GraphPanelModel, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;
        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(self: Pin<&mut GraphPanelModel>, top_left: &QModelIndex, bottom_right: &QModelIndex, roles: &QVector_i32);
    }

    extern "RustQt" {
        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &TopicPanelModel, parent: &QModelIndex) -> i32;
        #[cxx_override]
        fn data(self: &TopicPanelModel, index: &QModelIndex, role: i32) -> QVariant;
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &TopicPanelModel) -> QHash_i32_QByteArray;

        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &ValueTreeModel, parent: &QModelIndex) -> i32;
        #[cxx_override]
        fn data(self: &ValueTreeModel, index: &QModelIndex, role: i32) -> QVariant;
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &ValueTreeModel) -> QHash_i32_QByteArray;

        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &GraphPanelModel, parent: &QModelIndex) -> i32;
        #[cxx_override]
        fn data(self: &GraphPanelModel, index: &QModelIndex, role: i32) -> QVariant;
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &GraphPanelModel) -> QHash_i32_QByteArray;
    }

    extern "RustQt" {
        /// Shows `topic` of `sourceId` (its rows start with its next message); `false` (and
        /// `errorString`) if the topic cannot be subscribed.
        #[qinvokable]
        fn bind(self: Pin<&mut TopicPanelModel>, source_id: &QString, topic: &QString) -> bool;
        #[qinvokable]
        fn unbind(self: Pin<&mut TopicPanelModel>);
        #[qinvokable]
        fn pause(self: Pin<&mut TopicPanelModel>);
        #[qinvokable]
        fn resume(self: Pin<&mut TopicPanelModel>);
        /// Forgets the rows so far; the topic stays bound.
        #[qinvokable]
        fn clear(self: Pin<&mut TopicPanelModel>);
        /// The value tree shows row `row`; -1 follows the newest message.
        #[qinvokable]
        fn select(self: Pin<&mut TopicPanelModel>, row: i32);
        /// Once per frame (the frame timer in Main.qml), before the value tree's.
        #[qinvokable]
        fn tick(self: Pin<&mut TopicPanelModel>);

        #[qinvokable]
        fn toggle(self: Pin<&mut ValueTreeModel>, row: i32);
        #[qinvokable]
        #[cxx_name = "expandAll"]
        fn expand_all(self: Pin<&mut ValueTreeModel>);
        #[qinvokable]
        #[cxx_name = "collapseAll"]
        fn collapse_all(self: Pin<&mut ValueTreeModel>);
        #[qinvokable]
        fn tick(self: Pin<&mut ValueTreeModel>);

        /// `nodes`, `topics`, `services` or `actions`; anything else shows nodes.
        #[qinvokable]
        #[cxx_name = "setView"]
        fn set_view(self: Pin<&mut GraphPanelModel>, view: &QString);
        /// Case-insensitive part of a root's name (topics: or type); empty shows all.
        #[qinvokable]
        #[cxx_name = "setFilter"]
        fn set_filter(self: Pin<&mut GraphPanelModel>, text: &QString);
        /// Only this connection's rows; empty: every connection.
        #[qinvokable]
        #[cxx_name = "setSource"]
        fn set_source(self: Pin<&mut GraphPanelModel>, source_id: &QString);
        #[qinvokable]
        fn toggle(self: Pin<&mut GraphPanelModel>, row: i32);
        #[qinvokable]
        #[cxx_name = "expandAll"]
        fn expand_all(self: Pin<&mut GraphPanelModel>);
        #[qinvokable]
        #[cxx_name = "collapseAll"]
        fn collapse_all(self: Pin<&mut GraphPanelModel>);
        #[qinvokable]
        fn tick(self: Pin<&mut GraphPanelModel>);
    }
}

use core::pin::Pin;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

use cxx_qt::CxxQtType;
use cxx_qt_lib::{QHash, QHashPair_i32_QByteArray, QModelIndex, QString, QVariant};
use ros2studio_application::error::ErrorInfo;
use ros2studio_application::model::SourceId;
use ros2studio_application::services::panels::{
    GraphPanelService, GraphRowKind, GraphView, TopicPanelLimits, TopicPanelService, ValueTree,
};
use ros2studio_domain::cdr::DecodedMessage;

use crate::list_model::{self, clamp, qt_list_ops};
use crate::studio::{self, StudioError};

/// Array items a value tree shows before one row for the rest.
const ARRAY_ITEMS: usize = 16;

const TOPIC_ROLES: [&str; 3] = ["number", "timeMs", "summary"];
const VALUE_ROLES: [&str; 6] = ["name", "value", "typeName", "depth", "expandable", "expanded"];
const GRAPH_ROLES: [&str; 11] =
    ["label", "detail", "kind", "sourceId", "robot", "typeName", "depth", "expandable", "expanded", "connected", "conflict"];

thread_local! {
    /// The message each Topic Panel's value tree shows, by panel handle.
    static SHOWN: RefCell<HashMap<i32, Arc<DecodedMessage>>> = RefCell::new(HashMap::new());
}

static NEXT_HANDLE: AtomicI32 = AtomicI32::new(1);

fn qs(s: &str) -> QString {
    QString::from(s)
}

fn index_of(index: &QModelIndex) -> Option<usize> {
    usize::try_from(index.row()).ok()
}

fn row_index(row: i32) -> Option<usize> {
    usize::try_from(row).ok()
}

fn counter(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

pub struct TopicPanelModelRust {
    count: i32,
    source_id: QString,
    topic: QString,
    type_name: QString,
    online: bool,
    open: bool,
    paused: bool,
    rate_hz: f64,
    received: i64,
    agent_dropped: i64,
    studio_dropped: i64,
    stream_error: QString,
    retrying: bool,
    error_string: QString,
    handle: i32,
    panel: Option<TopicPanelService>,
}

impl Default for TopicPanelModelRust {
    fn default() -> TopicPanelModelRust {
        TopicPanelModelRust {
            count: 0,
            source_id: QString::default(),
            topic: QString::default(),
            type_name: QString::default(),
            online: false,
            open: false,
            paused: false,
            rate_hz: 0.0,
            received: 0,
            agent_dropped: 0,
            studio_dropped: 0,
            stream_error: QString::default(),
            retrying: false,
            error_string: QString::default(),
            handle: NEXT_HANDLE.fetch_add(1, Ordering::Relaxed),
            panel: None,
        }
    }
}

impl Drop for TopicPanelModelRust {
    fn drop(&mut self) {
        let handle = self.handle;
        // The thread-local may be gone already when the thread ends.
        let _ = SHOWN.try_with(|shown| shown.borrow_mut().remove(&handle));
    }
}

#[derive(Default)]
pub struct ValueTreeModelRust {
    count: i32,
    panel: i32,
    tree: Option<ValueTree>,
}

#[derive(Default)]
pub struct GraphPanelModelRust {
    count: i32,
    view: GraphView,
    panel: Option<GraphPanelService>,
}

qt_list_ops!(TopicOps, qobject::TopicPanelModel, TopicPanelService, panel);
qt_list_ops!(ValueOps, qobject::ValueTreeModel, ValueTree, tree);
qt_list_ops!(GraphOps, qobject::GraphPanelModel, GraphPanelService, panel);

impl qobject::TopicPanelModel {
    /// The panel, created on first use (the studio is installed before QML loads). Its
    /// stream needs no wake: the frame timer ticks every panel.
    fn panel_mut(self: Pin<&mut Self>) -> Option<&mut TopicPanelService> {
        let rust = self.rust_mut().get_mut();
        if rust.panel.is_none() {
            let studio = studio::current()?;
            rust.panel = Some(TopicPanelService::new(studio.data.clone(), Arc::new(|| {}), TopicPanelLimits::default()));
        }
        rust.panel.as_mut()
    }

    fn row_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            return 0;
        }
        clamp(self.rust().panel.as_ref().map_or(0, |p| p.len() as u64))
    }

    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let row = index_of(index).and_then(|i| self.rust().panel.as_ref()?.row(i));
        match (row, list_model::role_index(role, TOPIC_ROLES.len())) {
            (Some(row), Some(0)) => QVariant::from(&counter(row.number)),
            (Some(row), Some(1)) => QVariant::from(&(row.message.timeline_time_ns as f64 / 1e6)),
            (Some(row), Some(2)) => QVariant::from(&qs(&row.summary())),
            _ => QVariant::default(),
        }
    }

    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        list_model::role_names(&TOPIC_ROLES)
    }

    fn bind(mut self: Pin<&mut Self>, source_id: &QString, topic: &QString) -> bool {
        let (source, topic) = (SourceId::new(String::from(source_id)), String::from(topic));
        let result: Result<(), ErrorInfo> = match self.as_mut().panel_mut() {
            Some(panel) => panel.bind(source, topic).map_err(ErrorInfo::from),
            None => Err(ErrorInfo::from(StudioError::NotRunning)),
        };
        self.as_mut().tick();
        let message = result.as_ref().err().map(ToString::to_string).unwrap_or_default();
        self.set_error_string(qs(&message));
        result.is_ok()
    }

    fn unbind(mut self: Pin<&mut Self>) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.unbind();
        }
        self.tick();
    }

    fn pause(mut self: Pin<&mut Self>) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.pause();
        }
        self.tick();
    }

    fn resume(mut self: Pin<&mut Self>) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.resume();
        }
        self.tick();
    }

    fn clear(mut self: Pin<&mut Self>) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.clear();
        }
        self.tick();
    }

    fn select(mut self: Pin<&mut Self>, row: i32) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.select(row_index(row));
        }
        self.publish_shown();
    }

    /// Leaves the message for the value tree under the handle.
    fn publish_shown(&self) {
        let handle = self.rust().handle;
        let shown = self.rust().panel.as_ref().and_then(|p| p.shown()).map(|m| Arc::clone(&m.value));
        SHOWN.with(|map| {
            let mut map = map.borrow_mut();
            match shown {
                Some(message) => map.insert(handle, message),
                None => map.remove(&handle),
            };
        });
    }

    /// The rows first (one commit), then the status properties.
    fn tick(mut self: Pin<&mut Self>) {
        let _ = self.as_mut().panel_mut();
        if self.rust().panel.is_some() {
            TopicPanelService::tick(&mut TopicOps(self.as_mut()));
        }
        self.publish_shown();
        let Some(panel) = self.rust().panel.as_ref() else { return };
        let count = clamp(panel.len() as u64);
        let (source, topic) = panel.binding().map(|b| (b.source.to_string(), b.topic.clone())).unwrap_or_default();
        let paused = panel.is_paused();
        let status = panel.status().clone();
        self.as_mut().set_count(count);
        if String::from(self.source_id()) != source {
            self.as_mut().set_source_id(qs(&source));
        }
        if String::from(self.topic()) != topic {
            self.as_mut().set_topic(qs(&topic));
        }
        let type_name = status.type_name.unwrap_or_default();
        if String::from(self.type_name()) != type_name {
            self.as_mut().set_type_name(qs(&type_name));
        }
        self.as_mut().set_online(status.online);
        self.as_mut().set_open(status.open);
        self.as_mut().set_paused(paused);
        self.as_mut().set_rate_hz(status.rate_hz);
        self.as_mut().set_received(counter(status.received));
        self.as_mut().set_agent_dropped(counter(status.agent_dropped));
        self.as_mut().set_studio_dropped(counter(status.studio_dropped));
        let error = status.error.map(|e| e.to_string()).unwrap_or_default();
        if String::from(self.stream_error()) != error {
            self.as_mut().set_stream_error(qs(&error));
        }
        self.set_retrying(status.retrying);
    }
}

impl qobject::ValueTreeModel {
    fn tree_mut(self: Pin<&mut Self>) -> &mut ValueTree {
        self.rust_mut().get_mut().tree.get_or_insert_with(|| ValueTree::new(ARRAY_ITEMS))
    }

    fn row_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            return 0;
        }
        clamp(self.rust().tree.as_ref().map_or(0, |t| t.len() as u64))
    }

    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let row = index_of(index).and_then(|i| self.rust().tree.as_ref()?.row(i));
        let Some(row) = row else { return QVariant::default() };
        match list_model::role_index(role, VALUE_ROLES.len()) {
            Some(0) => QVariant::from(&qs(&row.data.name)),
            Some(1) => QVariant::from(&qs(&row.data.value)),
            Some(2) => QVariant::from(&qs(&row.data.type_name)),
            Some(3) => QVariant::from(&clamp(row.depth() as u64)),
            Some(4) => QVariant::from(&row.expandable),
            Some(5) => QVariant::from(&row.expanded),
            _ => QVariant::default(),
        }
    }

    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        list_model::role_names(&VALUE_ROLES)
    }

    fn toggle(mut self: Pin<&mut Self>, row: i32) {
        if let Some(row) = row_index(row) {
            self.as_mut().tree_mut().toggle(row);
        }
        self.tick();
    }

    fn expand_all(mut self: Pin<&mut Self>) {
        self.as_mut().tree_mut().expand_all();
        self.tick();
    }

    fn collapse_all(mut self: Pin<&mut Self>) {
        self.as_mut().tree_mut().collapse_all();
        self.tick();
    }

    fn tick(mut self: Pin<&mut Self>) {
        let panel = self.rust().panel;
        let shown = SHOWN.with(|map| map.borrow().get(&panel).cloned());
        self.as_mut().tree_mut().set_message(shown);
        ValueTree::tick(&mut ValueOps(self.as_mut()));
        let count = clamp(self.rust().tree.as_ref().map_or(0, |t| t.len() as u64));
        self.set_count(count);
    }
}

fn graph_view(view: &str) -> GraphView {
    match view {
        "topics" => GraphView::Topics,
        "services" => GraphView::Services,
        "actions" => GraphView::Actions,
        _ => GraphView::Nodes,
    }
}

fn kind_name(kind: GraphRowKind) -> &'static str {
    match kind {
        GraphRowKind::Node => "node",
        GraphRowKind::Topic => "topic",
        GraphRowKind::Service => "service",
        GraphRowKind::Action => "action",
        GraphRowKind::Group => "group",
    }
}

impl qobject::GraphPanelModel {
    /// The panel, created on first use.
    fn panel_mut(self: Pin<&mut Self>) -> Option<&mut GraphPanelService> {
        let rust = self.rust_mut().get_mut();
        if rust.panel.is_none() {
            let studio = studio::current()?;
            let mut panel = GraphPanelService::new(studio.graph.clone());
            panel.set_view(rust.view);
            rust.panel = Some(panel);
        }
        rust.panel.as_mut()
    }

    fn row_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            return 0;
        }
        clamp(self.rust().panel.as_ref().map_or(0, |p| p.len() as u64))
    }

    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let row = index_of(index).and_then(|i| self.rust().panel.as_ref()?.row(i));
        let Some(row) = row else { return QVariant::default() };
        let d = &row.data;
        match list_model::role_index(role, GRAPH_ROLES.len()) {
            Some(0) => QVariant::from(&qs(&d.label)),
            Some(1) => QVariant::from(&qs(&d.detail)),
            Some(2) => QVariant::from(&qs(kind_name(d.kind))),
            Some(3) => QVariant::from(&qs(d.source.as_str())),
            Some(4) => QVariant::from(&qs(d.robot.as_str())),
            Some(5) => QVariant::from(&qs(&d.type_name)),
            Some(6) => QVariant::from(&clamp(row.depth() as u64)),
            Some(7) => QVariant::from(&row.expandable),
            Some(8) => QVariant::from(&row.expanded),
            Some(9) => QVariant::from(&d.connected),
            Some(10) => QVariant::from(&d.conflict),
            _ => QVariant::default(),
        }
    }

    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        list_model::role_names(&GRAPH_ROLES)
    }

    fn set_view(mut self: Pin<&mut Self>, view: &QString) {
        let view = graph_view(&String::from(view));
        self.as_mut().rust_mut().get_mut().view = view;
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.set_view(view);
        }
        self.tick();
    }

    fn set_filter(mut self: Pin<&mut Self>, text: &QString) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.set_filter(&String::from(text));
        }
        self.tick();
    }

    fn set_source(mut self: Pin<&mut Self>, source_id: &QString) {
        let source = String::from(source_id);
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.set_source((!source.is_empty()).then(|| SourceId::new(source)));
        }
        self.tick();
    }

    fn toggle(mut self: Pin<&mut Self>, row: i32) {
        if let (Some(panel), Some(row)) = (self.as_mut().panel_mut(), row_index(row)) {
            panel.toggle(row);
        }
        self.tick();
    }

    fn expand_all(mut self: Pin<&mut Self>) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.expand_all();
        }
        self.tick();
    }

    fn collapse_all(mut self: Pin<&mut Self>) {
        if let Some(panel) = self.as_mut().panel_mut() {
            panel.collapse_all();
        }
        self.tick();
    }

    fn tick(mut self: Pin<&mut Self>) {
        let _ = self.as_mut().panel_mut();
        if self.rust().panel.is_some() {
            GraphPanelService::tick(&mut GraphOps(self.as_mut()));
        }
        let count = clamp(self.rust().panel.as_ref().map_or(0, |p| p.len() as u64));
        self.set_count(count);
    }
}
