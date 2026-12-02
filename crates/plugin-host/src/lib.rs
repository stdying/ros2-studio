//! `PluginRuntime` implementation: Wasmtime Component Model + WIT bindings (spec §12).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Wasmtime types stay private to this crate.

/// Host-side bindings generated from `contracts/wit` (`ros2studio:plugin@1.0.0`), one
/// module per world. Crate-private: Wasmtime types never leave this crate (spec §4.3-3).
#[allow(dead_code, unreachable_pub, missing_docs, clippy::all, clippy::pedantic)]
pub(crate) mod bindings {
    pub(crate) mod processor {
        wasmtime::component::bindgen!({ path: "../../contracts/wit", world: "processor" });
    }
    pub(crate) mod diagnostics_rule {
        wasmtime::component::bindgen!({ path: "../../contracts/wit", world: "diagnostics-rule" });
    }
    pub(crate) mod data_source {
        wasmtime::component::bindgen!({ path: "../../contracts/wit", world: "data-source" });
    }
    pub(crate) mod panel {
        wasmtime::component::bindgen!({ path: "../../contracts/wit", world: "panel" });
    }
}

#[cfg(test)]
mod tests {
    use super::bindings::processor::ros2studio::plugin::types::{Level, Message, Value, ValueNode};
    use super::bindings::{data_source, diagnostics_rule, panel, processor};

    /// A host that implements the imported `host` interface; the generated trait is the
    /// contract the runtime (P9-01) has to fulfil.
    struct Host;

    impl processor::ros2studio::plugin::host::Host for Host {
        fn subscribe(&mut self, _topic: String, _max_rate_hz: f32) -> Result<u64, String> {
            Err("not implemented".into())
        }
        fn query(&mut self, _spec: String) -> Result<Vec<Message>, String> {
            Ok(Vec::new())
        }
        fn emit_event(&mut self, _name: String, _payload: Value) {}
        fn log(&mut self, _level: Level, _text: String) {}
    }

    impl processor::ros2studio::plugin::types::Host for Host {}

    #[test]
    fn value_trees_are_flat() {
        // {"x": [1, 2]} as a flat tree: record -> list -> two ints.
        let v = Value {
            nodes: vec![ValueNode::Record(vec![("x".into(), 1)]), ValueNode::List(vec![2, 3]), ValueNode::Int(1), ValueNode::Int(2)],
        };
        assert!(matches!(&v.nodes[0], ValueNode::Record(fields) if fields[0].1 == 1));
    }

    #[test]
    fn every_world_has_bindings() {
        // The generated world types exist and the host trait is implementable.
        fn world<T>() -> &'static str {
            std::any::type_name::<T>()
        }
        assert!(world::<processor::Processor>().ends_with("Processor"));
        assert!(world::<diagnostics_rule::DiagnosticsRule>().ends_with("DiagnosticsRule"));
        assert!(world::<data_source::DataSource>().ends_with("DataSource"));
        assert!(world::<panel::Panel>().ends_with("Panel"));
        let mut host = Host;
        assert!(processor::ros2studio::plugin::host::Host::query(&mut host, String::new()).is_ok());
    }
}
