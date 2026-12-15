//! `NodeListModel` and `TopicListModel`: the Qt list models of `NodeListService` and
//! `TopicListService` (spec §13.3; filtered, sorted views of GraphService, merged per frame).
//!
//! Forwarding only: `setFilter` / `setSource` / `setSort` hand the view's choice to the
//! list service, which applies it at the next `tick` (one commit per frame).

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

    // Declared as a QObject (`#[qobject]`) only in connection_controller.rs: cxx-qt emits
    // the base's cast functions once per declaration, and twice would not link.
    unsafe extern "C++" {
        include!(<QtCore/QAbstractListModel>);
        type QAbstractListModel;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[base = QAbstractListModel]
        #[qproperty(i32, count)]
        /// The sort column (a role name) and direction.
        #[qproperty(QString, sort_column, cxx_name = "sortColumn")]
        #[qproperty(bool, sort_descending, cxx_name = "sortDescending")]
        type NodeListModel = super::NodeListModelRust;

        #[qobject]
        #[qml_element]
        #[base = QAbstractListModel]
        #[qproperty(i32, count)]
        #[qproperty(QString, sort_column, cxx_name = "sortColumn")]
        #[qproperty(bool, sort_descending, cxx_name = "sortDescending")]
        type TopicListModel = super::TopicListModelRust;
    }

    extern "RustQt" {
        #[inherit]
        #[cxx_name = "beginInsertRows"]
        unsafe fn begin_insert_rows(self: Pin<&mut NodeListModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endInsertRows"]
        unsafe fn end_insert_rows(self: Pin<&mut NodeListModel>);
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        unsafe fn begin_remove_rows(self: Pin<&mut NodeListModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        unsafe fn end_remove_rows(self: Pin<&mut NodeListModel>);
        #[inherit]
        #[cxx_name = "beginResetModel"]
        unsafe fn begin_reset_model(self: Pin<&mut NodeListModel>);
        #[inherit]
        #[cxx_name = "endResetModel"]
        unsafe fn end_reset_model(self: Pin<&mut NodeListModel>);

        #[inherit]
        #[cxx_name = "beginInsertRows"]
        unsafe fn begin_insert_rows(self: Pin<&mut TopicListModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endInsertRows"]
        unsafe fn end_insert_rows(self: Pin<&mut TopicListModel>);
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        unsafe fn begin_remove_rows(self: Pin<&mut TopicListModel>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        unsafe fn end_remove_rows(self: Pin<&mut TopicListModel>);
        #[inherit]
        #[cxx_name = "beginResetModel"]
        unsafe fn begin_reset_model(self: Pin<&mut TopicListModel>);
        #[inherit]
        #[cxx_name = "endResetModel"]
        unsafe fn end_reset_model(self: Pin<&mut TopicListModel>);
    }

    unsafe extern "RustQt" {
        #[inherit]
        fn index(self: &NodeListModel, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;
        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(self: Pin<&mut NodeListModel>, top_left: &QModelIndex, bottom_right: &QModelIndex, roles: &QVector_i32);

        #[inherit]
        fn index(self: &TopicListModel, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;
        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(self: Pin<&mut TopicListModel>, top_left: &QModelIndex, bottom_right: &QModelIndex, roles: &QVector_i32);
    }

    extern "RustQt" {
        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &NodeListModel, parent: &QModelIndex) -> i32;
        #[cxx_override]
        fn data(self: &NodeListModel, index: &QModelIndex, role: i32) -> QVariant;
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &NodeListModel) -> QHash_i32_QByteArray;

        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &TopicListModel, parent: &QModelIndex) -> i32;
        #[cxx_override]
        fn data(self: &TopicListModel, index: &QModelIndex, role: i32) -> QVariant;
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &TopicListModel) -> QHash_i32_QByteArray;
    }

    extern "RustQt" {
        /// Case-insensitive part of the name (topics: or of the type); empty shows all.
        #[qinvokable]
        #[cxx_name = "setFilter"]
        fn set_filter(self: Pin<&mut NodeListModel>, text: &QString);
        /// Only this connection's rows; empty: every connection.
        #[qinvokable]
        #[cxx_name = "setSource"]
        fn set_source(self: Pin<&mut NodeListModel>, source_id: &QString);
        /// `column`: `name`, `robot` or `conflict`; anything else sorts by name.
        #[qinvokable]
        #[cxx_name = "setSort"]
        fn set_sort(self: Pin<&mut NodeListModel>, column: &QString, descending: bool);
        /// Once per frame (the frame timer in Main.qml).
        #[qinvokable]
        fn tick(self: Pin<&mut NodeListModel>);

        #[qinvokable]
        #[cxx_name = "setFilter"]
        fn set_filter(self: Pin<&mut TopicListModel>, text: &QString);
        #[qinvokable]
        #[cxx_name = "setSource"]
        fn set_source(self: Pin<&mut TopicListModel>, source_id: &QString);
        /// `column`: `name`, `robot`, `typeName`, `publishers` or `subscribers`; anything
        /// else sorts by name.
        #[qinvokable]
        #[cxx_name = "setSort"]
        fn set_sort(self: Pin<&mut TopicListModel>, column: &QString, descending: bool);
        #[qinvokable]
        fn tick(self: Pin<&mut TopicListModel>);
    }
}

use core::pin::Pin;

use cxx_qt::CxxQtType;
use cxx_qt_lib::{QHash, QHashPair_i32_QByteArray, QModelIndex, QString, QVariant};
use ros2studio_application::interfaces::graph::{NodeEntry, TopicEntry};
use ros2studio_application::model::SourceId;
use ros2studio_application::services::graph::{
    GraphFilter, GraphList, ListKind, NodeListService, NodeSort, SortOrder, TopicListService, TopicSort,
};

use crate::list_model::{self, clamp, qt_list_ops};
use crate::studio;

const NODE_ROLES: [&str; 10] =
    ["name", "sourceId", "robot", "instances", "conflict", "publishes", "subscribes", "serves", "calls", "connected"];
const TOPIC_ROLES: [&str; 8] = ["name", "typeName", "sourceId", "robot", "publishers", "subscribers", "typeConflict", "connected"];

fn qs(s: &str) -> QString {
    QString::from(s)
}

fn count(n: u32) -> QVariant {
    QVariant::from(&clamp(u64::from(n)))
}

fn node_value(n: &NodeEntry, role: usize) -> QVariant {
    match role {
        0 => QVariant::from(&qs(&n.key.name)),
        1 => QVariant::from(&qs(n.key.source.as_str())),
        2 => QVariant::from(&qs(n.robot.as_str())),
        3 => count(n.instances),
        4 => QVariant::from(&n.conflict()),
        5 => count(n.publishes),
        6 => count(n.subscribes),
        7 => count(n.serves),
        8 => count(n.calls),
        9 => QVariant::from(&n.connected),
        _ => QVariant::default(),
    }
}

fn topic_value(t: &TopicEntry, role: usize) -> QVariant {
    match role {
        0 => QVariant::from(&qs(&t.key.name)),
        1 => QVariant::from(&qs(&t.key.type_name)),
        2 => QVariant::from(&qs(t.key.source.as_str())),
        3 => QVariant::from(&qs(t.robot.as_str())),
        4 => count(t.publishers),
        5 => count(t.subscribers),
        6 => QVariant::from(&t.type_conflict),
        7 => QVariant::from(&t.connected),
        _ => QVariant::default(),
    }
}

fn node_sort(column: &str) -> NodeSort {
    match column {
        "robot" => NodeSort::Robot,
        "conflict" => NodeSort::Conflict,
        _ => NodeSort::Name,
    }
}

fn topic_sort(column: &str) -> TopicSort {
    match column {
        "robot" => TopicSort::Robot,
        "typeName" => TopicSort::Type,
        "publishers" => TopicSort::Publishers,
        "subscribers" => TopicSort::Subscribers,
        _ => TopicSort::Name,
    }
}

fn order(descending: bool) -> SortOrder {
    if descending {
        SortOrder::Descending
    } else {
        SortOrder::Ascending
    }
}

fn source_filter(source_id: &QString) -> Option<SourceId> {
    let source = String::from(source_id);
    (!source.is_empty()).then(|| SourceId::new(source))
}

fn row<'a, K: ListKind>(list: Option<&'a GraphList<K>>, index: &QModelIndex) -> Option<&'a K::Row> {
    list?.row(usize::try_from(index.row()).ok()?)
}

/// A list on the installed studio's GraphService.
fn new_list<K: ListKind>(sort: K::Sort, order: SortOrder) -> Option<GraphList<K>> {
    let studio = studio::current()?;
    let mut list = GraphList::<K>::new(studio.graph.clone());
    list.set_sort(sort, order);
    Some(list)
}

#[derive(Default)]
pub struct NodeListModelRust {
    count: i32,
    sort_column: QString,
    sort_descending: bool,
    list: Option<NodeListService>,
}

#[derive(Default)]
pub struct TopicListModelRust {
    count: i32,
    sort_column: QString,
    sort_descending: bool,
    list: Option<TopicListService>,
}

qt_list_ops!(NodeOps, qobject::NodeListModel, NodeListService, list);
qt_list_ops!(TopicOps, qobject::TopicListModel, TopicListService, list);

/// The forwarding of one model; both models only differ in their types and roles.
macro_rules! graph_model {
    ($model:ty, $ops:ident, $kind:ty, $roles:ident, $value:ident, $sort:ident) => {
        impl $model {
            fn ops(self: Pin<&mut Self>) -> Option<$ops<'_>> {
                self.rust().list.is_some().then_some($ops(self))
            }

            /// The list, created on first use (the studio is installed before QML loads).
            fn list_mut(self: Pin<&mut Self>) -> Option<&mut GraphList<$kind>> {
                let rust = self.rust_mut().get_mut();
                if rust.list.is_none() {
                    rust.list = new_list::<$kind>($sort(&String::from(&rust.sort_column)), order(rust.sort_descending));
                }
                rust.list.as_mut()
            }

            fn row_count(&self, parent: &QModelIndex) -> i32 {
                if parent.is_valid() {
                    return 0;
                }
                clamp(self.rust().list.as_ref().map_or(0, |l| l.len() as u64))
            }

            fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
                match (row(self.rust().list.as_ref(), index), list_model::role_index(role, $roles.len())) {
                    (Some(r), Some(role)) => $value(r, role),
                    _ => QVariant::default(),
                }
            }

            fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
                list_model::role_names(&$roles)
            }

            fn set_filter(mut self: Pin<&mut Self>, text: &QString) {
                if let Some(list) = self.as_mut().list_mut() {
                    let filter = GraphFilter { text: String::from(text), ..list.filter().clone() };
                    list.set_filter(filter);
                }
            }

            fn set_source(mut self: Pin<&mut Self>, source_id: &QString) {
                if let Some(list) = self.as_mut().list_mut() {
                    let filter = GraphFilter { source: source_filter(source_id), ..list.filter().clone() };
                    list.set_filter(filter);
                }
            }

            fn set_sort(mut self: Pin<&mut Self>, column: &QString, descending: bool) {
                if let Some(list) = self.as_mut().list_mut() {
                    list.set_sort($sort(&String::from(column)), order(descending));
                }
                self.as_mut().set_sort_column(column.clone());
                self.set_sort_descending(descending);
            }

            fn tick(mut self: Pin<&mut Self>) {
                let _ = self.as_mut().list_mut();
                if let Some(mut ops) = self.as_mut().ops() {
                    GraphList::<$kind>::tick(&mut ops);
                }
                let count = self.rust().list.as_ref().map_or(0, |l| l.len() as u64);
                self.set_count(clamp(count));
            }
        }
    };
}

graph_model!(qobject::NodeListModel, NodeOps, ros2studio_application::services::graph::Nodes, NODE_ROLES, node_value, node_sort);
graph_model!(qobject::TopicListModel, TopicOps, ros2studio_application::services::graph::Topics, TOPIC_ROLES, topic_value, topic_sort);
