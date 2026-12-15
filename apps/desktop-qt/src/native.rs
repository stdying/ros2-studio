//! Bridge between Rust and hand-written C++ (plain cxx syntax inside a `cxx_qt::bridge`,
//! processed by cxx-qt-build).
//!
//! - C++ Components (spec §11.7) only know opaque ids (e.g. `frameId`) and fetch data
//!   through plain functions exported here; they never know about any Rust QObject or
//!   service.
//! - [`post`]: the Qt side of `Poster` (spec §7.2): runs a closure on the Qt (UI) thread.
//!
//! Generated C++ header: `ros2studio_desktop/src/native.cxxqt.h`.

#[cxx_qt::bridge(namespace = "ros2studio")]
pub mod ffi {
    unsafe extern "C++" {
        include!("native.h");
        /// Registers the hand-written C++ QML types (import Ros2Studio.Native).
        #[cxx_name = "registerNativeTypes"]
        fn register_native_types();

        /// Queues `task` on the thread of the application object; dropped (not run) when
        /// there is no application.
        #[cxx_name = "postToUiThread"]
        fn post_to_ui_thread(task: Box<UiTask>);
    }

    extern "Rust" {
        type UiTask;

        #[cxx_name = "runUiTask"]
        fn run_ui_task(task: Box<UiTask>);
    }
}

use std::sync::RwLock;

pub use ffi::register_native_types;

/// A closure on its way to the UI thread.
pub struct UiTask(Box<dyn FnOnce() + Send>);

// cxx passes Rust types to and from C++ only boxed.
#[allow(clippy::boxed_local)]
fn run_ui_task(task: Box<UiTask>) {
    // No panic crosses into Qt's event loop (spec §7.4).
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(task.0)).is_err() {
        tracing::error!("a task on the UI thread panicked");
    }
}

/// Whether [`post`] may still reach the application object. Posting holds the read lock
/// for the whole call, so [`stop_posting`] (the write lock) waits for posts in flight.
static POSTING: RwLock<bool> = RwLock::new(true);

/// Runs `f` on the UI thread, from any thread (after the current event, never inline).
/// After [`stop_posting`] `f` is dropped.
pub fn post(f: impl FnOnce() + Send + 'static) {
    let open = POSTING.read().unwrap_or_else(|e| e.into_inner());
    if *open {
        ffi::post_to_ui_thread(Box::new(UiTask(Box::new(f))));
    }
}

/// Before the application object goes: no thread posts to it from then on.
pub fn stop_posting() {
    *POSTING.write().unwrap_or_else(|e| e.into_inner()) = false;
}
