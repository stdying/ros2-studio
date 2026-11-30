// Build script (cxx-qt-build 0.10), taken over from the template project:
//   1. finds Qt through qmake (env var QMAKE selects the version; Qt 6.12+ required);
//   2. processes the Rust bridge files: one file per QObject + one cxx bridge to hand-written C++;
//   3. cpp_files: headers go through moc, .cpp files are compiled;
//   4. packages the QML files as QML module "Ros2Studio" (resource path qrc:/qt/qml/Ros2Studio/qml/…).
//
// When adding files:
//   * new Rust QObject  -> add to .files([...]) and `mod xxx;` in main.rs
//   * new QML file      -> add to .qml_files([...])
//   * new C++ Component -> add to .cpp_files([...]) and the rerun list below, register it in cpp/native.cpp
use cxx_qt_build::{CxxQtBuilder, QmlModule};

const CPP: [&str; 2] = ["cpp/native.h", "cpp/native.cpp"];

fn main() {
    CxxQtBuilder::new_qml_module(QmlModule::new("Ros2Studio").qml_files(["qml/Main.qml"]))
        .qt_module("Quick")
        .files(["src/native.rs"])
        .include_dir("cpp")
        .cpp_files(["cpp/native.cpp"])
        .build();

    for f in CPP {
        println!("cargo:rerun-if-changed={f}");
    }
}
