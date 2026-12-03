//! Compatibility with real ROS 2 serialization (spec §15.1): every sample in
//! `tests/fixtures/cdr/<distro>/<package>/<Type>/<case>.cdr`, written by
//! `agent/tools/cdr_samples.py`, decodes to its `.json` and encodes back to the same bytes.
//!
//! Padding bytes are not compared: rmw_fastrtps_cpp leaves them uninitialized, so samples
//! carry whatever was in memory there. They are found by encoding twice with different
//! padding fills; every other byte must be equal. Bytes after the encoded length are not
//! part of the message either (see `samples_encode_back_byte_for_byte`).

#[path = "../../tests/support/mod.rs"]
mod support;

use std::fs;

use serde_json::Value as Json;

use super::encode::encode_padded;
use super::{decode, encode, DecodedMessage, DecodedValue};
use crate::msgdef::{ElementType, FieldType, Primitive};

struct Sample {
    raw: support::CdrSample,
    json: Json,
}

impl Sample {
    fn id(&self) -> String {
        self.raw.id()
    }

    fn decode(&self) -> DecodedMessage {
        let ty = support::message_type_in(&self.raw.distro, &self.raw.type_name);
        decode(&ty, &self.raw.cdr).unwrap_or_else(|e| panic!("{}: {e}", self.id()))
    }
}

/// Every sample with its JSON.
fn samples() -> Vec<Sample> {
    support::cdr_samples()
        .into_iter()
        .map(|raw| {
            let json = fs::read_to_string(raw.path.with_extension("json")).unwrap();
            Sample { json: serde_json::from_str(&json).unwrap(), raw }
        })
        .collect()
}

#[test]
fn samples_decode_to_their_json() {
    for sample in samples() {
        let message = sample.decode();
        let ty = FieldType { element: ElementType::Message(message.message_type().clone()), array: None };
        let value = DecodedValue::Message(message.fields().to_vec());
        if let Err(e) = matches_json(&value, &ty, &sample.json, "") {
            panic!("{}: {e}", sample.id());
        }
    }
}

#[test]
fn samples_encode_back_byte_for_byte() {
    let (mut data, mut padding, mut trailing) = (0, 0, 0);
    for sample in samples() {
        let id = sample.id();
        let message = sample.decode();
        let zeros = encode(&message).unwrap_or_else(|e| panic!("{id}: {e}"));
        let ones = encode_padded(&message, 0xff).unwrap();
        assert_eq!(zeros.len(), ones.len());
        // `serialize_message` returns as many bytes as Fast DDS estimated, which can exceed
        // what it wrote (rounded up to 4, or more for strings); the rest is uninitialized.
        let len = zeros.len();
        assert!(sample.raw.cdr.len() >= len, "{id}: {} bytes, encoded {len}", sample.raw.cdr.len());
        trailing += sample.raw.cdr.len() - len;
        for i in 0..len {
            if zeros[i] == ones[i] {
                assert_eq!(
                    sample.raw.cdr[i],
                    zeros[i],
                    "{id}: byte {i} differs\n sample  {:02x?}\n encoded {:02x?}",
                    &sample.raw.cdr[..],
                    zeros
                );
                data += 1;
            } else {
                padding += 1;
            }
        }
    }
    // Both kinds of bytes were actually compared.
    eprintln!("compared {data} data bytes; skipped {padding} padding and {trailing} trailing bytes");
    assert!(data > 5_000 && padding > 100, "data {data}, padding {padding}");
}

#[test]
fn default_samples_match_default_of() {
    // `default.cdr` is what rosidl constructs with no arguments.
    for sample in samples().into_iter().filter(|s| s.raw.case == "default") {
        let message = sample.decode();
        let built = DecodedMessage::default_of(message.message_type());
        assert_eq!(expand_all(built.fields()), expand_all(message.fields()), "{}", sample.id());
    }
}

/// Values with every sliced primitive array expanded, so both forms compare equal.
pub(super) fn expand_all(values: &[DecodedValue]) -> Vec<DecodedValue> {
    values.iter().map(expand).collect()
}

pub(super) fn expand(value: &DecodedValue) -> DecodedValue {
    match value {
        DecodedValue::Primitives(items) => DecodedValue::Array(items.iter().collect()),
        DecodedValue::Array(items) => DecodedValue::Array(expand_all(items)),
        DecodedValue::Message(fields) => DecodedValue::Message(expand_all(fields)),
        other => other.clone(),
    }
}

/// Checks a decoded value against the sample's JSON (written by the script from the
/// message rclpy read back).
fn matches_json(value: &DecodedValue, ty: &FieldType, json: &Json, path: &str) -> Result<(), String> {
    if ty.array.is_some() {
        let items: Vec<DecodedValue> = match value {
            DecodedValue::Array(items) => items.clone(),
            DecodedValue::Primitives(items) => items.iter().collect(),
            other => return Err(format!("{path}: {other:?} is not an array")),
        };
        let expected = json.as_array().ok_or_else(|| format!("{path}: JSON {json} is not an array"))?;
        if items.len() != expected.len() {
            return Err(format!("{path}: {} elements, JSON has {}", items.len(), expected.len()));
        }
        let element = ty.element_type();
        for (i, (item, json)) in items.iter().zip(expected).enumerate() {
            matches_json(item, &element, json, &format!("{path}[{i}]"))?;
        }
        return Ok(());
    }
    let ok = match (&ty.element, value) {
        (ElementType::Primitive(Primitive::Bool), DecodedValue::Bool(b)) => json.as_bool() == Some(*b),
        (ElementType::Primitive(_), DecodedValue::Int(i)) => json.as_i64() == Some(*i),
        (ElementType::Primitive(_), DecodedValue::UInt(u)) => json.as_u64() == Some(*u),
        (ElementType::Primitive(_), DecodedValue::Float(f)) => match json.as_str() {
            Some("NaN") => f.is_nan(),
            Some("Infinity") => *f == f64::INFINITY,
            Some("-Infinity") => *f == f64::NEG_INFINITY,
            Some(_) => false,
            None => json.as_f64() == Some(*f),
        },
        (ElementType::String { .. }, DecodedValue::String(s)) => json.as_str() == Some(s),
        (ElementType::Message(m), DecodedValue::Message(fields)) => {
            let object = json.as_object().ok_or_else(|| format!("{path}: JSON {json} is not an object"))?;
            if object.len() != m.fields.len() {
                return Err(format!("{path}: {} fields, JSON has {}", m.fields.len(), object.len()));
            }
            for (field, value) in m.fields.iter().zip(fields) {
                let json = object.get(&field.name).ok_or_else(|| format!("{path}: JSON lacks `{}`", field.name))?;
                let path = if path.is_empty() { field.name.clone() } else { format!("{path}.{}", field.name) };
                matches_json(value, &field.ty, json, &path)?;
            }
            true
        }
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!("{path}: decoded {value:?}, JSON has {json}"))
    }
}
