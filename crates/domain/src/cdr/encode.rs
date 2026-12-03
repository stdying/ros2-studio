//! Schema-driven CDR (XCDR1) encoding: the inverse of [`decode`](super::decode).

use super::error::EncodeError;
use super::value::{DecodedMessage, DecodedValue, PrimitiveArray};
use crate::msgdef::{Array, ElementType, FieldType, MessageType, Primitive};

/// The encapsulation header of a little-endian XCDR1 payload (`CDR_LE`).
const HEADER: [u8; 4] = [0x00, 0x01, 0x00, 0x00];

/// Encodes a message as a serialized ROS 2 message: the `CDR_LE` encapsulation header and
/// an XCDR1 body, laid out as rclcpp (rosidl typesupport + Fast CDR) lays it out. Padding
/// bytes are zero; nothing follows the last value.
///
/// The values are checked against the message type: errors name the offending field
/// (`transforms[1].header.frame_id`). Integers are accepted as [`DecodedValue::Int`] or
/// [`DecodedValue::UInt`] if in range; floats also accept integers. Array fields accept
/// [`DecodedValue::Array`] and [`DecodedValue::Primitives`]; a slice of the matching
/// primitive is copied as a whole.
pub fn encode(message: &DecodedMessage) -> Result<Vec<u8>, EncodeError> {
    encode_padded(message, 0)
}

/// [`encode`] with padding bytes set to `fill` (tests tell padding from data with it).
pub(crate) fn encode_padded(message: &DecodedMessage, fill: u8) -> Result<Vec<u8>, EncodeError> {
    let mut writer = Writer { buf: HEADER.to_vec(), fill, path: Vec::new() };
    writer.fields(message.message_type(), message.fields())?;
    Ok(writer.buf)
}

/// A step of the path to the value being written, for error messages.
enum Segment<'t> {
    Field(&'t str),
    Index(usize),
}

struct Writer<'t> {
    buf: Vec<u8>,
    fill: u8,
    path: Vec<Segment<'t>>,
}

impl<'t> Writer<'t> {
    fn fields(&mut self, ty: &'t MessageType, values: &[DecodedValue]) -> Result<(), EncodeError> {
        if values.len() != ty.fields.len() {
            return Err(EncodeError::FieldCount { path: self.path(), expected: ty.fields.len(), actual: values.len() });
        }
        if ty.fields.is_empty() {
            // rosidl gives empty messages one `uint8` member so they are valid structs.
            self.buf.push(0);
            return Ok(());
        }
        for (field, value) in ty.fields.iter().zip(values) {
            self.path.push(Segment::Field(&field.name));
            self.field(&field.ty, value)?;
            self.path.pop();
        }
        Ok(())
    }

    fn field(&mut self, ty: &'t FieldType, value: &DecodedValue) -> Result<(), EncodeError> {
        let Some(array) = ty.array else {
            return self.element(&ty.element, value);
        };
        let len = match value {
            DecodedValue::Array(items) => items.len(),
            DecodedValue::Primitives(items) => items.len(),
            _ => return Err(self.mismatch(ty)),
        };
        match array {
            Array::Fixed(n) if len != n as usize => return Err(EncodeError::WrongLength { path: self.path(), len, expected: n }),
            Array::Fixed(_) => {}
            Array::Bounded(bound) if len > bound as usize => {
                return Err(EncodeError::BoundExceeded { path: self.path(), len, bound });
            }
            Array::Bounded(_) | Array::Unbounded => self.length(len)?,
        }
        match value {
            DecodedValue::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    self.path.push(Segment::Index(index));
                    self.element(&ty.element, item)?;
                    self.path.pop();
                }
                Ok(())
            }
            DecodedValue::Primitives(items) => self.primitives(ty, items),
            _ => unreachable!("checked above"),
        }
    }

    fn primitives(&mut self, ty: &'t FieldType, items: &PrimitiveArray) -> Result<(), EncodeError> {
        let ElementType::Primitive(p) = ty.element else {
            return Err(self.mismatch(ty));
        };
        if items.primitive() != p {
            // Another primitive: convert element by element (with range checks).
            for (index, item) in items.iter().enumerate() {
                self.path.push(Segment::Index(index));
                self.primitive(p, &item)?;
                self.path.pop();
            }
            return Ok(());
        }
        if !items.is_empty() {
            self.align(p.size());
        }
        let bytes = items.bytes();
        if items.is_big_endian() && p.size() > 1 {
            self.buf.reserve(bytes.len());
            for element in bytes.chunks_exact(p.size()) {
                self.buf.extend(element.iter().rev());
            }
        } else {
            self.buf.extend_from_slice(bytes);
        }
        Ok(())
    }

    fn element(&mut self, element: &'t ElementType, value: &DecodedValue) -> Result<(), EncodeError> {
        match (element, value) {
            (ElementType::Primitive(p), value) => self.primitive(*p, value),
            (ElementType::String { wide: false, bound }, DecodedValue::String(text)) => {
                self.check_string(text, text.len(), *bound)?;
                // The length counts the terminating NUL.
                self.length(text.len() + 1)?;
                self.buf.extend_from_slice(text.as_bytes());
                self.buf.push(0);
                Ok(())
            }
            (ElementType::String { wide: true, bound }, DecodedValue::String(text)) => {
                // A length in UTF-16 code units, then each unit as a uint32 (rosidl typesupport).
                let units: Vec<u16> = text.encode_utf16().collect();
                self.check_string(text, units.len(), *bound)?;
                self.length(units.len())?;
                for unit in units {
                    self.buf.extend_from_slice(&u32::from(unit).to_le_bytes());
                }
                Ok(())
            }
            (ElementType::Message(message), DecodedValue::Message(fields)) => self.fields(message, fields),
            _ => Err(self.mismatch(&FieldType { element: element.clone(), array: None })),
        }
    }

    fn primitive(&mut self, p: Primitive, value: &DecodedValue) -> Result<(), EncodeError> {
        self.align(p.size());
        put_primitive(&mut self.buf, p, value).map_err(|e| match e {
            PrimitiveError::Mismatch => self.mismatch(&FieldType { element: ElementType::Primitive(p), array: None }),
            PrimitiveError::OutOfRange => EncodeError::OutOfRange { path: self.path(), ty: p },
        })
    }

    fn check_string(&self, text: &str, len: usize, bound: Option<u32>) -> Result<(), EncodeError> {
        // A NUL would end the string early for C and C++ readers.
        if text.contains('\0') {
            return Err(EncodeError::NulInString { path: self.path() });
        }
        match bound {
            Some(bound) if len > bound as usize => Err(EncodeError::BoundExceeded { path: self.path(), len, bound }),
            _ => Ok(()),
        }
    }

    /// A sequence or string length.
    fn length(&mut self, len: usize) -> Result<(), EncodeError> {
        let len = u32::try_from(len).map_err(|_| EncodeError::BoundExceeded { path: self.path(), len, bound: u32::MAX })?;
        self.align(4);
        self.buf.extend_from_slice(&len.to_le_bytes());
        Ok(())
    }

    /// Pads so the next value of `size` bytes is aligned (XCDR1: to its size, relative to
    /// the end of the header).
    fn align(&mut self, size: usize) {
        let padding = (size - (self.buf.len() - HEADER.len()) % size) % size;
        self.buf.resize(self.buf.len() + padding, self.fill);
    }

    fn mismatch(&self, ty: &FieldType) -> EncodeError {
        EncodeError::TypeMismatch { path: self.path(), expected: ty.to_string() }
    }

    /// The current path as text: `a.b[2].c`.
    fn path(&self) -> String {
        let mut out = String::new();
        for segment in &self.path {
            match segment {
                Segment::Field(name) => {
                    if !out.is_empty() {
                        out.push('.');
                    }
                    out.push_str(name);
                }
                Segment::Index(index) => out.push_str(&format!("[{index}]")),
            }
        }
        out
    }
}

#[derive(Debug)]
pub(crate) enum PrimitiveError {
    Mismatch,
    OutOfRange,
}

/// Appends one primitive in little-endian byte order (no alignment).
pub(crate) fn put_primitive(buf: &mut Vec<u8>, p: Primitive, value: &DecodedValue) -> Result<(), PrimitiveError> {
    macro_rules! int {
        ($t:ty) => {{
            let v = match *value {
                DecodedValue::Int(i) => <$t>::try_from(i).ok(),
                DecodedValue::UInt(u) => <$t>::try_from(u).ok(),
                _ => return Err(PrimitiveError::Mismatch),
            };
            buf.extend_from_slice(&v.ok_or(PrimitiveError::OutOfRange)?.to_le_bytes());
        }};
    }
    let float = || match *value {
        DecodedValue::Float(f) => Ok(f),
        DecodedValue::Int(i) => Ok(i as f64),
        DecodedValue::UInt(u) => Ok(u as f64),
        _ => Err(PrimitiveError::Mismatch),
    };
    match p {
        Primitive::Bool => match value {
            DecodedValue::Bool(b) => buf.push(u8::from(*b)),
            _ => return Err(PrimitiveError::Mismatch),
        },
        Primitive::Float32 => {
            let f = float()?;
            let narrow = f as f32;
            if f.is_finite() && narrow.is_infinite() {
                return Err(PrimitiveError::OutOfRange);
            }
            buf.extend_from_slice(&narrow.to_le_bytes());
        }
        Primitive::Float64 => buf.extend_from_slice(&float()?.to_le_bytes()),
        Primitive::Int8 => int!(i8),
        Primitive::Byte | Primitive::Char | Primitive::UInt8 => int!(u8),
        Primitive::Int16 => int!(i16),
        Primitive::UInt16 => int!(u16),
        Primitive::Int32 => int!(i32),
        Primitive::UInt32 => int!(u32),
        Primitive::Int64 => int!(i64),
        Primitive::UInt64 => int!(u64),
    }
    Ok(())
}
