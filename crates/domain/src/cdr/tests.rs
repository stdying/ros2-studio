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
