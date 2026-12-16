// Build script (cxx-qt-build 0.10), taken over from the template project:
//   1. finds Qt through qmake (env var QMAKE selects the version; Qt 6.12+ required);
//   2. processes the Rust bridge files: one file per QObject + one cxx bridge to hand-written C++;
//   3. cpp_files: headers go through moc, .cpp files are compiled;
//   4. packages the QML files as QML module "Ros2Studio" (resource path qrc:/qt/qml/Ros2Studio/qml/…);
//   5. with a static Qt (cargo xtask prepare) links Qt's plugins into the binary (build_static_qt.rs).
//
// When adding files:
//   * new Rust QObject  -> add to .files([...]) and `mod xxx;` in main.rs
//   * new QML file      -> add to .qml_files([...])
//   * new C++ Component -> add to .cpp_files([...]) and the rerun list below, register it in cpp/native.cpp
use std::path::Path;

use cxx_qt_build::{CxxQtBuilder, QmlModule};

#[path = "build_static_qt.rs"]
mod static_qt;

const CPP: [&str; 2] = ["cpp/native.h", "cpp/native.cpp"];
const QML: [&str; 14] = [
    "qml/Main.qml",
    "qml/shell/NavBar.qml",
    "qml/shell/ConnectionsPage.qml",
    "qml/shell/GraphLists.qml",
    "qml/shell/DockArea.qml",
    "qml/shell/TimelineBar.qml",
    "qml/shell/StatusBar.qml",
    "qml/shell/ConnectDialog.qml",
    // Panel Renderers (spec §11.1): bind only their Panel's adapter object.
    "qml/panels/TopicPanel.qml",
    "qml/panels/GraphPanel.qml",
    // Components (spec §11.1): own properties only, no service.
    "qml/components/Tree.qml",
    "qml/components/DataTable.qml",
    "qml/components/TopicSelector.qml",
    "qml/components/StatusBadge.qml",
];
/// Qt modules linked by cxx-qt (ours + cxx-qt-lib's `qt_full`).
const QT_MODULES: [&str; 5] = ["Core", "Gui", "Qml", "Quick", "QuickControls2"];

fn main() {
    CxxQtBuilder::new_qml_module(QmlModule::new("Ros2Studio").qml_files(QML))
        .qt_module("Quick")
        .files(["src/native.rs", "src/connection_controller.rs", "src/graph_models.rs", "src/panel_models.rs"])
        .include_dir("cpp")
        .cpp_files(["cpp/native.cpp"])
        .build();

    for f in CPP {
        println!("cargo:rerun-if-changed={f}");
    }
    println!("cargo:rerun-if-changed=build_static_qt.rs");

    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    static_qt::link_plugins(&QML.map(|f| dir.join(f)), &QT_MODULES);
}
