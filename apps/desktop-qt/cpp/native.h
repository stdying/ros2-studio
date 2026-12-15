#pragma once

#include "rust/cxx.h"

namespace ros2studio {

struct UiTask;

// Registers the hand-written C++ QML types (import Ros2Studio.Native).
// Called by Rust main() before the QQmlApplicationEngine is created (see src/native.rs).
void registerNativeTypes();

// Runs `task` (runUiTask) on the thread of the application object, from any thread: the
// Qt side of the Rust `Poster` (spec §7.2). Without an application object it is dropped.
void postToUiThread(rust::Box<UiTask> task);

} // namespace ros2studio
