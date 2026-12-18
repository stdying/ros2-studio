//! Schema Registry (spec §8.1): type definitions and their parsed type trees, per source.
//!
//! A definition is parsed once per source and type and reused as long as the text stays
//! the same (every subscription and every session of a topic sends it again); a changed
//! text (the robot's packages were updated) replaces it. Bounded: beyond the limit the
//! oldest entries go (subscriptions keep the types they use alive).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use ros2studio_domain::msgdef::{MessageType, TypeRegistry};

use crate::model::SourceId;
use crate::port::{DefinitionEncoding, TypeDefinition};

type Key = (SourceId, String);

pub(super) struct SchemaRegistry {
    inner: Mutex<Schemas>,
}

struct Schemas {
    entries: HashMap<Key, Schema>,
    /// Insertion order, for eviction.
    order: VecDeque<Key>,
    limit: usize,
}

struct Schema {
    text: String,
    ty: Arc<MessageType>,
}

/// The type tree of a `.msg` definition; `None` for IDL or a definition that does not parse.
pub(super) fn parse(type_name: &str, definition: &TypeDefinition) -> Option<Arc<MessageType>> {
    if definition.encoding != DefinitionEncoding::Ros2Msg {
        return None;
    }
    TypeRegistry::new().add_message(type_name, &definition.text).ok()
}

impl SchemaRegistry {
    pub(super) fn new(limit: usize) -> SchemaRegistry {
        SchemaRegistry { inner: Mutex::new(Schemas { entries: HashMap::new(), order: VecDeque::new(), limit: limit.max(1) }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Schemas> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The type tree for what a subscription announced: from `definition` (parsed, or the
    /// entry for the same text), else the entry known for the source. `None` when there is
    /// no usable definition: the messages then do not decode (spec §6.8).
    pub(super) fn resolve(&self, source: &SourceId, type_name: &str, definition: Option<&TypeDefinition>) -> Option<Arc<MessageType>> {
        let key = (source.clone(), type_name.to_owned());
        let Some(definition) = definition.filter(|d| d.encoding == DefinitionEncoding::Ros2Msg) else {
            return self.lock().entries.get(&key).map(|s| Arc::clone(&s.ty));
        };
        if let Some(schema) = self.lock().entries.get(&key).filter(|s| s.text == definition.text) {
            return Some(Arc::clone(&schema.ty));
        }
        // Parsed outside the lock: other subscriptions keep resolving meanwhile.
        let ty = parse(type_name, definition)?;
        self.insert(source, type_name, definition.text.clone(), Arc::clone(&ty));
        Some(ty)
    }

    /// Adds a type tree parsed elsewhere (a file's definitions, parsed on the file pool).
    pub(super) fn insert(&self, source: &SourceId, type_name: &str, text: String, ty: Arc<MessageType>) {
        let key = (source.clone(), type_name.to_owned());
        let mut schemas = self.lock();
        let Schemas { entries, order, limit } = &mut *schemas;
        if entries.insert(key.clone(), Schema { text, ty }).is_none() {
            order.push_back(key);
            while order.len() > *limit {
                if let Some(oldest) = order.pop_front() {
                    entries.remove(&oldest);
                }
            }
        }
    }

    pub(super) fn get(&self, source: &SourceId, type_name: &str) -> Option<Arc<MessageType>> {
        self.lock().entries.get(&(source.clone(), type_name.to_owned())).map(|s| Arc::clone(&s.ty))
    }

    pub(super) fn remove_source(&self, source: &SourceId) {
        let mut schemas = self.lock();
        schemas.entries.retain(|(s, _), _| s != source);
        schemas.order.retain(|(s, _)| s != source);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(text: &str) -> TypeDefinition {
        TypeDefinition { type_name: "pkg/msg/T".into(), encoding: DefinitionEncoding::Ros2Msg, text: text.into() }
    }

    #[test]
    fn definitions_are_parsed_once_per_source_and_text() {
        let registry = SchemaRegistry::new(10);
        let (a, b) = (SourceId::new("a"), SourceId::new("b"));
        let first = registry.resolve(&a, "pkg/msg/T", Some(&definition("int32 x"))).unwrap();
        let again = registry.resolve(&a, "pkg/msg/T", Some(&definition("int32 x"))).unwrap();
        assert!(Arc::ptr_eq(&first, &again), "the same text reuses the parsed tree");
        // Without a definition, what the source sent before.
        assert!(Arc::ptr_eq(&registry.resolve(&a, "pkg/msg/T", None).unwrap(), &first));
        // Another source has its own entry; another text replaces the old one.
        assert!(registry.resolve(&b, "pkg/msg/T", None).is_none());
        let changed = registry.resolve(&a, "pkg/msg/T", Some(&definition("int32 x\nint32 y"))).unwrap();
        assert_eq!(changed.fields.len(), 2);
        assert!(Arc::ptr_eq(&registry.get(&a, "pkg/msg/T").unwrap(), &changed));
        // Unusable definitions resolve to nothing.
        assert!(registry.resolve(&b, "pkg/msg/T", Some(&definition("not a field line !"))).is_none());
        let idl = TypeDefinition { encoding: DefinitionEncoding::Ros2Idl, ..definition("module pkg {};") };
        assert!(registry.resolve(&b, "pkg/msg/T", Some(&idl)).is_none());
        registry.remove_source(&a);
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn the_registry_is_bounded() {
        let registry = SchemaRegistry::new(3);
        let source = SourceId::new("a");
        for i in 0..5 {
            registry.resolve(&source, &format!("pkg/msg/T{i}"), Some(&definition("int32 x"))).unwrap();
        }
        assert_eq!(registry.len(), 3);
        assert!(registry.get(&source, "pkg/msg/T1").is_none() && registry.get(&source, "pkg/msg/T4").is_some());
    }
}
