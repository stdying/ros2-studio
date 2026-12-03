//! Errors of CDR decoding.

use std::fmt;

use crate::error::{CodedError, ErrorCode};
use crate::msgdef::TypeName;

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
