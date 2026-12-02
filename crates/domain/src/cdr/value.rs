//! The dynamic value tree produced by the decoder.

use std::sync::Arc;

use bytes::Bytes;

use crate::msgdef::{MessageType, Primitive};

/// A decoded message: the values of its type's fields, in field order.
#[derive(Clone, PartialEq, Debug)]
pub struct DecodedMessage {
    ty: Arc<MessageType>,
    fields: Vec<DecodedValue>,
}

impl DecodedMessage {
    pub(crate) fn new(ty: Arc<MessageType>, fields: Vec<DecodedValue>) -> DecodedMessage {
        DecodedMessage { ty, fields }
    }

    pub fn message_type(&self) -> &Arc<MessageType> {
        &self.ty
    }

    /// Field values, parallel to `message_type().fields`.
    pub fn fields(&self) -> &[DecodedValue] {
        &self.fields
    }

    /// A top-level field by name.
    pub fn field(&self, name: &str) -> Option<&DecodedValue> {
        field_of(&self.ty, &self.fields, name)
    }

    /// `header.stamp` in nanoseconds, if the message has a `std_msgs/Header header` field.
    /// A zero stamp is returned as `Some(0)`: it is what the publisher sent.
    pub fn header_stamp_ns(&self) -> Option<i64> {
        let (header_type, header) = self.header()?;
        let (stamp_type, stamp) = nested(header_type, header, "stamp")?;
        let sec = match field_of(stamp_type, stamp, "sec")? {
            DecodedValue::Int(sec) => *sec,
            _ => return None,
        };
        let nanosec = match field_of(stamp_type, stamp, "nanosec")? {
            DecodedValue::UInt(nanosec) => i64::try_from(*nanosec).ok()?,
            _ => return None,
        };
        sec.checked_mul(1_000_000_000)?.checked_add(nanosec)
    }

    /// `header.frame_id`, if the message has a `std_msgs/Header header` field.
    pub fn header_frame_id(&self) -> Option<&str> {
        let (header_type, header) = self.header()?;
        match field_of(header_type, header, "frame_id")? {
            DecodedValue::String(frame_id) => Some(frame_id),
            _ => None,
        }
    }

    fn header(&self) -> Option<(&MessageType, &[DecodedValue])> {
        let (header_type, header) = nested(&self.ty, &self.fields, "header")?;
        (header_type.name.package() == "std_msgs" && header_type.name.name() == "Header").then_some((header_type, header))
    }
}

/// The value of a field of a message by name.
fn field_of<'v>(ty: &MessageType, values: &'v [DecodedValue], name: &str) -> Option<&'v DecodedValue> {
    values.get(ty.fields.iter().position(|f| f.name == name)?)
}

/// A non-array message field by name: its type and field values.
fn nested<'t, 'v>(ty: &'t MessageType, values: &'v [DecodedValue], name: &str) -> Option<(&'t MessageType, &'v [DecodedValue])> {
    let index = ty.fields.iter().position(|f| f.name == name)?;
    let nested_type = ty.fields[index].ty.message()?;
    match values.get(index)? {
        DecodedValue::Message(fields) => Some((nested_type, fields)),
        _ => None,
    }
}

/// One decoded value. Its shape follows the field type it was decoded with.
#[derive(Clone, PartialEq, Debug)]
pub enum DecodedValue {
    Bool(bool),
    /// `int8` .. `int64`.
    Int(i64),
    /// `uint8` .. `uint64`, `byte`, `char`.
    UInt(u64),
    /// `float32` (exactly widened) and `float64`.
    Float(f64),
    /// `string` and `wstring`. Invalid UTF-8 / UTF-16 is replaced with U+FFFD.
    String(String),
    /// A nested message: its field values in field order.
    Message(Vec<DecodedValue>),
    /// An array of strings or messages, or a short primitive array.
    Array(Vec<DecodedValue>),
    /// A byte array, or a primitive array longer than [`SLICE_THRESHOLD`](super::SLICE_THRESHOLD):
    /// a slice of the received buffer, not copied.
    Primitives(PrimitiveArray),
}

/// A primitive array kept as raw CDR bytes (a slice of the received buffer).
#[derive(Clone, PartialEq, Debug)]
pub struct PrimitiveArray {
    primitive: Primitive,
    big_endian: bool,
    data: Bytes,
}

impl PrimitiveArray {
    pub(crate) fn new(primitive: Primitive, big_endian: bool, data: Bytes) -> PrimitiveArray {
        debug_assert_eq!(data.len() % primitive.size(), 0);
        PrimitiveArray { primitive, big_endian, data }
    }

    pub fn primitive(&self) -> Primitive {
        self.primitive
    }

    /// Byte order of [`bytes`](Self::bytes).
    pub fn is_big_endian(&self) -> bool {
        self.big_endian
    }

    /// The elements as stored in the message: `len() * primitive().size()` bytes. The start
    /// is aligned relative to the CDR stream, not necessarily in memory.
    pub fn bytes(&self) -> &Bytes {
        &self.data
    }

    pub fn len(&self) -> usize {
        self.data.len() / self.primitive.size()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Element `index` as a value.
    pub fn get(&self, index: usize) -> Option<DecodedValue> {
        let size = self.primitive.size();
        let start = index.checked_mul(size)?;
        let raw = self.data.get(start..start + size)?;
        Some(read_primitive(self.primitive, raw, self.big_endian))
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = DecodedValue> + '_ {
        let (primitive, big_endian) = (self.primitive, self.big_endian);
        self.data.chunks_exact(primitive.size()).map(move |raw| read_primitive(primitive, raw, big_endian))
    }
}

/// Reads one primitive from exactly `primitive.size()` bytes.
pub(crate) fn read_primitive(primitive: Primitive, raw: &[u8], big_endian: bool) -> DecodedValue {
    macro_rules! num {
        ($t:ty) => {{
            let mut buf = [0u8; std::mem::size_of::<$t>()];
            buf.copy_from_slice(raw);
            if big_endian {
                <$t>::from_be_bytes(buf)
            } else {
                <$t>::from_le_bytes(buf)
            }
        }};
    }
    match primitive {
        Primitive::Bool => DecodedValue::Bool(raw[0] != 0),
        Primitive::Byte | Primitive::Char | Primitive::UInt8 => DecodedValue::UInt(u64::from(raw[0])),
        Primitive::Int8 => DecodedValue::Int(i64::from(raw[0] as i8)),
        Primitive::Int16 => DecodedValue::Int(i64::from(num!(i16))),
        Primitive::UInt16 => DecodedValue::UInt(u64::from(num!(u16))),
        Primitive::Int32 => DecodedValue::Int(i64::from(num!(i32))),
        Primitive::UInt32 => DecodedValue::UInt(u64::from(num!(u32))),
        Primitive::Int64 => DecodedValue::Int(num!(i64)),
        Primitive::UInt64 => DecodedValue::UInt(num!(u64)),
        Primitive::Float32 => DecodedValue::Float(f64::from(num!(f32))),
        Primitive::Float64 => DecodedValue::Float(num!(f64)),
    }
}
