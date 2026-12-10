//! The type tree: resolved message and service types.

use std::fmt;
use std::sync::Arc;

/// A ROS interface type name, normalized to `package/Name`.
///
/// Accepts the short form used inside definitions (`geometry_msgs/Point`) and the full
/// forms used by topics, MCAP schemas and the Agent (`geometry_msgs/msg/Point`,
/// `std_srvs/srv/SetBool`). Displays as the short form.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct TypeName {
    package: String,
    name: String,
}

impl TypeName {
    /// Parses `package/Name` or `package/{msg,srv,action}/Name`; `None` if malformed.
    pub fn parse(s: &str) -> Option<TypeName> {
        let parts: Vec<&str> = s.split('/').collect();
        let (package, name) = match parts.as_slice() {
            [package, name] => (*package, *name),
            [package, "msg" | "srv" | "action", name] => (*package, *name),
            _ => return None,
        };
        TypeName::new(package, name)
    }

    /// Builds a name from its parts; `None` if either is not an identifier.
    pub fn new(package: &str, name: &str) -> Option<TypeName> {
        (is_identifier(package) && is_identifier(name)).then(|| TypeName { package: package.to_owned(), name: name.to_owned() })
    }

    pub fn package(&self) -> &str {
        &self.package
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// A name in the same package with `suffix` appended (`Foo` -> `Foo_Request`).
    pub(crate) fn with_suffix(&self, suffix: &str) -> TypeName {
        TypeName { package: self.package.clone(), name: format!("{}{suffix}", self.name) }
    }
}

impl fmt::Display for TypeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.package, self.name)
    }
}

/// `[A-Za-z][A-Za-z0-9_]*`: package, type, field and constant names.
pub(crate) fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A primitive (non-string) type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Primitive {
    Bool,
    /// `byte`: an opaque octet.
    Byte,
    /// `char`: an unsigned 8-bit integer in ROS 2.
    Char,
    Float32,
    Float64,
    Int8,
    UInt8,
    Int16,
    UInt16,
    Int32,
    UInt32,
    Int64,
    UInt64,
}

impl Primitive {
    pub(crate) fn from_name(name: &str) -> Option<Primitive> {
        Some(match name {
            "bool" => Primitive::Bool,
            "byte" => Primitive::Byte,
            "char" => Primitive::Char,
            "float32" => Primitive::Float32,
            "float64" => Primitive::Float64,
            "int8" => Primitive::Int8,
            "uint8" => Primitive::UInt8,
            "int16" => Primitive::Int16,
            "uint16" => Primitive::UInt16,
            "int32" => Primitive::Int32,
            "uint32" => Primitive::UInt32,
            "int64" => Primitive::Int64,
            "uint64" => Primitive::UInt64,
            _ => return None,
        })
    }

    /// The name used in definitions (`float64`, ...).
    pub fn name(self) -> &'static str {
        match self {
            Primitive::Bool => "bool",
            Primitive::Byte => "byte",
            Primitive::Char => "char",
            Primitive::Float32 => "float32",
            Primitive::Float64 => "float64",
            Primitive::Int8 => "int8",
            Primitive::UInt8 => "uint8",
            Primitive::Int16 => "int16",
            Primitive::UInt16 => "uint16",
            Primitive::Int32 => "int32",
            Primitive::UInt32 => "uint32",
            Primitive::Int64 => "int64",
            Primitive::UInt64 => "uint64",
        }
    }

    /// Size in bytes of one value.
    pub fn size(self) -> usize {
        match self {
            Primitive::Bool | Primitive::Byte | Primitive::Char | Primitive::Int8 | Primitive::UInt8 => 1,
            Primitive::Int16 | Primitive::UInt16 => 2,
            Primitive::Float32 | Primitive::Int32 | Primitive::UInt32 => 4,
            Primitive::Float64 | Primitive::Int64 | Primitive::UInt64 => 8,
        }
    }
}

/// The type of one element: a primitive, a string or a nested message.
#[derive(Clone, PartialEq, Debug)]
pub enum ElementType {
    Primitive(Primitive),
    /// `string` / `wstring`, optionally bounded (`string<=10`): in bytes of UTF-8 for
    /// `string`, in UTF-16 code units for `wstring`, as CDR encodes them.
    String {
        wide: bool,
        bound: Option<u32>,
    },
    Message(Arc<MessageType>),
}

impl fmt::Display for ElementType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElementType::Primitive(p) => f.write_str(p.name()),
            ElementType::String { wide, bound } => {
                f.write_str(if *wide { "wstring" } else { "string" })?;
                match bound {
                    Some(n) => write!(f, "<={n}"),
                    None => Ok(()),
                }
            }
            ElementType::Message(m) => write!(f, "{}", m.name),
        }
    }
}

/// The array part of a field type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Array {
    /// `T[N]`
    Fixed(u32),
    /// `T[<=N]`
    Bounded(u32),
    /// `T[]`
    Unbounded,
}

/// The type of a field: an element type, possibly as an array.
#[derive(Clone, PartialEq, Debug)]
pub struct FieldType {
    pub element: ElementType,
    pub array: Option<Array>,
}

impl FieldType {
    /// The type of one element of this (array) type.
    pub fn element_type(&self) -> FieldType {
        FieldType { element: self.element.clone(), array: None }
    }

    /// The nested message type, if this is a (non-array) message.
    pub fn message(&self) -> Option<&Arc<MessageType>> {
        match (&self.element, self.array) {
            (ElementType::Message(m), None) => Some(m),
            _ => None,
        }
    }
}

impl fmt::Display for FieldType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.element)?;
        match self.array {
            None => Ok(()),
            Some(Array::Fixed(n)) => write!(f, "[{n}]"),
            Some(Array::Bounded(n)) => write!(f, "[<={n}]"),
            Some(Array::Unbounded) => f.write_str("[]"),
        }
    }
}

/// A constant or default value.
///
/// Floats compare by bit pattern, so a definition with a `nan` default equals itself (and
/// `0.0` differs from `-0.0`, as the texts do).
#[derive(Clone, Debug)]
pub enum Value {
    Bool(bool),
    /// Signed integers.
    Int(i64),
    /// Unsigned integers, `byte` and `char`.
    UInt(u64),
    Float(f64),
    String(String),
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::UInt(a), Value::UInt(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
            (Value::String(a), Value::String(b)) => a == b,
            _ => false,
        }
    }
}

/// The default value of a field.
#[derive(Clone, PartialEq, Debug)]
pub enum DefaultValue {
    Scalar(Value),
    Array(Vec<Value>),
}

/// A field of a message.
#[derive(Clone, PartialEq, Debug)]
pub struct Field {
    pub name: String,
    pub ty: FieldType,
    pub default: Option<DefaultValue>,
}

/// A constant of a message (`uint8 OK=0`). Constants are never arrays or messages.
#[derive(Clone, PartialEq, Debug)]
pub struct Constant {
    pub name: String,
    pub ty: ElementType,
    pub value: Value,
}

/// A resolved message type: every nested message is resolved, so the tree can be walked
/// (decoded, encoded, browsed) without a registry.
#[derive(Clone, PartialEq, Debug)]
pub struct MessageType {
    pub name: TypeName,
    pub fields: Vec<Field>,
    pub constants: Vec<Constant>,
}

impl MessageType {
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn constant(&self, name: &str) -> Option<&Constant> {
        self.constants.iter().find(|c| c.name == name)
    }
}

/// A resolved service type: request and response messages (`Name_Request`,
/// `Name_Response`).
#[derive(Clone, PartialEq, Debug)]
pub struct ServiceType {
    pub name: TypeName,
    pub request: Arc<MessageType>,
    pub response: Arc<MessageType>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_names_accept_short_and_full_forms() {
        let short = TypeName::parse("geometry_msgs/Point").unwrap();
        assert_eq!(TypeName::parse("geometry_msgs/msg/Point"), Some(short.clone()));
        assert_eq!(short.to_string(), "geometry_msgs/Point");
        assert_eq!(TypeName::parse("std_srvs/srv/SetBool").unwrap().name(), "SetBool");
        for bad in ["Point", "a/b/c", "geometry_msgs/msg/", "/Point", "geometry msgs/Point", "pkg/x/Point", "pkg/1Point"] {
            assert_eq!(TypeName::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn field_types_display_like_definitions() {
        let ty = FieldType { element: ElementType::String { wide: false, bound: Some(5) }, array: Some(Array::Bounded(3)) };
        assert_eq!(ty.to_string(), "string<=5[<=3]");
        let ty = FieldType { element: ElementType::Primitive(Primitive::Float64), array: Some(Array::Fixed(9)) };
        assert_eq!(ty.to_string(), "float64[9]");
        assert_eq!(ty.element_type().to_string(), "float64");
    }
}
