//! Message values as JSON, and back: for scripted test data (the fake Agent), CLI output
//! and, later, plugin and query results.
//!
//! The form is the one of the CDR samples (`tests/fixtures/cdr`): a message is an object
//! with its fields in definition order; arrays (byte arrays too) are lists; integers and
//! finite floats are numbers; NaN and infinities are the strings `"NaN"`, `"Infinity"`,
//! `"-Infinity"`; `bool` and strings are themselves.

use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Number, Value};

use super::value::{DecodedMessage, DecodedValue};
use crate::error::{CodedError, ErrorCode};
use crate::msgdef::{ElementType, FieldType, MessageType, Primitive};

/// The JSON form of a message.
pub fn to_json(message: &DecodedMessage) -> Value {
    fields_to_json(message.message_type(), message.fields())
}

fn fields_to_json(ty: &MessageType, values: &[DecodedValue]) -> Value {
    let mut object = Map::with_capacity(ty.fields.len());
    for (field, value) in ty.fields.iter().zip(values) {
        object.insert(field.name.clone(), value_to_json(&field.ty, value));
    }
    Value::Object(object)
}

fn value_to_json(ty: &FieldType, value: &DecodedValue) -> Value {
    match value {
        DecodedValue::Bool(b) => Value::Bool(*b),
        DecodedValue::Int(i) => Value::from(*i),
        DecodedValue::UInt(u) => Value::from(*u),
        DecodedValue::Float(f) => float_to_json(*f),
        DecodedValue::String(s) => Value::String(s.clone()),
        DecodedValue::Message(fields) => match &ty.element {
            ElementType::Message(m) => fields_to_json(m, fields),
            // A value that does not fit its type: keep the data, without names.
            _ => Value::Array(fields.iter().map(|v| value_to_json(ty, v)).collect()),
        },
        DecodedValue::Array(items) => {
            let element = ty.element_type();
            Value::Array(items.iter().map(|v| value_to_json(&element, v)).collect())
        }
        DecodedValue::Primitives(items) => {
            let element = ty.element_type();
            Value::Array(items.iter().map(|v| value_to_json(&element, &v)).collect())
        }
    }
}

fn float_to_json(f: f64) -> Value {
    match Number::from_f64(f) {
        Some(n) => Value::Number(n),
        None if f.is_nan() => Value::String("NaN".into()),
        None if f > 0.0 => Value::String("Infinity".into()),
        None => Value::String("-Infinity".into()),
    }
}

/// A message of type `ty` from its JSON form. Fields left out keep their defaults
/// ([`DecodedMessage::default_of`]); unknown fields and values of the wrong kind are
/// errors. Ranges and bounds are checked by [`encode`](super::encode).
pub fn from_json(ty: &Arc<MessageType>, json: &Value) -> Result<DecodedMessage, JsonError> {
    let fields = fields_from_json(ty, json, "")?;
    Ok(DecodedMessage::new(Arc::clone(ty), fields))
}

fn fields_from_json(ty: &MessageType, json: &Value, path: &str) -> Result<Vec<DecodedValue>, JsonError> {
    let object = json.as_object().ok_or_else(|| JsonError::TypeMismatch { path: path.to_owned(), expected: ty.name.to_string() })?;
    if let Some(unknown) = object.keys().find(|k| ty.field(k).is_none()) {
        return Err(JsonError::UnknownField { path: join(path, unknown) });
    }
    let mut defaults = DecodedMessage::default_of(&Arc::new(ty.clone())).fields().to_vec().into_iter();
    let mut out = Vec::with_capacity(ty.fields.len());
    for field in &ty.fields {
        let default = defaults.next().unwrap_or_else(|| DecodedValue::default_of(&field.ty));
        out.push(match object.get(&field.name) {
            Some(json) => value_from_json(&field.ty, json, &join(path, &field.name))?,
            None => default,
        });
    }
    Ok(out)
}

fn value_from_json(ty: &FieldType, json: &Value, path: &str) -> Result<DecodedValue, JsonError> {
    let mismatch = || JsonError::TypeMismatch { path: path.to_owned(), expected: ty.to_string() };
    if ty.array.is_some() {
        let items = json.as_array().ok_or_else(mismatch)?;
        let element = ty.element_type();
        let values = items.iter().enumerate().map(|(i, item)| value_from_json(&element, item, &format!("{path}[{i}]")));
        return Ok(DecodedValue::Array(values.collect::<Result<_, _>>()?));
    }
    match &ty.element {
        ElementType::Primitive(Primitive::Bool) => json.as_bool().map(DecodedValue::Bool).ok_or_else(mismatch),
        ElementType::Primitive(Primitive::Float32 | Primitive::Float64) => match json {
            Value::Number(n) => n.as_f64().map(DecodedValue::Float).ok_or_else(mismatch),
            Value::String(s) => match s.as_str() {
                "NaN" => Ok(DecodedValue::Float(f64::NAN)),
                "Infinity" => Ok(DecodedValue::Float(f64::INFINITY)),
                "-Infinity" => Ok(DecodedValue::Float(f64::NEG_INFINITY)),
                _ => Err(mismatch()),
            },
            _ => Err(mismatch()),
        },
        ElementType::Primitive(p) => {
            let signed = matches!(p, Primitive::Int8 | Primitive::Int16 | Primitive::Int32 | Primitive::Int64);
            match (json.as_i64(), json.as_u64()) {
                (Some(i), _) if signed || i < 0 => Ok(DecodedValue::Int(i)),
                (_, Some(u)) => Ok(DecodedValue::UInt(u)),
                _ => Err(mismatch()),
            }
        }
        ElementType::String { .. } => json.as_str().map(|s| DecodedValue::String(s.to_owned())).ok_or_else(mismatch),
        ElementType::Message(m) => Ok(DecodedValue::Message(fields_from_json(m, json, path)?)),
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

/// A JSON value that does not describe a message of the type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum JsonError {
    /// The type has no such field.
    UnknownField { path: String },
    /// A value of another kind than the type (`expected` as written in definitions).
    TypeMismatch { path: String, expected: String },
}

impl CodedError for JsonError {
    fn code(&self) -> ErrorCode {
        ErrorCode::InvalidArgument
    }

    fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsonError::UnknownField { path } => write!(f, "unknown field `{path}`"),
            JsonError::TypeMismatch { path, expected } if path.is_empty() => write!(f, "the value is not a `{expected}`"),
            JsonError::TypeMismatch { path, expected } => write!(f, "`{path}` is not a `{expected}` value"),
        }
    }
}

impl std::error::Error for JsonError {}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::cdr::{decode, encode};
    use crate::msgdef::TypeRegistry;

    const DELIMITER: &str = "================================================================================";

    fn ty() -> Arc<MessageType> {
        let text = format!(
            "int8 i\nuint64 u\nfloat32 f\nfloat64[] fs\nbool b\nstring s\nuint8[] bytes\nInner inner\nInner[] inners\nfloat64 w 1.0\n\
             {DELIMITER}\nMSG: pkg/Inner\nint32 v"
        );
        TypeRegistry::new().add_message("pkg/T", &text).unwrap()
    }

    #[test]
    fn json_round_trips_through_cdr_in_field_order() {
        let t = ty();
        let input = json!({
            "i": -3, "u": u64::MAX, "f": 0.5, "fs": [1.5, "NaN", "-Infinity"], "b": true, "s": "hé",
            "bytes": [1, 2, 255], "inner": {"v": -7}, "inners": [{"v": 1}, {}]
        });
        let message = from_json(&t, &input).unwrap();
        let decoded = decode(&t, &bytes::Bytes::from(encode(&message).unwrap())).unwrap();
        let output = to_json(&decoded);
        // Field order is the definition's; left-out fields have their defaults.
        let keys: Vec<&String> = output.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["i", "u", "f", "fs", "b", "s", "bytes", "inner", "inners", "w"]);
        assert_eq!(output["u"], json!(u64::MAX));
        assert_eq!(output["fs"], json!([1.5, "NaN", "-Infinity"]));
        assert_eq!(output["bytes"], json!([1, 2, 255]));
        assert_eq!(output["inners"], json!([{"v": 1}, {"v": 0}]));
        assert_eq!(output["w"], json!(1.0));
    }

    #[test]
    fn wrong_json_is_reported_with_its_path() {
        let t = ty();
        assert_eq!(from_json(&t, &json!({"nope": 1})), Err(JsonError::UnknownField { path: "nope".into() }));
        assert_eq!(from_json(&t, &json!({"inner": {"x": 1}})), Err(JsonError::UnknownField { path: "inner.x".into() }));
        let err = from_json(&t, &json!({"inners": [{"v": "a"}]})).unwrap_err();
        assert_eq!(err, JsonError::TypeMismatch { path: "inners[0].v".into(), expected: "int32".into() });
        assert_eq!(err.to_string(), "`inners[0].v` is not a `int32` value");
        assert_eq!(from_json(&t, &json!([1])).unwrap_err().to_string(), "the value is not a `pkg/T`");
        assert!(from_json(&t, &json!({"u": -1})).is_ok(), "ranges are the encoder's to check");
    }
}
