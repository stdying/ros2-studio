//! `RosLink` implementation over the ROS2 Studio Agent protocol `ros2studio.agent.v1` (gRPC, spec §6).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Protocol DTOs stay private to this crate.
