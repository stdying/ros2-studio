// No console window on Windows release builds
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod native;

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QUrl};

fn main() {
    // Default to the Fusion style (consistent across platforms, fully customizable);
    // respect QT_QUICK_CONTROLS_STYLE when the user has set it.
    if std::env::var_os("QT_QUICK_CONTROLS_STYLE").is_none() {
        // No threads exist yet (needs an `unsafe` block when migrating to edition 2024).
        std::env::set_var("QT_QUICK_CONTROLS_STYLE", "Fusion");
    }

    let mut app = QGuiApplication::new();

    // Hand-written C++ Components (import Ros2Studio.Native) are registered before loading QML.
    native::register_native_types();

    let mut engine = QQmlApplicationEngine::new();
    if let Some(engine) = engine.as_mut() {
        engine.load(&QUrl::from("qrc:/qt/qml/Ros2Studio/qml/Main.qml"));
    }

    if let Some(app) = app.as_mut() {
        app.exec();
    }
}
