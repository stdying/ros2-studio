//! Errors of CDR decoding and encoding.

use std::fmt;

use crate::error::{CodedError, ErrorCode};
use crate::msgdef::{Primitive, TypeName};

/// A CDR payload does not match its type, or exceeds a decoding limit. Offsets are byte
/// positions in the whole payload (encapsulation header included).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DecodeError {
    /// The payload ends before the value at `offset`.
    Truncated { offset: usize },
    /// The first 4 bytes are not a CDR encapsulation header.
    InvalidHeader { header: [u8; 4] },
    /// A valid encapsulation this decoder does not read (parameter lists, XCDR2).
    UnsupportedEncapsulation { id: u16 },
    /// An array or string length larger than the rest of the payload can hold.
    LengthTooLarge { offset: usize, len: u32 },
    /// A bounded array or string longer than its bound.
    BoundExceeded { offset: usize, len: u32, bound: u32 },
    /// A `wstring` code unit above `0xFFFF`.
    InvalidChar { offset: usize, value: u32 },
    /// More values than [`DecodeLimits::max_values`](super::DecodeLimits).
    TooManyValues { limit: usize },
    /// Messages nested deeper than [`MAX_DEPTH`](crate::msgdef::MAX_DEPTH).
    TooDeep { type_name: TypeName },
}

impl CodedError for DecodeError {
    fn code(&self) -> ErrorCode {
        match self {
            DecodeError::UnsupportedEncapsulation { .. } => ErrorCode::Unimplemented,
            DecodeError::TooManyValues { .. } => ErrorCode::ResourceExhausted,
            DecodeError::Truncated { .. }
            | DecodeError::InvalidHeader { .. }
            | DecodeError::LengthTooLarge { .. }
            | DecodeError::BoundExceeded { .. }
            | DecodeError::InvalidChar { .. }
            | DecodeError::TooDeep { .. } => ErrorCode::InvalidArgument,
        }
    }

    /// Decoding the same bytes fails the same way.
    fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Truncated { offset } => write!(f, "message truncated at byte {offset}"),
            DecodeError::InvalidHeader { header } => {
                write!(f, "invalid CDR header {:02x}{:02x}{:02x}{:02x}", header[0], header[1], header[2], header[3])
            }
            DecodeError::UnsupportedEncapsulation { id } => write!(f, "unsupported CDR encapsulation 0x{id:04x}"),
            DecodeError::LengthTooLarge { offset, len } => write!(f, "length {len} at byte {offset} exceeds the message size"),
            DecodeError::BoundExceeded { offset, len, bound } => write!(f, "length {len} at byte {offset} exceeds the bound {bound}"),
            DecodeError::InvalidChar { offset, value } => write!(f, "invalid wide character 0x{value:x} at byte {offset}"),
            DecodeError::TooManyValues { limit } => write!(f, "message has more than {limit} values"),
            DecodeError::TooDeep { type_name } => write!(f, "type `{type_name}` is nested too deeply"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// A value does not fit the message type it is encoded as. `path` names the offending
/// value (`transforms[1].header.frame_id`; empty for the message itself).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EncodeError {
    /// The value has another shape than the type (`expected` is the type as written in
    /// definitions, e.g. `float64[]`).
    TypeMismatch { path: String, expected: String },
    /// A message value with the wrong number of fields.
    FieldCount { path: String, expected: usize, actual: usize },
    /// A number outside the range of its type.
    OutOfRange { path: String, ty: Primitive },
    /// A fixed-size array with another number of elements.
    WrongLength { path: String, len: usize, expected: u32 },
    /// A bounded array or string longer than its bound (strings: bytes for `string`, UTF-16
    /// code units for `wstring`).
    BoundExceeded { path: String, len: usize, bound: u32 },
    /// A string containing NUL, which C and C++ readers would cut off.
    NulInString { path: String },
}

impl CodedError for EncodeError {
    fn code(&self) -> ErrorCode {
        ErrorCode::InvalidArgument
    }

    /// The same value fails the same way.
    fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = |path: &str| if path.is_empty() { "the message".to_owned() } else { format!("`{path}`") };
        match self {
            EncodeError::TypeMismatch { path, expected } => write!(f, "{} is not a `{expected}` value", at(path)),
            EncodeError::FieldCount { path, expected, actual } => {
                write!(f, "{} has {actual} values for {expected} fields", at(path))
            }
            EncodeError::OutOfRange { path, ty } => write!(f, "{} is out of the range of `{}`", at(path), ty.name()),
            EncodeError::WrongLength { path, len, expected } => {
                write!(f, "{} has {len} elements instead of {expected}", at(path))
            }
            EncodeError::BoundExceeded { path, len, bound } => write!(f, "{} has length {len}, more than {bound}", at(path)),
            EncodeError::NulInString { path } => write!(f, "{} contains a NUL character", at(path)),
        }
    }
}

impl std::error::Error for EncodeError {}
