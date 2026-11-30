//! `RosLink` implementation for foxglove_bridge compatibility connections (`foxglove.websocket.v1`, spec §6.9).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Protocol types stay private to this crate.
