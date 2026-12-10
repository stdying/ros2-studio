//! `TypeRegistry`: parses full definition texts and keeps the resolved types.

use std::collections::HashMap;
use std::sync::Arc;

use super::error::{DefinitionError, SyntaxError};
use super::parse::{is_separator, parse_message, split_segments, Line, ParsedElement, ParsedMessage};
use super::types::{Array, ElementType, Field, FieldType, MessageType, ServiceType, TypeName};
use super::{MAX_DEFAULT_BYTES, MAX_DEFAULT_VALUES, MAX_DEPTH, MAX_TEXT_BYTES, MAX_TYPES};

/// Resolved message and service types, e.g. those of one data source (spec §8.1 Schema
/// Registry).
///
/// Types are registered from full definition texts. A text may leave out dependencies
/// that are already registered. Registering never changes a known type: a text that
/// defines one differently fails with [`DefinitionError::Conflict`], and a failed
/// registration leaves the registry unchanged.
///
/// Inputs may be hostile (a remote Agent, a file): texts are at most
/// [`MAX_TEXT_BYTES`](super::MAX_TEXT_BYTES), types nest at most
/// [`MAX_DEPTH`](super::MAX_DEPTH) levels, their default messages stay within
/// [`MAX_DEFAULT_VALUES`](super::MAX_DEFAULT_VALUES) values and
/// [`MAX_DEFAULT_BYTES`](super::MAX_DEFAULT_BYTES) bytes, and a registry holds at most
/// [`MAX_TYPES`](super::MAX_TYPES) types.
#[derive(Clone, Default, Debug)]
pub struct TypeRegistry {
    messages: HashMap<TypeName, Arc<MessageType>>,
    services: HashMap<TypeName, Arc<ServiceType>>,
}

impl TypeRegistry {
    pub fn new() -> TypeRegistry {
        TypeRegistry::default()
    }

    /// Registers a message type from its full definition text (`ros2msg`: the definition,
    /// then each dependency after a `====` line and a `MSG: package/Type` header).
    pub fn add_message(&mut self, type_name: &str, text: &str) -> Result<Arc<MessageType>, DefinitionError> {
        let root = parse_type_name(type_name)?;
        check_text(text)?;
        let mut segments = split_segments(text)?;
        let root_segment = segments.remove(0);
        let mut parsed = parse_dependencies(segments)?;
        insert(&mut parsed, parse_message(root.clone(), root_segment.line, &root_segment.lines)?)?;

        let mut resolver = Resolver::new(parsed, &self.messages);
        let message = resolver.resolve(&root, root_segment.line, 0)?;
        let new = resolver.finish()?;
        self.check_room(&new)?;
        self.messages.extend(new);
        Ok(message)
    }

    /// Registers a service type from its full definition text: the request, a `---` line,
    /// the response, then the dependencies as for [`add_message`](Self::add_message). The
    /// request and response are also registered as `Name_Request` and `Name_Response`.
    pub fn add_service(&mut self, type_name: &str, text: &str) -> Result<Arc<ServiceType>, DefinitionError> {
        let name = parse_type_name(type_name)?;
        check_text(text)?;
        let mut segments = split_segments(text)?;
        let root_segment = segments.remove(0);
        let (request_lines, response_lines) = split_service(&root_segment.lines)?;
        let request_name = name.with_suffix("_Request");
        let response_name = name.with_suffix("_Response");
        let mut parsed = parse_dependencies(segments)?;
        insert(&mut parsed, parse_message(request_name.clone(), root_segment.line, request_lines)?)?;
        let response_line = response_lines.first().map_or(root_segment.line, |&(n, _)| n);
        insert(&mut parsed, parse_message(response_name.clone(), response_line, response_lines)?)?;

        let mut resolver = Resolver::new(parsed, &self.messages);
        let request = resolver.resolve(&request_name, root_segment.line, 0)?;
        let response = resolver.resolve(&response_name, response_line, 0)?;
        let new = resolver.finish()?;
        self.check_room(&new)?;
        let service = Arc::new(ServiceType { name: name.clone(), request, response });
        if let Some(existing) = self.services.get(&name) {
            if **existing != *service {
                return Err(DefinitionError::Conflict { line: root_segment.line, type_name: name });
            }
            // The text may still bring types that are new.
            self.messages.extend(new);
            return Ok(Arc::clone(existing));
        }
        self.messages.extend(new);
        self.services.insert(name, Arc::clone(&service));
        Ok(service)
    }

    fn check_room(&self, new: &HashMap<TypeName, Arc<MessageType>>) -> Result<(), DefinitionError> {
        if self.messages.len() + new.len() > MAX_TYPES {
            return Err(DefinitionError::RegistryFull);
        }
        Ok(())
    }

    /// A message type by name (`pkg/Type` or `pkg/msg/Type`).
    pub fn message(&self, type_name: &str) -> Option<&Arc<MessageType>> {
        self.messages.get(&TypeName::parse(type_name)?)
    }

    /// A service type by name (`pkg/Type` or `pkg/srv/Type`).
    pub fn service(&self, type_name: &str) -> Option<&Arc<ServiceType>> {
        self.services.get(&TypeName::parse(type_name)?)
    }

    pub fn messages(&self) -> impl Iterator<Item = &Arc<MessageType>> {
        self.messages.values()
    }

    pub fn services(&self) -> impl Iterator<Item = &Arc<ServiceType>> {
        self.services.values()
    }
}

fn check_text(text: &str) -> Result<(), DefinitionError> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(DefinitionError::TextTooLong { len: text.len() });
    }
    Ok(())
}

fn parse_type_name(name: &str) -> Result<TypeName, DefinitionError> {
    TypeName::parse(name).ok_or_else(|| DefinitionError::InvalidTypeName { name: name.to_owned() })
}

/// Splits the root lines of a service at its single `---` line.
fn split_service<'t, 'a>(lines: &'t [Line<'a>]) -> Result<(&'t [Line<'a>], &'t [Line<'a>]), DefinitionError> {
    let mut separators = lines.iter().enumerate().filter(|(_, (_, text))| is_separator(text));
    let Some((index, _)) = separators.next() else {
        let line = lines.last().map_or(1, |&(n, _)| n);
        return Err(DefinitionError::Syntax { line, error: SyntaxError::MissingSeparator });
    };
    if let Some((_, &(line, _))) = separators.next() {
        return Err(DefinitionError::Syntax { line, error: SyntaxError::UnexpectedSeparator });
    }
    Ok((&lines[..index], &lines[index + 1..]))
}

fn parse_dependencies(segments: Vec<super::parse::Segment<'_>>) -> Result<HashMap<TypeName, ParsedMessage>, DefinitionError> {
    let mut parsed = HashMap::new();
    for segment in segments {
        // Only the root segment has no name.
        if let Some(name) = segment.name {
            insert(&mut parsed, parse_message(name, segment.line, &segment.lines)?)?;
        }
    }
    Ok(parsed)
}

fn insert(parsed: &mut HashMap<TypeName, ParsedMessage>, message: ParsedMessage) -> Result<(), DefinitionError> {
    if parsed.contains_key(&message.name) {
        return Err(DefinitionError::DuplicateType { line: message.line, type_name: message.name });
    }
    parsed.insert(message.name.clone(), message);
    Ok(())
}

/// What the default message of a type amounts to.
#[derive(Clone, Copy, Debug)]
struct Shape {
    /// Nesting below the type (0: no message fields).
    height: usize,
    /// Expanded values (messages, strings, scalars, array elements; a primitive array counts
    /// once).
    values: u64,
    /// Bytes of primitive data.
    bytes: u64,
}

/// Turns parsed definitions into resolved types, falling back to already registered types
/// for names the text does not define.
struct Resolver<'r> {
    parsed: HashMap<TypeName, ParsedMessage>,
    known: &'r HashMap<TypeName, Arc<MessageType>>,
    resolved: HashMap<TypeName, Arc<MessageType>>,
    /// The shape of each resolved or known type seen so far. A type reused at `depth` must
    /// fit `depth + height <= MAX_DEPTH`, or reusing types resolved near the root would build
    /// trees of any depth.
    shapes: HashMap<TypeName, Shape>,
    /// Types being resolved, outermost first (cycle detection).
    stack: Vec<TypeName>,
}

impl<'r> Resolver<'r> {
    fn new(parsed: HashMap<TypeName, ParsedMessage>, known: &'r HashMap<TypeName, Arc<MessageType>>) -> Resolver<'r> {
        Resolver { parsed, known, resolved: HashMap::new(), shapes: HashMap::new(), stack: Vec::new() }
    }

    /// The shape of `message`, computed once per name. Registered types are bounded by
    /// MAX_DEPTH, so the recursion is too.
    fn shape(&mut self, message: &MessageType) -> Shape {
        if let Some(&shape) = self.shapes.get(&message.name) {
            return shape;
        }
        let mut shape = Shape { height: 0, values: 1, bytes: 0 };
        for field in &message.fields {
            let count = match field.ty.array {
                None => 1,
                Some(Array::Fixed(n)) => u64::from(n),
                Some(Array::Bounded(_) | Array::Unbounded) => 0,
            };
            let (values, bytes) = match &field.ty.element {
                ElementType::Message(nested) => {
                    let nested = self.shape(nested);
                    shape.height = shape.height.max(1 + nested.height);
                    (nested.values, nested.bytes)
                }
                ElementType::Primitive(p) => (1, p.size() as u64),
                ElementType::String { .. } => (1, 0),
            };
            // A primitive array is one value holding its bytes; other arrays hold values.
            let values = match (field.ty.array, &field.ty.element) {
                (None, _) => values,
                (Some(_), ElementType::Primitive(_)) => 1,
                (Some(_), _) => count.saturating_mul(values).saturating_add(1),
            };
            shape.values = shape.values.saturating_add(values);
            shape.bytes = shape.bytes.saturating_add(count.saturating_mul(bytes));
        }
        self.shapes.insert(message.name.clone(), shape);
        shape
    }

    /// `message`, reused at `depth`, if its subtree still fits under MAX_DEPTH.
    fn reuse(
        &mut self,
        message: &Arc<MessageType>,
        name: &TypeName,
        line: usize,
        depth: usize,
    ) -> Result<Arc<MessageType>, DefinitionError> {
        if depth + self.shape(message).height > MAX_DEPTH {
            return Err(DefinitionError::TooDeep { line, type_name: name.clone() });
        }
        Ok(Arc::clone(message))
    }

    /// Resolves `name`, referenced at `line`, `depth` levels below a root.
    fn resolve(&mut self, name: &TypeName, line: usize, depth: usize) -> Result<Arc<MessageType>, DefinitionError> {
        if let Some(message) = self.resolved.get(name).cloned() {
            return self.reuse(&message, name, line, depth);
        }
        if self.stack.contains(name) {
            return Err(DefinitionError::Recursive { line, type_name: name.clone() });
        }
        if depth > MAX_DEPTH {
            return Err(DefinitionError::TooDeep { line, type_name: name.clone() });
        }
        let Some(parsed) = self.parsed.remove(name) else {
            return match self.known.get(name) {
                Some(message) => self.reuse(message, name, line, depth),
                None => Err(DefinitionError::MissingType { line, type_name: name.to_string() }),
            };
        };

        self.stack.push(name.clone());
        let mut fields = Vec::with_capacity(parsed.fields.len());
        for field in parsed.fields {
            let element = match field.element {
                ParsedElement::Primitive(p) => ElementType::Primitive(p),
                ParsedElement::String { wide, bound } => ElementType::String { wide, bound },
                ParsedElement::Named(nested) => ElementType::Message(self.resolve(&nested, field.line, depth + 1)?),
            };
            fields.push(Field { name: field.name, ty: FieldType { element, array: field.array }, default: field.default });
        }
        self.stack.pop();

        let message = Arc::new(MessageType { name: parsed.name, fields, constants: parsed.constants });
        let shape = self.shape(&message);
        if shape.values > MAX_DEFAULT_VALUES || shape.bytes > MAX_DEFAULT_BYTES {
            return Err(DefinitionError::TooLarge { line: parsed.line, type_name: name.clone() });
        }
        let message = match self.known.get(name) {
            // Share the known instance so equal types stay one allocation.
            Some(known) if **known == *message => Arc::clone(known),
            Some(_) => return Err(DefinitionError::Conflict { line: parsed.line, type_name: name.clone() }),
            None => message,
        };
        self.resolved.insert(name.clone(), Arc::clone(&message));
        Ok(message)
    }

    /// Resolves the definitions no root referenced (so their errors surface too) and
    /// returns every type that is new to the registry.
    fn finish(mut self) -> Result<HashMap<TypeName, Arc<MessageType>>, DefinitionError> {
        let mut rest: Vec<(TypeName, usize)> = self.parsed.values().map(|m| (m.name.clone(), m.line)).collect();
        rest.sort();
        for (name, line) in rest {
            self.resolve(&name, line, 0)?;
        }
        let known = self.known;
        Ok(self.resolved.into_iter().filter(|(name, _)| !known.contains_key(name)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CodedError;
    use crate::msgdef::types::Primitive;

    const DELIMITER: &str = "================================================================================";

    /// Joins a root definition and `(name, definition)` dependencies like rosbag2 does.
    fn full_text(root: &str, deps: &[(&str, &str)]) -> String {
        let mut text = root.to_owned();
        for (name, definition) in deps {
            text.push_str(&format!("\n{DELIMITER}\nMSG: {name}\n{definition}"));
        }
        text
    }

    fn error(type_name: &str, text: &str) -> DefinitionError {
        TypeRegistry::new().add_message(type_name, text).unwrap_err()
    }

    fn syntax_line(type_name: &str, text: &str) -> (usize, SyntaxError) {
        match error(type_name, text) {
            DefinitionError::Syntax { line, error } => (line, error),
            other => panic!("expected a syntax error, got {other:?}"),
        }
    }

    #[test]
    fn nested_types_resolve_from_the_text() {
        let text = full_text(
            "std_msgs/Header header\nPose[] poses",
            &[
                ("std_msgs/Header", "builtin_interfaces/Time stamp\nstring frame_id"),
                ("builtin_interfaces/Time", "int32 sec\nuint32 nanosec"),
                ("pkg/Pose", "Point position\nPoint orientation"),
                ("pkg/Point", "float64 x\nfloat64 y"),
            ],
        );
        let mut registry = TypeRegistry::new();
        let root = registry.add_message("pkg/msg/Poses", &text).unwrap();
        let poses = root.field("poses").unwrap();
        assert_eq!(poses.ty.array, Some(Array::Unbounded));
        let ElementType::Message(pose) = &poses.ty.element else { panic!("poses is not a message array") };
        // Both `Point` fields share one resolved type.
        let position = pose.field("position").unwrap().ty.message().unwrap();
        assert!(Arc::ptr_eq(position, pose.field("orientation").unwrap().ty.message().unwrap()));
        assert_eq!(position.field("x").unwrap().ty.element, ElementType::Primitive(Primitive::Float64));
        assert_eq!(registry.messages().count(), 5);
        assert!(registry.message("builtin_interfaces/msg/Time").is_some());
    }

    #[test]
    fn known_types_fill_in_missing_dependencies() {
        let mut registry = TypeRegistry::new();
        let point = registry.add_message("pkg/Point", "float64 x").unwrap();
        let line = registry.add_message("pkg/Line", "Point a\nPoint b").unwrap();
        assert!(Arc::ptr_eq(&point, line.field("a").unwrap().ty.message().unwrap()));
        // Repeating an identical dependency shares the known instance.
        let other = registry.add_message("pkg/Other", &full_text("Point p", &[("pkg/Point", "float64 x")])).unwrap();
        assert!(Arc::ptr_eq(&point, other.field("p").unwrap().ty.message().unwrap()));
    }

    #[test]
    fn conflicting_definitions_fail_and_leave_the_registry_unchanged() {
        let mut registry = TypeRegistry::new();
        registry.add_message("pkg/Point", "float64 x").unwrap();
        let text = full_text("Point p", &[("pkg/Point", "float32 x")]);
        let err = registry.add_message("pkg/Holder", &text).unwrap_err();
        assert_eq!(err, DefinitionError::Conflict { line: 3, type_name: TypeName::parse("pkg/Point").unwrap() });
        assert_eq!(err.code(), crate::error::ErrorCode::AlreadyExists);
        assert!(registry.message("pkg/Holder").is_none());
        assert_eq!(registry.messages().count(), 1);
    }

    #[test]
    fn services_split_at_the_separator() {
        let text = full_text("# request\nPoint goal\nint32 A=1\n---\n# response\nbool ok\n", &[("pkg/Point", "float64 x")]);
        let mut registry = TypeRegistry::new();
        let service = registry.add_service("pkg/srv/Go", &text).unwrap();
        assert_eq!(service.request.name.to_string(), "pkg/Go_Request");
        assert!(service.request.field("goal").is_some() && service.request.constant("A").is_some());
        assert_eq!(service.response.fields.len(), 1);
        assert!(registry.message("pkg/srv/Go_Response").is_some());
        assert!(registry.service("pkg/srv/Go").is_some());
        // Empty request and response are valid.
        assert!(registry.add_service("pkg/Empty", "---").unwrap().request.fields.is_empty());
    }

    // The error cases below each check the reported line.

    #[test]
    fn unknown_primitive_is_a_missing_type() {
        let err = error("pkg/T", "int32 a\nint33 b");
        assert_eq!(err, DefinitionError::MissingType { line: 2, type_name: "pkg/int33".into() });
        assert_eq!(err.code(), crate::error::ErrorCode::NotFound);
    }

    #[test]
    fn missing_dependency_reports_the_referencing_line() {
        let text = full_text("Point p", &[("pkg/Point", "float64 x\ngeometry_msgs/Vector3 v")]);
        assert_eq!(error("pkg/T", &text), DefinitionError::MissingType { line: 5, type_name: "geometry_msgs/Vector3".into() });
    }

    #[test]
    fn missing_name() {
        assert_eq!(syntax_line("pkg/T", "int32 a\n\nfloat64   # no name"), (3, SyntaxError::MissingName));
    }

    #[test]
    fn invalid_field_name() {
        assert_eq!(syntax_line("pkg/T", "int32 1abc"), (1, SyntaxError::InvalidName("1abc".into())));
        assert_eq!(syntax_line("pkg/T", "int32 a\nint32 a-b"), (2, SyntaxError::InvalidName("a-b".into())));
    }

    #[test]
    fn malformed_types() {
        assert_eq!(syntax_line("pkg/T", "int32 a\nint32[3 b"), (2, SyntaxError::InvalidType("int32[3".into())));
        assert_eq!(syntax_line("pkg/T", "a/b/c d"), (1, SyntaxError::InvalidType("a/b/c".into())));
    }

    #[test]
    fn invalid_bounds() {
        assert_eq!(syntax_line("pkg/T", "int32[x] a"), (1, SyntaxError::InvalidBound("int32[x]".into())));
        assert_eq!(syntax_line("pkg/T", "\nint32[0] a"), (2, SyntaxError::InvalidBound("int32[0]".into())));
        assert_eq!(syntax_line("pkg/T", "string<=-1 s"), (1, SyntaxError::InvalidBound("string<=-1".into())));
        assert_eq!(syntax_line("pkg/T", "int32[<=99999999999] a"), (1, SyntaxError::InvalidBound("int32[<=99999999999]".into())));
    }

    #[test]
    fn invalid_values() {
        let (line, err) = syntax_line("pkg/T", "uint8 A=1\nuint8 B=300");
        assert_eq!((line, err), (2, SyntaxError::InvalidValue { ty: "uint8".into(), value: "300".into() }));
        assert!(matches!(syntax_line("pkg/T", "bool b maybe"), (1, SyntaxError::InvalidValue { .. })));
        assert!(matches!(syntax_line("pkg/T", "float64 x\nfloat64 y abc"), (2, SyntaxError::InvalidValue { .. })));
        assert!(matches!(syntax_line("pkg/T", "int32[] a [1,,2]"), (1, SyntaxError::InvalidValue { .. })));
        assert!(matches!(syntax_line("pkg/T", "int32[] a 1"), (1, SyntaxError::InvalidValue { .. })));
    }

    #[test]
    fn constant_of_array_or_message_type() {
        assert_eq!(syntax_line("pkg/T", "int32[] A=1"), (1, SyntaxError::InvalidConstantType("int32[]".into())));
        assert_eq!(syntax_line("pkg/T", "\n\nPoint A=1"), (3, SyntaxError::InvalidConstantType("Point".into())));
    }

    #[test]
    fn default_on_message_field() {
        assert_eq!(syntax_line("pkg/T", "Point p 0"), (1, SyntaxError::MessageDefault("Point".into())));
    }

    #[test]
    fn array_default_of_wrong_length() {
        assert_eq!(syntax_line("pkg/T", "int32[3] a [1, 2]"), (1, SyntaxError::ArrayLength { ty: "int32[3]".into(), len: 2 }));
        assert_eq!(syntax_line("pkg/T", "int32[<=1] a [1, 2]"), (1, SyntaxError::ArrayLength { ty: "int32[<=1]".into(), len: 2 }));
    }

    #[test]
    fn string_longer_than_its_bound() {
        assert_eq!(syntax_line("pkg/T", "string<=3 S=\"abcd\""), (1, SyntaxError::StringTooLong { bound: 3, len: 4 }));
    }

    #[test]
    fn duplicate_names() {
        assert_eq!(syntax_line("pkg/T", "int32 a\nint32 B=1\nfloat64 a"), (3, SyntaxError::DuplicateName("a".into())));
        assert_eq!(syntax_line("pkg/T", "int32 A=1\nint32 A=2"), (2, SyntaxError::DuplicateName("A".into())));
    }

    #[test]
    fn separators_in_the_wrong_place() {
        assert_eq!(syntax_line("pkg/T", "int32 a\n---\nint32 b"), (2, SyntaxError::UnexpectedSeparator));
        let err = TypeRegistry::new().add_service("pkg/S", "int32 a\n---\nint32 b\n---\nint32 c").unwrap_err();
        assert_eq!(err, DefinitionError::Syntax { line: 4, error: SyntaxError::UnexpectedSeparator });
        let err = TypeRegistry::new().add_service("pkg/S", "int32 a\nint32 b").unwrap_err();
        assert_eq!(err, DefinitionError::Syntax { line: 2, error: SyntaxError::MissingSeparator });
    }

    #[test]
    fn delimiter_without_header() {
        let text = format!("int32 a\n{DELIMITER}\nint32 b");
        assert_eq!(syntax_line("pkg/T", &text), (3, SyntaxError::MissingHeader));
        let text = format!("int32 a\n{DELIMITER}\n");
        assert_eq!(syntax_line("pkg/T", &text), (2, SyntaxError::MissingHeader));
        let text = format!("int32 a\n{DELIMITER}\nMSG: not a type");
        assert_eq!(syntax_line("pkg/T", &text), (3, SyntaxError::InvalidType("not a type".into())));
    }

    #[test]
    fn idl_dependencies_are_unsupported() {
        let text = format!("int32 a\n{DELIMITER}\nIDL: pkg/msg/X\nmodule pkg {{}};");
        let err = error("pkg/T", &text);
        assert_eq!(err, DefinitionError::Unsupported { line: 3, format: "IDL".into() });
        assert_eq!(err.code(), crate::error::ErrorCode::Unimplemented);
    }

    #[test]
    fn duplicate_dependency() {
        let text = full_text("Point p", &[("pkg/Point", "float64 x"), ("pkg/Point", "float64 x")]);
        assert_eq!(error("pkg/T", &text), DefinitionError::DuplicateType { line: 6, type_name: TypeName::parse("pkg/Point").unwrap() });
    }

    #[test]
    fn recursive_types() {
        let text = full_text("A a", &[("pkg/A", "int32 x\nB b"), ("pkg/B", "A a")]);
        assert_eq!(error("pkg/T", &text), DefinitionError::Recursive { line: 8, type_name: TypeName::parse("pkg/A").unwrap() });
        assert_eq!(error("pkg/T", "T self_"), DefinitionError::Recursive { line: 1, type_name: TypeName::parse("pkg/T").unwrap() });
    }

    /// `L0 first` with a chain of `levels` nested types below the root.
    fn chain(levels: usize) -> String {
        let deps: Vec<(String, String)> = (0..levels)
            .map(|i| (format!("pkg/L{i}"), if i + 1 < levels { format!("L{} next", i + 1) } else { "int32 x".to_owned() }))
            .collect();
        let deps: Vec<(&str, &str)> = deps.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
        full_text("L0 first", &deps)
    }

    #[test]
    fn nesting_depth_is_limited() {
        assert!(TypeRegistry::new().add_message("pkg/T", &chain(MAX_DEPTH)).is_ok());
        let err = error("pkg/T", &chain(MAX_DEPTH + 1));
        assert!(matches!(&err, DefinitionError::TooDeep { type_name, .. } if type_name.name() == format!("L{MAX_DEPTH}")), "{err:?}");
    }

    /// Types resolved near the root, reused deep down, still count with their whole
    /// subtree: `A0..A{n}` hangs below the root and again below the chain `B1..B{n}`.
    #[test]
    fn reused_types_count_towards_the_depth() {
        let n = MAX_DEPTH - 1;
        let mut deps: Vec<(String, String)> =
            (0..=n).map(|i| (format!("pkg/A{i}"), if i < n { format!("A{} next", i + 1) } else { "int32 x".to_owned() })).collect();
        deps.extend((1..=n).map(|i| (format!("pkg/B{i}"), if i < n { format!("B{} next", i + 1) } else { "A0 a".to_owned() })));
        let deps: Vec<(&str, &str)> = deps.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
        let err = error("pkg/T", &full_text("A0 a\nB1 b", &deps));
        assert!(matches!(&err, DefinitionError::TooDeep { .. }), "{err:?}");

        // The same across registrations: a deep known type below a deep new chain.
        let mut registry = TypeRegistry::new();
        registry.add_message("pkg/Deep", &chain(MAX_DEPTH - 1)).unwrap();
        let deps: Vec<(String, String)> =
            (0..4).map(|i| (format!("pkg/C{i}"), if i < 3 { format!("C{} next", i + 1) } else { "Deep d".to_owned() })).collect();
        let deps: Vec<(&str, &str)> = deps.iter().map(|(n, d)| (n.as_str(), d.as_str())).collect();
        let err = registry.add_message("pkg/Holder", &full_text("C0 c", &deps)).unwrap_err();
        assert!(matches!(&err, DefinitionError::TooDeep { .. }), "{err:?}");
        // Shallow reuse is fine.
        assert!(registry.add_message("pkg/Shallow", "Deep d").is_ok());
    }

    #[test]
    fn huge_fixed_arrays_are_refused() {
        let err = error("pkg/T", "uint8[4294967295] data");
        assert!(matches!(&err, DefinitionError::TooLarge { line: 1, .. }), "{err:?}");
        // Arrays of messages multiply.
        let err = error("pkg/T", &full_text("Inner[100000] a", &[("pkg/Inner", "float64[100000] v")]));
        assert!(matches!(&err, DefinitionError::TooLarge { .. }), "{err:?}");
        let err = error("pkg/T", &full_text("Inner[3000] a", &[("pkg/Inner", "string[1000] v")]));
        assert!(matches!(&err, DefinitionError::TooLarge { .. }), "{err:?}");
        // Real sizes are fine: a 1 MiB buffer, covariances, unbounded arrays.
        assert!(TypeRegistry::new().add_message("pkg/T", "uint8[1048576] buffer\nfloat64[36] covariance\nfloat64[] data").is_ok());
    }

    #[test]
    fn texts_and_registries_are_bounded() {
        let text = format!("int32 a\n#{}", "x".repeat(MAX_TEXT_BYTES));
        assert!(matches!(error("pkg/T", &text), DefinitionError::TextTooLong { .. }));
        let mut registry = TypeRegistry::new();
        for i in 0..MAX_TYPES {
            registry.add_message(&format!("pkg/T{i}"), "int32 a").unwrap();
        }
        let err = registry.add_message("pkg/Last", "int32 a").unwrap_err();
        assert_eq!(err, DefinitionError::RegistryFull);
        assert_eq!(err.code(), crate::error::ErrorCode::ResourceExhausted);
        // Known types can be registered again.
        assert!(registry.add_message("pkg/T0", "int32 a").is_ok());
    }

    #[test]
    fn nan_defaults_register_again() {
        let mut registry = TypeRegistry::new();
        registry.add_message("pkg/A", "float64 x nan\nfloat32 Y=nan").unwrap();
        registry.add_message("pkg/A", "float64 x nan\nfloat32 Y=nan").unwrap();
        registry.add_message("pkg/B", &full_text("A a", &[("pkg/A", "float64 x nan\nfloat32 Y=nan")])).unwrap();
    }

    #[test]
    fn string_bounds_count_bytes_and_utf16_units() {
        assert_eq!(syntax_line("pkg/T", "string<=3 s \"äö\""), (1, SyntaxError::StringTooLong { bound: 3, len: 4 }));
        assert!(TypeRegistry::new().add_message("pkg/T", "string<=4 s \"äö\"").is_ok());
        assert_eq!(syntax_line("pkg/T", "wstring<=1 W=\"😀\""), (1, SyntaxError::StringTooLong { bound: 1, len: 2 }));
        assert!(TypeRegistry::new().add_message("pkg/T", "wstring<=2 W=\"😀\"").is_ok());
    }

    #[test]
    fn a_repeated_service_still_brings_new_types() {
        let mut registry = TypeRegistry::new();
        registry.add_service("pkg/S", "int32 a\n---\nint32 b").unwrap();
        registry.add_service("pkg/S", &full_text("int32 a\n---\nint32 b", &[("pkg/Extra", "int32 x")])).unwrap();
        assert!(registry.message("pkg/Extra").is_some());
    }

    #[test]
    fn invalid_type_name() {
        let err = error("not a type", "int32 a");
        assert_eq!(err, DefinitionError::InvalidTypeName { name: "not a type".into() });
        assert_eq!(err.line(), None);
    }
}
