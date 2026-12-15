//! `ConnectionController`: the Qt adapter of ConnectionService (spec §13.3, §13.4), and the
//! list model of its connections (`ConnectionList`) for the connection page and the status
//! bar.
//!
//! Forwarding only, in the template's three steps:
//! - `with_service`: a QML call → a ConnectionService method, then `apply`;
//! - `handle`: a Broker event (`connection.state_changed`) → kept until `apply`;
//! - `apply` (after every call and every frame): the events first (signals), then the
//!   state (rows, `count`), `errorString` last.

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
        include!("cxx-qt-lib/qurl.h");
        type QUrl = cxx_qt_lib::QUrl;
    }

    unsafe extern "C++Qt" {
        include!(<QtCore/QAbstractListModel>);
        #[qobject]
        type QAbstractListModel;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[base = QAbstractListModel]
        /// Connections (rows).
        #[qproperty(i32, count)]
        /// Why the last call failed; empty when it succeeded.
        #[qproperty(QString, error_string, cxx_name = "errorString")]
        type ConnectionController = super::ConnectionControllerRust;
    }

    extern "RustQt" {
        #[inherit]
        #[cxx_name = "beginInsertRows"]
        unsafe fn begin_insert_rows(self: Pin<&mut ConnectionController>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endInsertRows"]
        unsafe fn end_insert_rows(self: Pin<&mut ConnectionController>);
        #[inherit]
        #[cxx_name = "beginRemoveRows"]
        unsafe fn begin_remove_rows(self: Pin<&mut ConnectionController>, parent: &QModelIndex, first: i32, last: i32);
        #[inherit]
        #[cxx_name = "endRemoveRows"]
        unsafe fn end_remove_rows(self: Pin<&mut ConnectionController>);
        #[inherit]
        #[cxx_name = "beginResetModel"]
        unsafe fn begin_reset_model(self: Pin<&mut ConnectionController>);
        #[inherit]
        #[cxx_name = "endResetModel"]
        unsafe fn end_reset_model(self: Pin<&mut ConnectionController>);
    }

    unsafe extern "RustQt" {
        #[inherit]
        fn index(self: &ConnectionController, row: i32, column: i32, parent: &QModelIndex) -> QModelIndex;

        #[inherit]
        #[qsignal]
        #[cxx_name = "dataChanged"]
        fn data_changed(self: Pin<&mut ConnectionController>, top_left: &QModelIndex, bottom_right: &QModelIndex, roles: &QVector_i32);
    }

    extern "RustQt" {
        /// `connection.state_changed`: `state` as in the `state` role, `error` empty when
        /// there is none.
        #[qsignal]
        #[cxx_name = "stateChanged"]
        fn state_changed(self: Pin<&mut ConnectionController>, source_id: &QString, state: &QString, error: &QString);
    }

    // Subscribes to the service's events when QML creates the object.
    impl cxx_qt::Initialize for ConnectionController {}

    extern "RustQt" {
        #[cxx_override]
        #[cxx_name = "rowCount"]
        fn row_count(self: &ConnectionController, parent: &QModelIndex) -> i32;
        #[cxx_override]
        fn data(self: &ConnectionController, index: &QModelIndex, role: i32) -> QVariant;
        #[cxx_override]
        #[cxx_name = "roleNames"]
        fn role_names(self: &ConnectionController) -> QHash_i32_QByteArray;
    }

    extern "RustQt" {
        /// Connects an Agent (`http://host[:port]`); `token` may be empty. `false`: see
        /// `errorString`.
        #[qinvokable]
        #[cxx_name = "connectAgent"]
        fn connect_agent(self: Pin<&mut ConnectionController>, address: &QString, token: &QString) -> bool;
        /// Connects a fake Agent run from a script file (a `file:` URL or a path).
        #[qinvokable]
        #[cxx_name = "connectFake"]
        fn connect_fake(self: Pin<&mut ConnectionController>, script: &QUrl) -> bool;
        #[qinvokable]
        fn reconnect(self: Pin<&mut ConnectionController>, source_id: &QString) -> bool;
        #[qinvokable]
        fn disconnect(self: Pin<&mut ConnectionController>, source_id: &QString) -> bool;
        #[qinvokable]
        fn remove(self: Pin<&mut ConnectionController>, source_id: &QString) -> bool;
        /// Once per frame (the frame timer in Main.qml): the Data Engine's upkeep, then
        /// what changed in the background.
        #[qinvokable]
        fn tick(self: Pin<&mut ConnectionController>);
    }
}

use core::pin::Pin;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use cxx_qt::CxxQtType;
use cxx_qt_lib::{QHash, QHashPair_i32_QByteArray, QModelIndex, QString, QUrl, QVariant};
use ros2studio_application::error::ErrorInfo;
use ros2studio_application::interfaces::connection::{ConnectionInfo, ConnectionService, ConnectionStateChanged};
use ros2studio_application::model::{ListenerId, SourceId};
use ros2studio_application::services::connection::ConnectionList;

use crate::list_model::{self, clamp, qt_list_ops};
use crate::studio::{self, StudioError};

/// State changes kept between two frames.
const EVENTS: usize = 256;

/// Roles (QML names), in role order.
const ROLES: [&str; 9] = ["sourceId", "address", "robotId", "state", "error", "attempts", "retryIn", "connected", "needsUser"];

#[derive(Default)]
pub struct ConnectionControllerRust {
    count: i32,
    error_string: QString,
    /// Created with the object (see `attach`).
    list: Option<ConnectionList>,
    /// Events since the last `apply`.
    /// Bounded ([`EVENTS`]): the oldest go when QML does not take them (no frame ran).
    events: Rc<RefCell<VecDeque<ConnectionStateChanged>>>,
    listener: Option<ListenerId>,
}

impl Drop for ConnectionControllerRust {
    fn drop(&mut self) {
        if let (Some(listener), Some(studio)) = (self.listener.take(), studio::current()) {
            studio.unsubscribe(listener);
        }
    }
}

qt_list_ops!(QtOps, qobject::ConnectionController, ConnectionList, list);

fn qs(s: &str) -> QString {
    QString::from(s)
}

fn role_value(c: &ConnectionInfo, role: usize) -> QVariant {
    match role {
        0 => QVariant::from(&qs(c.source_id.as_str())),
        1 => QVariant::from(&qs(&c.address)),
        2 => QVariant::from(&qs(&c.welcome.as_ref().map(|w| w.robot_id.to_string()).unwrap_or_default())),
        3 => QVariant::from(&qs(&c.state.to_string())),
        4 => QVariant::from(&qs(&c.last_error.as_ref().map(ToString::to_string).unwrap_or_default())),
        5 => QVariant::from(&clamp(u64::from(c.attempts))),
        // Seconds; -1: no retry pending.
        6 => QVariant::from(&c.retry_in.map_or(-1.0, |d| d.as_secs_f64())),
        7 => QVariant::from(&c.state.has_session()),
        8 => QVariant::from(&c.state.needs_user()),
        _ => QVariant::default(),
    }
}

impl cxx_qt::Initialize for qobject::ConnectionController {
    fn initialize(self: Pin<&mut Self>) {
        self.attach();
    }
}

impl qobject::ConnectionController {
    fn ops(self: Pin<&mut Self>) -> Option<QtOps<'_>> {
        self.rust().list.is_some().then_some(QtOps(self))
    }

    /// Creates the list and the event subscription (at construction: the studio is
    /// installed before QML loads; otherwise at the first frame).
    fn attach(mut self: Pin<&mut Self>) {
        if self.rust().list.is_some() {
            return;
        }
        let Some(studio) = studio::current() else { return };
        let events = Rc::clone(&self.rust().events);
        let listener = studio.subscribe("connection.state_changed", move |event| {
            if let Some(change) = event.data::<ConnectionStateChanged>() {
                let mut events = events.borrow_mut();
                if events.len() == EVENTS {
                    events.pop_front();
                }
                events.push_back(change.clone());
            }
        });
        let mut rust = self.as_mut().rust_mut();
        rust.listener = Some(listener);
        rust.list = Some(ConnectionList::new(studio.connections.clone()));
    }

    /// Runs `f` on ConnectionService, then `apply`; `false` (and `errorString`) if it failed.
    fn with_service<E: Into<ErrorInfo>>(mut self: Pin<&mut Self>, f: impl FnOnce(&mut dyn ConnectionService) -> Result<(), E>) -> bool {
        let result: Result<(), ErrorInfo> = match studio::current() {
            Some(studio) => studio.connections.call(|s, _| f(s)).map_err(ErrorInfo::from).and_then(|r| r.map_err(Into::into)),
            None => Err(ErrorInfo::from(StudioError::NotRunning)),
        };
        self.as_mut().apply();
        let message = result.as_ref().err().map(ToString::to_string).unwrap_or_default();
        self.set_error_string(qs(&message));
        result.is_ok()
    }

    /// An event of the service: as a signal.
    fn handle(self: Pin<&mut Self>, change: ConnectionStateChanged) {
        let error = change.error.as_ref().map(ToString::to_string).unwrap_or_default();
        self.state_changed(&qs(change.source.as_str()), &qs(&change.state.to_string()), &qs(&error));
    }

    /// Events first, then the state.
    fn apply(mut self: Pin<&mut Self>) {
        self.as_mut().attach();
        let events = std::mem::take(&mut *self.rust().events.borrow_mut());
        for change in events {
            self.as_mut().handle(change);
        }
        if let Some(mut ops) = self.as_mut().ops() {
            ConnectionList::tick(&mut ops);
        }
        let count = self.rust().list.as_ref().map_or(0, |l| l.len() as u64);
        self.as_mut().set_count(clamp(count));
    }

    fn row_count(&self, parent: &QModelIndex) -> i32 {
        if parent.is_valid() {
            return 0;
        }
        clamp(self.rust().list.as_ref().map_or(0, |l| l.len() as u64))
    }

    fn data(&self, index: &QModelIndex, role: i32) -> QVariant {
        let row = usize::try_from(index.row()).ok();
        let connection = row.and_then(|row| self.rust().list.as_ref()?.row(row));
        match (connection, list_model::role_index(role, ROLES.len())) {
            (Some(c), Some(role)) => role_value(c, role),
            _ => QVariant::default(),
        }
    }

    fn role_names(&self) -> QHash<QHashPair_i32_QByteArray> {
        list_model::role_names(&ROLES)
    }

    fn connect_agent(mut self: Pin<&mut Self>, address: &QString, token: &QString) -> bool {
        let (address, token) = (String::from(address), String::from(token));
        let token = (!token.is_empty()).then_some(token);
        let result = studio::current().map(|s| s.connect_agent(&address, token));
        self.as_mut().apply();
        self.finish(result)
    }

    fn connect_fake(mut self: Pin<&mut Self>, script: &QUrl) -> bool {
        let path = script_path(script);
        let result = studio::current().map(|s| s.connect_fake(&path));
        self.as_mut().apply();
        self.finish(result)
    }

    fn finish<T>(self: Pin<&mut Self>, result: Option<Result<T, StudioError>>) -> bool {
        let result = result.unwrap_or(Err(StudioError::NotRunning));
        let message = result.as_ref().err().map(ToString::to_string).unwrap_or_default();
        self.set_error_string(qs(&message));
        result.is_ok()
    }

    fn reconnect(self: Pin<&mut Self>, source_id: &QString) -> bool {
        let source = SourceId::new(String::from(source_id));
        self.with_service(|s| s.reconnect(&source))
    }

    fn disconnect(self: Pin<&mut Self>, source_id: &QString) -> bool {
        let source = SourceId::new(String::from(source_id));
        self.with_service(|s| s.disconnect(&source))
    }

    fn remove(self: Pin<&mut Self>, source_id: &QString) -> bool {
        let source = SourceId::new(String::from(source_id));
        self.with_service(|s| s.remove(&source))
    }

    fn tick(self: Pin<&mut Self>) {
        if let Some(studio) = studio::current() {
            studio.tick();
        }
        self.apply();
    }
}

/// A `file:` URL as a local path; anything else (a path typed as is) unchanged.
fn script_path(url: &QUrl) -> std::path::PathBuf {
    match url.to_local_file().filter(|_| url.is_local_file()) {
        Some(path) => String::from(&path).into(),
        None => url.to_string().into(),
    }
}
