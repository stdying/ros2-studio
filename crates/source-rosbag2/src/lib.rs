//! `DataSource` implementation for rosbag2 (MCAP storage MUST, sqlite3 MAY; spec §8.2).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Storage library types stay private to this crate.
