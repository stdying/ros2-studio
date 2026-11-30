//! `PluginRuntime` implementation: Wasmtime Component Model + WIT bindings (spec §12).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Wasmtime types stay private to this crate.
