//! Errors of definition parsing and resolution.

use std::fmt;

use super::types::TypeName;
use crate::error::{CodedError, ErrorCode};

/// A definition text could not be parsed or resolved. Line numbers are 1-based and count
/// lines of the whole text passed in (dependencies included).
#[derive(Clone, PartialEq, Debug)]
pub enum DefinitionError {
    /// The type name the text was registered under is malformed.
    InvalidTypeName { name: String },
    /// A line is not valid msg/srv syntax.
    Syntax { line: usize, error: SyntaxError },
    /// A referenced type is defined neither in the text nor in the registry.
    MissingType { line: usize, type_name: String },
    /// A type contains itself, directly or through other types.
    Recursive { line: usize, type_name: TypeName },
    /// Types are nested deeper than [`MAX_DEPTH`](super::MAX_DEPTH).
    TooDeep { line: usize, type_name: TypeName },
    /// The text defines the same type twice.
    DuplicateType { line: usize, type_name: TypeName },
    /// The text defines a type differently from the definition already registered.
    Conflict { line: usize, type_name: TypeName },
    /// A dependency is given in a format this parser does not read (`IDL:`).
    Unsupported { line: usize, format: String },
    /// The default message of a type is larger than [`MAX_DEFAULT_VALUES`](super::MAX_DEFAULT_VALUES)
    /// values or [`MAX_DEFAULT_BYTES`](super::MAX_DEFAULT_BYTES) bytes (huge fixed-size arrays).
    TooLarge { line: usize, type_name: TypeName },
    /// The text is longer than [`MAX_TEXT_BYTES`](super::MAX_TEXT_BYTES).
    TextTooLong { len: usize },
    /// The registry would hold more than [`MAX_TYPES`](super::MAX_TYPES) types.
    RegistryFull,
}

impl CodedError for DefinitionError {
    fn code(&self) -> ErrorCode {
        match self {
            DefinitionError::MissingType { .. } => ErrorCode::NotFound,
            DefinitionError::Conflict { .. } => ErrorCode::AlreadyExists,
            DefinitionError::Unsupported { .. } => ErrorCode::Unimplemented,
            DefinitionError::RegistryFull => ErrorCode::ResourceExhausted,
            DefinitionError::InvalidTypeName { .. }
            | DefinitionError::Syntax { .. }
            | DefinitionError::Recursive { .. }
            | DefinitionError::TooDeep { .. }
            | DefinitionError::TooLarge { .. }
            | DefinitionError::TextTooLong { .. }
            | DefinitionError::DuplicateType { .. } => ErrorCode::InvalidArgument,
        }
    }

    /// A definition does not change by itself; retrying the same text fails the same way.
    fn retryable(&self) -> bool {
        false
    }
}

impl DefinitionError {
    /// The 1-based line of the text the error is about.
    pub fn line(&self) -> Option<usize> {
        match self {
            DefinitionError::InvalidTypeName { .. } | DefinitionError::TextTooLong { .. } | DefinitionError::RegistryFull => None,
            DefinitionError::Syntax { line, .. }
            | DefinitionError::MissingType { line, .. }
            | DefinitionError::Recursive { line, .. }
            | DefinitionError::TooDeep { line, .. }
            | DefinitionError::TooLarge { line, .. }
            | DefinitionError::DuplicateType { line, .. }
            | DefinitionError::Conflict { line, .. }
            | DefinitionError::Unsupported { line, .. } => Some(*line),
        }
    }
}

impl fmt::Display for DefinitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DefinitionError::InvalidTypeName { name } => write!(f, "invalid type name `{name}`"),
            DefinitionError::Syntax { line, error } => write!(f, "line {line}: {error}"),
            DefinitionError::MissingType { line, type_name } => write!(f, "line {line}: type `{type_name}` is not defined"),
            DefinitionError::Recursive { line, type_name } => write!(f, "line {line}: type `{type_name}` contains itself"),
            DefinitionError::TooDeep { line, type_name } => {
                write!(f, "line {line}: type `{type_name}` is nested more than {} levels deep", super::MAX_DEPTH)
            }
            DefinitionError::DuplicateType { line, type_name } => write!(f, "line {line}: type `{type_name}` is defined twice"),
            DefinitionError::Conflict { line, type_name } => {
                write!(f, "line {line}: type `{type_name}` differs from the definition already known")
            }
            DefinitionError::Unsupported { line, format } => write!(f, "line {line}: `{format}` definitions are not supported"),
            DefinitionError::TooLarge { line, type_name } => {
                write!(f, "line {line}: the fixed-size arrays of type `{type_name}` make its messages too large")
            }
            DefinitionError::TextTooLong { len } => {
                write!(f, "the definition text has {len} bytes, more than {}", super::MAX_TEXT_BYTES)
            }
            DefinitionError::RegistryFull => write!(f, "more than {} types are registered", super::MAX_TYPES),
        }
    }
}

impl std::error::Error for DefinitionError {}

/// What is wrong with a line.
#[derive(Clone, PartialEq, Debug)]
pub enum SyntaxError {
    /// A type without a field or constant name.
    MissingName,
    /// A field or constant name that is not `[A-Za-z][A-Za-z0-9_]*`.
    InvalidName(String),
    /// An unknown or malformed type (`int33`, `pkg/a/b`, `int32[3`).
    InvalidType(String),
    /// A malformed array or string bound (`int32[x]`, `int32[0]`, `string<=-1`).
    InvalidBound(String),
    /// A constant or default that does not parse as its type or is out of its range.
    InvalidValue { ty: String, value: String },
    /// A constant of array or message type.
    InvalidConstantType(String),
    /// A default value on a message-typed field.
    MessageDefault(String),
    /// An array default with the wrong number of elements.
    ArrayLength { ty: String, len: usize },
    /// A string value longer than its bound.
    StringTooLong { bound: u32, len: usize },
    /// Two fields or constants with the same name.
    DuplicateName(String),
    /// `---` in a message, or a second `---` in a service.
    UnexpectedSeparator,
    /// A service without `---`.
    MissingSeparator,
    /// A `====` line not followed by `MSG: package/Type`.
    MissingHeader,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyntaxError::MissingName => f.write_str("missing field or constant name"),
            SyntaxError::InvalidName(name) => write!(f, "invalid name `{name}`"),
            SyntaxError::InvalidType(ty) => write!(f, "invalid type `{ty}`"),
            SyntaxError::InvalidBound(ty) => write!(f, "invalid array or string bound in `{ty}`"),
            SyntaxError::InvalidValue { ty, value } => write!(f, "`{value}` is not a valid `{ty}` value"),
            SyntaxError::InvalidConstantType(ty) => write!(f, "constants must be primitives or strings, not `{ty}`"),
            SyntaxError::MessageDefault(ty) => write!(f, "fields of message type `{ty}` cannot have default values"),
            SyntaxError::ArrayLength { ty, len } => write!(f, "a default with {len} elements does not fit `{ty}`"),
            SyntaxError::StringTooLong { bound, len } => {
                write!(f, "a string of length {len} (bytes, or UTF-16 units for wstring) exceeds the bound {bound}")
            }
            SyntaxError::DuplicateName(name) => write!(f, "`{name}` is defined twice"),
            SyntaxError::UnexpectedSeparator => f.write_str("unexpected `---`"),
            SyntaxError::MissingSeparator => f.write_str("a service needs a `---` line between request and response"),
            SyntaxError::MissingHeader => f.write_str("a `====` line must be followed by `MSG: package/Type`"),
        }
    }
}
