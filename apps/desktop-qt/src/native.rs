//! Bridge between Rust and hand-written C++ Components (plain cxx syntax inside a
//! `cxx_qt::bridge`, processed by cxx-qt-build).
//!
//! Convention (template project, spec §11.7): C++ Components only know opaque ids
//! (e.g. `frameId`) and fetch data through plain functions exported here; they never
//! know about any Rust QObject or service.
//!
//! Generated C++ header: `ros2studio_desktop/src/native.cxxqt.h`.

#[cxx_qt::bridge(namespace = "ros2studio")]
pub mod ffi {
    unsafe extern "C++" {
        include!("native.h");
        /// Registers the hand-written C++ QML types (import Ros2Studio.Native).
        #[cxx_name = "registerNativeTypes"]
        fn register_native_types();
    }
}

pub use ffi::register_native_types;
