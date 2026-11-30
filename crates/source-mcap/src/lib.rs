//! `DataSource` and `RecordSink` implementation for MCAP files (spec §8.2, §8.6).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. MCAP library types stay private to this crate.
