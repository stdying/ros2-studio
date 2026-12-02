//! Schema-driven CDR (XCDR1) decoding.

use std::sync::Arc;

use bytes::Bytes;

use super::error::DecodeError;
use super::value::{read_primitive, DecodedMessage, DecodedValue, PrimitiveArray};
use super::{DecodeLimits, SLICE_THRESHOLD};
use crate::msgdef::{Array, ElementType, FieldType, MessageType, Primitive, MAX_DEPTH};

/// Size of the encapsulation header; alignment is relative to the end of it.
const HEADER: usize = 4;

/// Decodes a serialized ROS 2 message (4-byte encapsulation header + XCDR1 body) of type
/// `ty`, with the default [`DecodeLimits`].
///
/// Byte arrays and long primitive arrays become slices of `data` (no copy). Never panics on
/// malformed input; allocation is bounded by the payload size and `max_values`.
pub fn decode(ty: &Arc<MessageType>, data: &Bytes) -> Result<DecodedMessage, DecodeError> {
    decode_with(ty, data, &DecodeLimits::default())
}

/// [`decode`] with explicit limits.
pub fn decode_with(ty: &Arc<MessageType>, data: &Bytes, limits: &DecodeLimits) -> Result<DecodedMessage, DecodeError> {
    let header: [u8; HEADER] = data.get(..HEADER).and_then(|h| h.try_into().ok()).ok_or(DecodeError::Truncated { offset: 0 })?;
    let id = u16::from_be_bytes([header[0], header[1]]);
    let big_endian = match id {
        0x0000 => true,
        0x0001 => false,
        // PL_CDR, PLAIN_CDR2, D_CDR2, PL_CDR2 (big and little endian).
        0x0002 | 0x0003 | 0x0006..=0x000b => return Err(DecodeError::UnsupportedEncapsulation { id }),
        _ => return Err(DecodeError::InvalidHeader { header }),
    };
    let mut reader = Reader { data, pos: HEADER, big_endian, values_left: limits.max_values, limit: limits.max_values };
    let fields = reader.fields(ty, 0)?;
    Ok(DecodedMessage::new(Arc::clone(ty), fields))
}

struct Reader<'a> {
    data: &'a Bytes,
    pos: usize,
    big_endian: bool,
    values_left: usize,
    limit: usize,
}

impl Reader<'_> {
    fn fields(&mut self, ty: &MessageType, depth: usize) -> Result<Vec<DecodedValue>, DecodeError> {
        if depth > MAX_DEPTH {
            return Err(DecodeError::TooDeep { type_name: ty.name.clone() });
        }
        if ty.fields.is_empty() {
            // rosidl gives empty messages one `uint8` member so they are valid structs.
            self.take(1)?;
            return Ok(Vec::new());
        }
        self.count(ty.fields.len())?;
        ty.fields.iter().map(|field| self.field(&field.ty, depth)).collect()
    }

    fn field(&mut self, ty: &FieldType, depth: usize) -> Result<DecodedValue, DecodeError> {
        let len = match ty.array {
            None => return self.element(&ty.element, depth),
            Some(Array::Fixed(n)) => n,
            Some(Array::Bounded(bound)) => {
                let offset = self.pos;
                let len = self.length()?;
                if len > bound {
                    return Err(DecodeError::BoundExceeded { offset, len, bound });
                }
                len
            }
            Some(Array::Unbounded) => self.length()?,
        };
        self.array(&ty.element, len, depth)
    }

    fn array(&mut self, element: &ElementType, len: u32, depth: usize) -> Result<DecodedValue, DecodeError> {
        // Every element takes at least `min_size` bytes, so a length the rest of the payload
        // cannot hold is rejected before anything is allocated.
        let min_size = match element {
            ElementType::Primitive(p) => p.size(),
            ElementType::String { .. } => 4,
            ElementType::Message(_) => 1,
        };
        let n = len as usize;
        if n.saturating_mul(min_size) > self.remaining() {
            return Err(DecodeError::LengthTooLarge { offset: self.pos, len });
        }
        if let ElementType::Primitive(p) = element {
            if is_byte_like(*p) || n > SLICE_THRESHOLD {
                if n > 0 {
                    self.align(p.size())?;
                }
                let start = self.pos;
                self.take(n * p.size())?;
                return Ok(DecodedValue::Primitives(PrimitiveArray::new(*p, self.big_endian, self.data.slice(start..self.pos))));
            }
        }
        self.count(n)?;
        let mut values = Vec::with_capacity(n);
        for _ in 0..n {
            values.push(self.element(element, depth)?);
        }
        Ok(DecodedValue::Array(values))
    }

    fn element(&mut self, element: &ElementType, depth: usize) -> Result<DecodedValue, DecodeError> {
        match element {
            ElementType::Primitive(p) => {
                self.align(p.size())?;
                let big_endian = self.big_endian;
                let raw = self.take(p.size())?;
                Ok(read_primitive(*p, raw, big_endian))
            }
            ElementType::String { wide: false, bound } => {
                let offset = self.pos;
                let len = self.length()?;
                let raw = self.take(len as usize).map_err(|_| DecodeError::LengthTooLarge { offset, len })?;
                // The length counts a terminating NUL; tolerate writers that omit it.
                let text = raw.strip_suffix(&[0]).unwrap_or(raw);
                check_bound(offset, text.len(), *bound)?;
                Ok(DecodedValue::String(String::from_utf8_lossy(text).into_owned()))
            }
            ElementType::String { wide: true, bound } => {
                // A length in UTF-16 code units, then each unit as a uint32 (rosidl typesupport).
                let offset = self.pos;
                let len = self.length()?;
                if (len as usize).saturating_mul(4) > self.remaining() {
                    return Err(DecodeError::LengthTooLarge { offset, len });
                }
                check_bound(offset, len as usize, *bound)?;
                let mut units = Vec::with_capacity(len as usize);
                for _ in 0..len {
                    let at = self.pos;
                    let value = self.u32()?;
                    units.push(u16::try_from(value).map_err(|_| DecodeError::InvalidChar { offset: at, value })?);
                }
                Ok(DecodedValue::String(String::from_utf16_lossy(&units)))
            }
            ElementType::Message(message) => Ok(DecodedValue::Message(self.fields(message, depth + 1)?)),
        }
    }

    /// Reserves `n` values against the limit.
    fn count(&mut self, n: usize) -> Result<(), DecodeError> {
        self.values_left = self.values_left.checked_sub(n).ok_or(DecodeError::TooManyValues { limit: self.limit })?;
        Ok(())
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// Skips padding so the next value of `size` bytes is aligned (XCDR1: to its size).
    fn align(&mut self, size: usize) -> Result<(), DecodeError> {
        let padding = (size - (self.pos - HEADER) % size) % size;
        self.take(padding).map(|_| ())
    }

    fn take(&mut self, n: usize) -> Result<&[u8], DecodeError> {
        if n > self.remaining() {
            return Err(DecodeError::Truncated { offset: self.pos });
        }
        let start = self.pos;
        self.pos += n;
        Ok(&self.data[start..self.pos])
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        self.align(4)?;
        let raw: [u8; 4] = self.take(4)?.try_into().map_err(|_| DecodeError::Truncated { offset: self.pos })?;
        Ok(if self.big_endian { u32::from_be_bytes(raw) } else { u32::from_le_bytes(raw) })
    }

    /// A sequence or string length.
    fn length(&mut self) -> Result<u32, DecodeError> {
        self.u32()
    }
}

fn is_byte_like(p: Primitive) -> bool {
    matches!(p, Primitive::Byte | Primitive::Char | Primitive::Int8 | Primitive::UInt8)
}

fn check_bound(offset: usize, len: usize, bound: Option<u32>) -> Result<(), DecodeError> {
    match bound {
        Some(bound) if len > bound as usize => Err(DecodeError::BoundExceeded { offset, len: len as u32, bound }),
        _ => Ok(()),
    }
}
