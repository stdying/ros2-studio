//! Decoder cases the real samples (`tests/cdr.rs`) do not cover.

use std::sync::Arc;

use bytes::Bytes;

use super::*;
use crate::error::{CodedError, ErrorCode};
use crate::msgdef::{MessageType, TypeName, TypeRegistry, MAX_DEPTH};

fn ty(text: &str) -> Arc<MessageType> {
    TypeRegistry::new().add_message("pkg/T", text).unwrap()
}

fn payload(header: [u8; 4], body: &[u8]) -> Bytes {
    let mut out = header.to_vec();
    out.extend_from_slice(body);
    out.into()
}

const LE: [u8; 4] = [0, 1, 0, 0];
const BE: [u8; 4] = [0, 0, 0, 0];

#[test]
fn big_endian_payloads() {
    let t = ty("uint8 a\nint16 b\nfloat64 c\nstring s\nint32[] big");
    let mut body = vec![7, 0, 0xff, 0xfe, 0, 0, 0, 0];
    body.extend_from_slice(&1.5f64.to_be_bytes());
    body.extend_from_slice(&[0, 0, 0, 3, b'h', b'i', 0, 0]);
    body.extend_from_slice(&(SLICE_THRESHOLD as u32 + 1).to_be_bytes());
    for i in 0..=SLICE_THRESHOLD as i32 {
        body.extend_from_slice(&(-i).to_be_bytes());
    }
    let m = decode(&t, &payload(BE, &body)).unwrap();
    assert_eq!(
        m.fields()[..4],
        [DecodedValue::UInt(7), DecodedValue::Int(-2), DecodedValue::Float(1.5), DecodedValue::String("hi".into())]
    );
    let DecodedValue::Primitives(big) = &m.fields()[4] else { panic!("not sliced") };
    assert!(big.is_big_endian());
    assert_eq!(big.get(SLICE_THRESHOLD), Some(DecodedValue::Int(-(SLICE_THRESHOLD as i64))));
    assert_eq!(big.iter().len(), SLICE_THRESHOLD + 1);
}

#[test]
fn alignment_is_relative_to_the_body() {
    // uint8, then float64 aligned to 8 (7 bytes of padding), then uint16 aligned to 2.
    let t = ty("uint8 a\nfloat64 b\nuint8 c\nuint16 d");
    let mut body = vec![1, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa, 0xaa];
    body.extend_from_slice(&2.0f64.to_le_bytes());
    body.extend_from_slice(&[3, 0xaa, 4, 0]);
    let m = decode(&t, &payload(LE, &body)).unwrap();
    assert_eq!(m.fields(), [DecodedValue::UInt(1), DecodedValue::Float(2.0), DecodedValue::UInt(3), DecodedValue::UInt(4)]);
}

#[test]
fn slicing_threshold() {
    let t = ty("float32[] a");
    let body = |n: u32| {
        let mut body = n.to_le_bytes().to_vec();
        body.resize(4 + 4 * n as usize, 0);
        payload(LE, &body)
    };
    let short = decode(&t, &body(SLICE_THRESHOLD as u32)).unwrap();
    assert!(matches!(&short.fields()[0], DecodedValue::Array(v) if v.len() == SLICE_THRESHOLD));
    let long = decode(&t, &body(SLICE_THRESHOLD as u32 + 1)).unwrap();
    assert!(matches!(&long.fields()[0], DecodedValue::Primitives(a) if a.len() == SLICE_THRESHOLD + 1));
    // Byte arrays are always sliced, fixed ones too.
    let m = decode(&ty("uint8[2] id\nchar[] c"), &payload(LE, &[1, 2, 0, 0, 1, 0, 0, 0, b'x'])).unwrap();
    assert!(matches!(&m.fields()[0], DecodedValue::Primitives(a) if a.bytes().as_ref() == [1, 2]));
    assert!(matches!(&m.fields()[1], DecodedValue::Primitives(a) if a.get(0) == Some(DecodedValue::UInt(u64::from(b'x')))));
}

#[test]
fn wide_strings() {
    let t = ty("wstring w\nwstring<=1 short");
    // "hé" as UTF-16 units, each as a uint32; then a bounded wstring of 2 units.
    let mut body = vec![2, 0, 0, 0, b'h', 0, 0, 0, 0xe9, 0, 0, 0];
    body.extend_from_slice(&[1, 0, 0, 0, b'x', 0, 0, 0]);
    let m = decode(&t, &payload(LE, &body)).unwrap();
    assert_eq!(m.fields(), [DecodedValue::String("hé".into()), DecodedValue::String("x".into())]);

    let bad = [1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0];
    assert_eq!(decode(&t, &payload(LE, &bad)), Err(DecodeError::InvalidChar { offset: 8, value: 0x10000 }));
    let long = [0, 0, 0, 0, 2, 0, 0, 0, b'a', 0, 0, 0, b'b', 0, 0, 0];
    assert_eq!(decode(&t, &payload(LE, &long)), Err(DecodeError::BoundExceeded { offset: 8, len: 2, bound: 1 }));
}

#[test]
fn bounds_are_enforced() {
    let t = ty("int32[<=2] a");
    assert!(decode(&t, &payload(LE, &[2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0])).is_ok());
    let err = decode(&t, &payload(LE, &[3, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0])).unwrap_err();
    assert_eq!(err, DecodeError::BoundExceeded { offset: 4, len: 3, bound: 2 });
    let t = ty("string<=2 s");
    assert_eq!(
        decode(&t, &payload(LE, &[4, 0, 0, 0, b'a', b'b', b'c', 0])),
        Err(DecodeError::BoundExceeded { offset: 4, len: 3, bound: 2 })
    );
}

#[test]
fn strings_without_terminator_or_with_zero_length() {
    let t = ty("string a\nstring b");
    let m = decode(&t, &payload(LE, &[2, 0, 0, 0, b'o', b'k', 0, 0, 0, 0, 0, 0])).unwrap();
    assert_eq!(m.fields(), [DecodedValue::String("ok".into()), DecodedValue::String(String::new())]);
}

#[test]
fn empty_messages_take_one_byte() {
    // Two empty messages in an array, then an aligned int32.
    let registry_text = "Empty[] e\nint32 x\n\
                         ================================================================================\n\
                         MSG: pkg/Empty\n";
    let t = TypeRegistry::new().add_message("pkg/T", registry_text).unwrap();
    let m = decode(&t, &payload(LE, &[2, 0, 0, 0, 0, 0, 0xaa, 0xaa, 9, 0, 0, 0])).unwrap();
    assert_eq!(m.fields()[0], DecodedValue::Array(vec![DecodedValue::Message(vec![]), DecodedValue::Message(vec![])]));
    assert_eq!(m.fields()[1], DecodedValue::Int(9));
}

#[test]
fn headers() {
    let t = ty("uint8 a");
    assert_eq!(decode(&t, &Bytes::from_static(&[0, 1])), Err(DecodeError::Truncated { offset: 0 }));
    assert_eq!(decode(&t, &payload([1, 1, 0, 0], &[0])), Err(DecodeError::InvalidHeader { header: [1, 1, 0, 0] }));
    let err = decode(&t, &payload([0, 7, 0, 0], &[0])).unwrap_err();
    assert_eq!(err, DecodeError::UnsupportedEncapsulation { id: 7 });
    assert_eq!(err.code(), ErrorCode::Unimplemented);
    assert_eq!(decode(&t, &payload(LE, &[])), Err(DecodeError::Truncated { offset: 4 }));
    // Trailing bytes (padding to a multiple of 4) are ignored.
    assert!(decode(&t, &payload(LE, &[5, 0, 0, 0])).is_ok());
}

#[test]
fn string_length_past_the_end() {
    let t = ty("string s");
    assert_eq!(decode(&t, &payload(LE, &[0xff, 0xff, 0xff, 0x7f, b'a'])), Err(DecodeError::LengthTooLarge { offset: 4, len: 0x7fff_ffff }));
}

#[test]
fn deep_types_are_rejected() {
    // Hand-built (the registry refuses such types): MAX_DEPTH + 2 nested levels.
    let mut t = Arc::new(MessageType { name: TypeName::parse("pkg/Leaf").unwrap(), fields: vec![], constants: vec![] });
    for _ in 0..MAX_DEPTH + 2 {
        let field = crate::msgdef::Field {
            name: "n".into(),
            ty: crate::msgdef::FieldType { element: crate::msgdef::ElementType::Message(t), array: None },
            default: None,
        };
        t = Arc::new(MessageType { name: TypeName::parse("pkg/Node").unwrap(), fields: vec![field], constants: vec![] });
    }
    let err = decode(&t, &payload(LE, &[0; 8])).unwrap_err();
    assert!(matches!(err, DecodeError::TooDeep { .. }), "{err:?}");
}

// --- Encoding ---

fn message(t: &Arc<MessageType>, fields: Vec<DecodedValue>) -> DecodedMessage {
    DecodedMessage::new(Arc::clone(t), fields)
}

fn string(s: &str) -> DecodedValue {
    DecodedValue::String(s.into())
}

#[test]
fn encoding_lays_out_values_as_the_decoder_reads_them() {
    use DecodedValue::{Float, UInt};
    let t = ty("uint8 a\nfloat64 b\nuint8 c\nuint16 d\nstring s\nwstring w");
    let m = message(&t, vec![UInt(1), Float(2.0), UInt(3), UInt(4), string("hi"), string("hé😀")]);
    let mut body = vec![1, 0, 0, 0, 0, 0, 0, 0];
    body.extend_from_slice(&2.0f64.to_le_bytes());
    body.extend_from_slice(&[3, 0, 4, 0, 3, 0, 0, 0, b'h', b'i', 0, 0]);
    body.extend_from_slice(&[4, 0, 0, 0]);
    for unit in [0x68u32, 0xe9, 0xd83d, 0xde00] {
        body.extend_from_slice(&unit.to_le_bytes());
    }
    let bytes = encode(&m).unwrap();
    assert_eq!(bytes, payload(LE, &body).to_vec());
    assert_eq!(decode(&t, &Bytes::from(bytes)).unwrap(), m);

    // Empty messages take one byte; nothing follows the last value.
    let t = TypeRegistry::new()
        .add_message(
            "pkg/T",
            "Empty[] e\nint32 x\n================================================================================\nMSG: pkg/Empty\n",
        )
        .unwrap();
    let m = message(&t, vec![DecodedValue::Array(vec![DecodedValue::Message(vec![]); 2]), DecodedValue::Int(9)]);
    assert_eq!(encode(&m).unwrap(), payload(LE, &[2, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0]).to_vec());
}

#[test]
fn encoding_checks_values_against_the_type() {
    use DecodedValue::{Array, Bool, Float, Int, UInt};
    let t = TypeRegistry::new()
        .add_message(
            "pkg/T",
            "uint8 a\nInner[] items\n================================================================================\nMSG: pkg/Inner\nstring name\nint8 v",
        )
        .unwrap();
    let encode_items = |items: Vec<DecodedValue>| encode(&message(&t, vec![UInt(1), Array(items)]));
    let inner = |name: DecodedValue, v: DecodedValue| DecodedValue::Message(vec![name, v]);

    assert!(encode_items(vec![inner(string("a"), Int(-1))]).is_ok());
    let err = encode_items(vec![inner(string("a"), Int(0)), inner(UInt(5), Int(0))]).unwrap_err();
    assert_eq!(err, EncodeError::TypeMismatch { path: "items[1].name".into(), expected: "string".into() });
    assert_eq!(err.to_string(), "`items[1].name` is not a `string` value");
    assert_eq!((err.code(), err.retryable()), (ErrorCode::InvalidArgument, false));
    let err = encode_items(vec![inner(string("a"), UInt(128))]).unwrap_err();
    assert_eq!(err, EncodeError::OutOfRange { path: "items[0].v".into(), ty: crate::msgdef::Primitive::Int8 });
    let err = encode_items(vec![DecodedValue::Message(vec![string("a")])]).unwrap_err();
    assert_eq!(err, EncodeError::FieldCount { path: "items[0]".into(), expected: 2, actual: 1 });
    let err = encode_items(vec![inner(string("a\0b"), Int(0))]).unwrap_err();
    assert_eq!(err, EncodeError::NulInString { path: "items[0].name".into() });
    let err = encode(&message(&t, vec![UInt(1)])).unwrap_err();
    assert_eq!(err.to_string(), "the message has 1 values for 2 fields");
    let err = encode(&message(&t, vec![UInt(1), string("x")])).unwrap_err();
    assert_eq!(err, EncodeError::TypeMismatch { path: "items".into(), expected: "pkg/Inner[]".into() });

    // Ranges, array lengths and bounds.
    let t = ty("uint8 u\nfloat32 f\nfloat64[2] fixed\nint32[<=2] bounded\nstring<=2 s\nwstring<=1 w\nbool b");
    let ok = vec![UInt(0), Float(0.0), Array(vec![Float(0.0); 2]), Array(vec![]), string(""), string(""), Bool(false)];
    let with = |index: usize, value: DecodedValue| {
        let mut fields = ok.clone();
        fields[index] = value;
        encode(&message(&t, fields))
    };
    assert!(with(0, Int(255)).is_ok(), "integers of either sign kind are accepted in range");
    assert!(with(1, Float(f64::INFINITY)).is_ok() && with(1, Int(3)).is_ok());
    assert_eq!(with(0, Int(256)), Err(EncodeError::OutOfRange { path: "u".into(), ty: crate::msgdef::Primitive::UInt8 }));
    assert_eq!(with(0, Int(-1)), Err(EncodeError::OutOfRange { path: "u".into(), ty: crate::msgdef::Primitive::UInt8 }));
    assert_eq!(with(0, Float(1.0)), Err(EncodeError::TypeMismatch { path: "u".into(), expected: "uint8".into() }));
    assert_eq!(with(1, Float(1e39)), Err(EncodeError::OutOfRange { path: "f".into(), ty: crate::msgdef::Primitive::Float32 }));
    assert_eq!(with(2, Array(vec![Float(0.0)])), Err(EncodeError::WrongLength { path: "fixed".into(), len: 1, expected: 2 }));
    assert_eq!(with(3, Array(vec![Int(0); 3])), Err(EncodeError::BoundExceeded { path: "bounded".into(), len: 3, bound: 2 }));
    assert_eq!(with(4, string("abc")), Err(EncodeError::BoundExceeded { path: "s".into(), len: 3, bound: 2 }));
    // One character, two UTF-16 code units.
    assert_eq!(with(5, string("😀")), Err(EncodeError::BoundExceeded { path: "w".into(), len: 2, bound: 1 }));
    assert_eq!(with(6, Int(1)), Err(EncodeError::TypeMismatch { path: "b".into(), expected: "bool".into() }));
}

#[test]
fn sliced_arrays_are_re_encoded_little_endian() {
    // A big-endian `int32[]` above the threshold, sliced by the decoder, encodes little-endian.
    let t = ty("int32[] big\nuint8[] bytes");
    let n = SLICE_THRESHOLD as i32 + 1;
    let mut body = (n as u32).to_be_bytes().to_vec();
    for i in 0..n {
        body.extend_from_slice(&(-i).to_be_bytes());
    }
    body.extend_from_slice(&[0, 0, 0, 2, 7, 8]);
    let decoded = decode(&t, &payload(BE, &body)).unwrap();
    let bytes = Bytes::from(encode(&decoded).unwrap());
    let again = decode(&t, &bytes).unwrap();
    let DecodedValue::Primitives(big) = &again.fields()[0] else { panic!("not sliced") };
    assert!(!big.is_big_endian());
    assert_eq!(big.iter().collect::<Vec<_>>(), (0..n).map(|i| DecodedValue::Int(i64::from(-i))).collect::<Vec<_>>());

    // A slice of another primitive is converted element by element, with range checks.
    let int8 = decode(&ty("int8[] v"), &payload(LE, &[2, 0, 0, 0, 1, 0xff])).unwrap();
    let as_uint8 = message(&t, vec![DecodedValue::Array(vec![]), int8.fields()[0].clone()]);
    assert_eq!(encode(&as_uint8), Err(EncodeError::OutOfRange { path: "bytes[1]".into(), ty: crate::msgdef::Primitive::UInt8 }));
}

#[test]
fn default_values_follow_the_definition() {
    use DecodedValue::{Array, Bool, Float, Int, UInt};
    let t = TypeRegistry::new()
        .add_message(
            "pkg/T",
            "float64 w 1.0\nfloat32 f 0.1\nint32[3] a [1, 2, 3]\nuint8[2] b\nstring s 'x'\nstring[] names ['n']\n\
             bool[2] flags\nInner inner\nInner[2] inners\nint16[] none\n\
             ================================================================================\nMSG: pkg/Inner\nint8 v -3",
        )
        .unwrap();
    let m = DecodedMessage::default_of(&t);
    let inner = DecodedValue::Message(vec![Int(-3)]);
    let f = &m.fields();
    assert_eq!(f[0], Float(1.0));
    // float32 defaults hold the nearest float32, as decoding returns them.
    assert_eq!(f[1], Float(f64::from(0.1f32)));
    assert_eq!(f[2], Array(vec![Int(1), Int(2), Int(3)]));
    assert!(matches!(&f[3], DecodedValue::Primitives(b) if b.iter().collect::<Vec<_>>() == [UInt(0), UInt(0)]));
    assert_eq!(
        f[4..],
        [string("x"), Array(vec![string("n")]), Array(vec![Bool(false); 2]), inner.clone(), Array(vec![inner; 2]), Array(vec![])]
    );
    // The default is in the form decoding produces: the round trip is exact.
    assert_eq!(decode(&t, &Bytes::from(encode(&m).unwrap())).unwrap(), m);

    let byte_seq = crate::msgdef::FieldType {
        element: crate::msgdef::ElementType::Primitive(crate::msgdef::Primitive::Byte),
        array: Some(crate::msgdef::Array::Unbounded),
    };
    assert!(matches!(DecodedValue::default_of(&byte_seq), DecodedValue::Primitives(p) if p.is_empty()));
    assert_eq!(DecodedValue::default_of(&byte_seq.element_type()), UInt(0));
}

/// A hand-built type whose array default does not fit its element type: zeros, no panic.
#[test]
fn mismatched_hand_built_defaults_become_zero() {
    use crate::msgdef::{Array, DefaultValue, ElementType, Field, FieldType, MessageType, Primitive, TypeName, Value};
    let t = Arc::new(MessageType {
        name: TypeName::parse("pkg/T").unwrap(),
        fields: vec![Field {
            name: "data".into(),
            ty: FieldType { element: ElementType::Primitive(Primitive::UInt8), array: Some(Array::Fixed(3)) },
            default: Some(DefaultValue::Array(vec![Value::UInt(1), Value::String("x".into()), Value::Int(-1)])),
        }],
        constants: vec![],
    });
    let m = DecodedMessage::default_of(&t);
    match &m.fields()[0] {
        DecodedValue::Primitives(p) => assert_eq!(p.bytes().as_ref(), [1, 0, 0]),
        other => panic!("not sliced: {other:?}"),
    }
}
