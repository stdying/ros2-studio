//! Field paths (`pose.position.x`, `ranges[3]`, `markers[0].points[2].y`) for Panel
//! bindings, queries and monitor rules.

use std::fmt;
use std::str::FromStr;

use super::types::{Array, FieldType, MessageType};
use crate::error::{CodedError, ErrorCode};

/// One step of a field path.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum PathSegment {
    /// `.name` (or the leading name).
    Field(String),
    /// `[index]`
    Index(u32),
}

/// A path from a message to one of its fields or array elements. Starts with a field
/// name; each later step is `.field` or `[index]`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FieldPath {
    segments: Vec<PathSegment>,
}

impl FieldPath {
    pub fn parse(text: &str) -> Result<FieldPath, PathError> {
        let syntax = |column: usize| PathError::Syntax { path: text.to_owned(), column };
        let bytes = text.as_bytes();
        let mut segments = Vec::new();
        let mut i = 0;
        loop {
            // A field name: at the start and after every `.`.
            let start = i;
            if !bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
                return Err(syntax(i + 1));
            }
            while bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                i += 1;
            }
            segments.push(PathSegment::Field(text[start..i].to_owned()));
            // Any number of `[index]`, then `.`, or the end.
            loop {
                match bytes.get(i) {
                    None => return Ok(FieldPath { segments }),
                    Some(b'.') => {
                        i += 1;
                        break;
                    }
                    Some(b'[') => {
                        let digits = i + 1;
                        let mut end = digits;
                        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                            end += 1;
                        }
                        if bytes.get(end) != Some(&b']') {
                            return Err(syntax(end + 1));
                        }
                        let index = text[digits..end].parse().map_err(|_| syntax(digits + 1))?;
                        segments.push(PathSegment::Index(index));
                        i = end + 1;
                    }
                    Some(_) => return Err(syntax(i + 1)),
                }
            }
        }
    }

    pub fn segments(&self) -> &[PathSegment] {
        &self.segments
    }

    /// The type the path leads to inside `message`: a field type, or an element type after
    /// an index. Indexes past the size of fixed or bounded arrays fail; indexes into
    /// unbounded arrays can only be checked against a value.
    pub fn resolve(&self, message: &MessageType) -> Result<FieldType, PathError> {
        let mut current: Option<FieldType> = None;
        for (i, segment) in self.segments.iter().enumerate() {
            let at = || FieldPath { segments: self.segments[..=i].to_vec() }.to_string();
            current = Some(match segment {
                PathSegment::Field(name) => {
                    let container = match &current {
                        None => message,
                        Some(ty) => ty.message().ok_or_else(|| PathError::NotAMessage { at: at(), ty: ty.to_string() })?,
                    };
                    let field = container.field(name).ok_or_else(|| PathError::NoSuchField {
                        at: at(),
                        type_name: container.name.to_string(),
                        field: name.clone(),
                    })?;
                    field.ty.clone()
                }
                PathSegment::Index(index) => {
                    // The grammar puts a field before every index.
                    let ty = current.as_ref().ok_or_else(|| PathError::NotAnArray { at: at(), ty: message.name.to_string() })?;
                    match ty.array {
                        None => return Err(PathError::NotAnArray { at: at(), ty: ty.to_string() }),
                        Some(Array::Fixed(len) | Array::Bounded(len)) if *index >= len => {
                            return Err(PathError::IndexOutOfRange { at: at(), index: *index, len })
                        }
                        Some(_) => ty.element_type(),
                    }
                }
            });
        }
        // Parsing never yields an empty path.
        current.ok_or_else(|| PathError::Syntax { path: String::new(), column: 1 })
    }
}

impl FromStr for FieldPath {
    type Err = PathError;

    fn from_str(s: &str) -> Result<FieldPath, PathError> {
        FieldPath::parse(s)
    }
}

impl fmt::Display for FieldPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, segment) in self.segments.iter().enumerate() {
            match segment {
                PathSegment::Field(name) if i == 0 => f.write_str(name)?,
                PathSegment::Field(name) => write!(f, ".{name}")?,
                PathSegment::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

/// A field path is malformed or does not fit a message type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PathError {
    /// The text is not a path; `column` is the 1-based byte position of the problem.
    Syntax { path: String, column: usize },
    /// The message type has no such field. `at` is the path up to the missing field.
    NoSuchField { at: String, type_name: String, field: String },
    /// `.field` after something that is not a message.
    NotAMessage { at: String, ty: String },
    /// `[index]` after something that is not an array.
    NotAnArray { at: String, ty: String },
    /// `[index]` past the size of a fixed or bounded array.
    IndexOutOfRange { at: String, index: u32, len: u32 },
}

impl CodedError for PathError {
    fn code(&self) -> ErrorCode {
        match self {
            PathError::NoSuchField { .. } => ErrorCode::NotFound,
            PathError::Syntax { .. } | PathError::NotAMessage { .. } | PathError::NotAnArray { .. } | PathError::IndexOutOfRange { .. } => {
                ErrorCode::InvalidArgument
            }
        }
    }

    fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Syntax { path, column } => write!(f, "invalid field path `{path}` at column {column}"),
            PathError::NoSuchField { at, type_name, field } => write!(f, "`{at}`: `{type_name}` has no field `{field}`"),
            PathError::NotAMessage { at, ty } => write!(f, "`{at}`: `{ty}` has no fields"),
            PathError::NotAnArray { at, ty } => write!(f, "`{at}`: `{ty}` is not an array"),
            PathError::IndexOutOfRange { at, index, len } => write!(f, "`{at}`: index {index} is past the array size {len}"),
        }
    }
}

impl std::error::Error for PathError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msgdef::types::{ElementType, Primitive};
    use crate::msgdef::TypeRegistry;
    use std::sync::Arc;

    fn scan() -> Arc<MessageType> {
        let text = "Header header\n\
                    float32[] ranges\n\
                    float64[9] k\n\
                    Point[<=2] corners\n\
                    Pose pose\n\
                    ================================================================================\n\
                    MSG: pkg/Header\n\
                    string frame_id\n\
                    ================================================================================\n\
                    MSG: pkg/Pose\n\
                    Point position\n\
                    ================================================================================\n\
                    MSG: pkg/Point\n\
                    float64 x\n\
                    float64 y\n";
        TypeRegistry::new().add_message("pkg/Scan", text).unwrap()
    }

    fn resolve(path: &str) -> Result<FieldType, PathError> {
        FieldPath::parse(path)?.resolve(&scan())
    }

    #[test]
    fn paths_round_trip() {
        for text in ["pose.position.x", "ranges[3]", "corners[1].y", "a[0][1].b_2", "x"] {
            assert_eq!(FieldPath::parse(text).unwrap().to_string(), text);
        }
        let path: FieldPath = "ranges[3]".parse().unwrap();
        assert_eq!(path.segments(), [PathSegment::Field("ranges".into()), PathSegment::Index(3)]);
    }

    #[test]
    fn malformed_paths_report_the_column() {
        for (text, column) in [
            ("", 1),
            (".x", 1),
            ("pose.", 6),
            ("pose..x", 6),
            ("ranges[", 8),
            ("ranges[x]", 8),
            ("ranges[-1]", 8),
            ("ranges[1", 9),
            ("pose position", 5),
            ("[0]", 1),
            ("ranges[99999999999]", 8),
        ] {
            assert_eq!(FieldPath::parse(text), Err(PathError::Syntax { path: text.into(), column }), "{text}");
        }
    }

    #[test]
    fn nested_fields_and_indexes_resolve() {
        assert_eq!(resolve("pose.position.x").unwrap().element, ElementType::Primitive(Primitive::Float64));
        assert_eq!(resolve("header.frame_id").unwrap().element, ElementType::String { wide: false, bound: None });
        let ranges = resolve("ranges").unwrap();
        assert_eq!(ranges.to_string(), "float32[]");
        assert_eq!(resolve("ranges[1000]").unwrap().to_string(), "float32");
        assert_eq!(resolve("k[8]").unwrap().to_string(), "float64");
        assert_eq!(resolve("corners[1].y").unwrap().to_string(), "float64");
        assert_eq!(resolve("corners").unwrap().to_string(), "pkg/Point[<=2]");
    }

    #[test]
    fn paths_that_do_not_fit_the_type() {
        assert_eq!(
            resolve("pose.position.z"),
            Err(PathError::NoSuchField { at: "pose.position.z".into(), type_name: "pkg/Point".into(), field: "z".into() })
        );
        assert_eq!(resolve("nope").unwrap_err().code(), ErrorCode::NotFound);
        assert_eq!(resolve("pose.position.x.y"), Err(PathError::NotAMessage { at: "pose.position.x.y".into(), ty: "float64".into() }));
        assert_eq!(resolve("corners.x"), Err(PathError::NotAMessage { at: "corners.x".into(), ty: "pkg/Point[<=2]".into() }));
        assert_eq!(resolve("pose[0]"), Err(PathError::NotAnArray { at: "pose[0]".into(), ty: "pkg/Pose".into() }));
        assert_eq!(resolve("ranges[0][0]"), Err(PathError::NotAnArray { at: "ranges[0][0]".into(), ty: "float32".into() }));
        assert_eq!(resolve("k[9]"), Err(PathError::IndexOutOfRange { at: "k[9]".into(), index: 9, len: 9 }));
        assert_eq!(resolve("corners[2].x"), Err(PathError::IndexOutOfRange { at: "corners[2]".into(), index: 2, len: 2 }));
    }
}
