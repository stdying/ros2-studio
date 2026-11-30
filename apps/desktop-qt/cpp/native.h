#pragma once

namespace ros2studio {

// Registers the hand-written C++ QML types (import Ros2Studio.Native).
// Called by Rust main() before the QQmlApplicationEngine is created (see src/native.rs).
void registerNativeTypes();

} // namespace ros2studio
