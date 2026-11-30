//! Scriptable fake `RosLink` used by tests and the CLI `--fake` mode (spec §15.1 Integration).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Supports injecting stream loss, `RESYNC_REQUIRED`, clock drift, permission errors and bad CDR.
