//! CDR decoding against real ROS 2 payloads, robustness, the no-copy guarantee, and
//! encode/decode round trips over every fixture type.

mod support;

use bytes::Bytes;
use ros2studio_domain::cdr::{decode, decode_with, encode, DecodeError, DecodeLimits, DecodedMessage, DecodedValue};
use ros2studio_domain::error::CodedError;
use ros2studio_domain::msgdef::{Array, ElementType, FieldType, Primitive};
use support::{all_message_types, cdr_sample, cdr_samples, definitions, message_type, message_type_in, Writer};

/// The P1-02 cases among the compatibility samples (`tests/fixtures/cdr/jazzy`, written by
/// `rclpy.serialization.serialize_message` on ROS 2 Jazzy with rmw_fastrtps_cpp; the inputs
/// are in `agent/tools/cdr_samples.py` and the comments of `check_samples`).
fn sample(type_name: &str, case: &str) -> DecodedMessage {
    let raw = cdr_sample("jazzy", type_name, case);
    decode(&message_type(type_name), &raw.cdr).unwrap_or_else(|e| panic!("{}: {e}", raw.id()))
}

/// A value by `a.b.c` path through nested messages (test helper).
fn at<'m>(message: &'m DecodedMessage, path: &str) -> &'m DecodedValue {
    let mut ty = message.message_type().as_ref();
    let mut values = message.fields();
    let mut value = None;
    for name in path.split('.') {
        let index = ty.fields.iter().position(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}"));
        let v = &values[index];
        if let (Some(nested), DecodedValue::Message(fields)) = (ty.fields[index].ty.message(), v) {
            ty = nested;
            values = fields;
        }
        value = Some(v);
    }
    value.unwrap()
}

fn string(v: &DecodedValue) -> &str {
    match v {
        DecodedValue::String(s) => s,
        other => panic!("not a string: {other:?}"),
    }
}

fn items(v: &DecodedValue) -> Vec<DecodedValue> {
    match v {
        DecodedValue::Array(items) => items.clone(),
        DecodedValue::Primitives(array) => array.iter().collect(),
        other => panic!("not an array: {other:?}"),
    }
}

#[test]
fn check_samples() {
    use DecodedValue::{Bool, Float, Int, UInt};

    // Empty(): the 1-byte dummy member.
    assert!(sample("std_msgs/Empty", "default").fields().is_empty());
    // String(data='hi'), Char(data=200), Byte(data=7)
    assert_eq!(string(sample("std_msgs/String", "hi").field("data").unwrap()), "hi");
    assert_eq!(sample("std_msgs/Char", "200").field("data"), Some(&UInt(200)));
    assert_eq!(sample("std_msgs/Byte", "7").field("data"), Some(&UInt(7)));
    // Int8MultiArray(data=[-1, 2, -128]): a byte array, sliced; Int16MultiArray: expanded.
    let int8 = sample("std_msgs/Int8MultiArray", "values");
    assert!(matches!(int8.field("data"), Some(DecodedValue::Primitives(_))));
    assert_eq!(items(int8.field("data").unwrap()), [Int(-1), Int(2), Int(-128)]);
    assert_eq!(sample("std_msgs/Int16MultiArray", "values").field("data"), Some(&DecodedValue::Array(vec![Int(-1), Int(2)])));

    // ParameterValue(type=9, bool_value=True, integer_value=-5, double_value=1.5,
    //   string_value='héllo', byte_array_value=[1, 2, 3], bool_array_value=[True, False],
    //   integer_array_value=[1, -2], double_array_value=[0.5], string_array_value=['a', 'bc'])
    let p = sample("rcl_interfaces/ParameterValue", "all_types");
    assert_eq!(p.field("type"), Some(&UInt(9)));
    assert_eq!(p.field("bool_value"), Some(&Bool(true)));
    assert_eq!(p.field("integer_value"), Some(&Int(-5)));
    assert_eq!(p.field("double_value"), Some(&Float(1.5)));
    assert_eq!(string(p.field("string_value").unwrap()), "héllo");
    assert_eq!(items(p.field("byte_array_value").unwrap()), [UInt(1), UInt(2), UInt(3)]);
    assert_eq!(items(p.field("bool_array_value").unwrap()), [Bool(true), Bool(false)]);
    assert_eq!(items(p.field("integer_array_value").unwrap()), [Int(1), Int(-2)]);
    assert_eq!(items(p.field("double_array_value").unwrap()), [Float(0.5)]);
    let strings: Vec<_> = items(p.field("string_array_value").unwrap()).iter().map(|v| string(v).to_owned()).collect();
    assert_eq!(strings, ["a", "bc"]);

    // ParameterDescriptor(name='p', type=2, description='d',
    //   integer_range=[IntegerRange(from_value=1, to_value=10, step=1)], read_only=True)
    let d = sample("rcl_interfaces/ParameterDescriptor", "integer_range");
    let range = items(d.field("integer_range").unwrap());
    assert_eq!(range, [DecodedValue::Message(vec![Int(1), Int(10), UInt(1)])]);
    assert_eq!(d.field("read_only"), Some(&Bool(true)));
    assert_eq!(items(d.field("floating_point_range").unwrap()), []);

    // CameraInfo(header=(1 s, 2 ns, 'cam'), 480x640, 'plumb_bob', d=[0.1..0.5], k=[0..8],
    //   r=[1]*9, p=[0..11], binning 1/2, roi=(3, 4, 5, 6, do_rectify=True))
    let c = sample("sensor_msgs/CameraInfo", "plumb_bob");
    assert_eq!((c.header_stamp_ns(), c.header_frame_id()), (Some(1_000_000_002), Some("cam")));
    assert_eq!((c.field("height"), c.field("width")), (Some(&UInt(480)), Some(&UInt(640))));
    assert_eq!(string(c.field("distortion_model").unwrap()), "plumb_bob");
    assert_eq!(items(c.field("d").unwrap()), [Float(0.1), Float(0.2), Float(0.3), Float(0.4), Float(0.5)]);
    assert_eq!(items(c.field("k").unwrap()), (0..9).map(|i| Float(f64::from(i))).collect::<Vec<_>>());
    assert_eq!(items(c.field("p").unwrap()).len(), 12);
    assert_eq!(c.field("binning_y"), Some(&UInt(2)));
    assert_eq!(at(&c, "roi.width"), &UInt(6));
    assert_eq!(at(&c, "roi.do_rectify"), &Bool(true));

    // LaserScan(header=(1700000000 s, 123456789 ns, 'laser'), angle_min=-1.5, range_max=30,
    //   ranges=[0, 0.25, .. 24.75] (100, sliced), intensities=[1, 2, 3] (expanded))
    let l = sample("sensor_msgs/LaserScan", "100_beams");
    assert_eq!(l.header_stamp_ns(), Some(1_700_000_000_123_456_789));
    assert_eq!(l.header_frame_id(), Some("laser"));
    assert_eq!(l.field("angle_min"), Some(&Float(-1.5)));
    assert_eq!(l.field("range_max"), Some(&Float(30.0)));
    let Some(DecodedValue::Primitives(ranges)) = l.field("ranges") else { panic!("ranges are not sliced") };
    assert_eq!((ranges.primitive(), ranges.len()), (Primitive::Float32, 100));
    assert_eq!(ranges.get(99), Some(Float(24.75)));
    assert_eq!(ranges.get(100), None);
    assert_eq!(l.field("intensities"), Some(&DecodedValue::Array(vec![Float(1.0), Float(2.0), Float(3.0)])));

    // PointCloud2(header=(5, 6, 'lidar'), 1x2, fields x/y float32, point_step 8, row_step 16,
    //   data=bytes(range(16)), is_dense=True)
    let pc = sample("sensor_msgs/PointCloud2", "xy");
    assert_eq!(pc.header_frame_id(), Some("lidar"));
    let fields = items(pc.field("fields").unwrap());
    assert_eq!(fields[1], DecodedValue::Message(vec![DecodedValue::String("y".into()), UInt(4), UInt(7), UInt(1)]));
    let Some(DecodedValue::Primitives(data)) = pc.field("data") else { panic!("data is not sliced") };
    assert_eq!(data.bytes().as_ref(), (0..16).collect::<Vec<u8>>());
    assert_eq!(pc.field("is_dense"), Some(&Bool(true)));

    // TFMessage([(10 s, 20 ns, 'map' -> 'odom', x=1, w=1), (11, 21, 'odom' -> 'base_link', y=-2.5, z=0.5)])
    let tf = sample("tf2_msgs/TFMessage", "two_transforms");
    assert_eq!(tf.header_stamp_ns(), None, "no top-level header");
    let transforms = items(tf.field("transforms").unwrap());
    assert_eq!(transforms.len(), 2);
    let DecodedValue::Message(second) = &transforms[1] else { panic!() };
    assert_eq!(string(&second[1]), "base_link");
    let DecodedValue::Message(transform) = &second[2] else { panic!() };
    assert_eq!(transform[0], DecodedValue::Message(vec![Float(0.0), Float(-2.5), Float(0.0)]));
    // Quaternion.w defaults to 1.
    assert_eq!(transform[1], DecodedValue::Message(vec![Float(0.0), Float(0.0), Float(0.5), Float(1.0)]));

    // PoseWithCovariance(covariance=[0..35]): float64[36], not above the threshold: expanded.
    let pose = sample("geometry_msgs/PoseWithCovariance", "covariance");
    assert_eq!(items(pose.field("covariance").unwrap())[35], Float(35.0));
    assert!(matches!(pose.field("covariance"), Some(DecodedValue::Array(_))));

    // DiagnosticArray(header=(3, 4, ''), [Status(level=2, 'motor', 'hot', 'm1', [('temp', '90')])])
    let diag = sample("diagnostic_msgs/DiagnosticArray", "one_status");
    assert_eq!((diag.header_stamp_ns(), diag.header_frame_id()), (Some(3_000_000_004), Some("")));
    let status = items(diag.field("status").unwrap());
    let DecodedValue::Message(status) = &status[0] else { panic!() };
    assert_eq!(status[0], UInt(2));
    assert_eq!(string(&status[1]), "motor");
    assert_eq!(items(&status[4]), [DecodedValue::Message(vec![DecodedValue::String("temp".into()), DecodedValue::String("90".into())])]);
}

#[test]
fn one_megabyte_point_cloud_data_is_not_copied() {
    let ty = message_type("sensor_msgs/PointCloud2");
    let data: Vec<u8> = (0..1 << 20).map(|i| i as u8).collect();
    let payload = point_cloud(&data);
    let decoded = decode(&ty, &payload).unwrap();
    let Some(DecodedValue::Primitives(array)) = decoded.field("data") else { panic!("data is not sliced") };
    assert_eq!(array.len(), 1 << 20);
    // The slice points into the received buffer.
    let start = array.bytes().as_ptr() as usize - payload.as_ptr() as usize;
    assert!(start + array.len() <= payload.len());
    assert_eq!(&payload[start..start + array.len()], data.as_slice());
}

/// A PointCloud2 with x, y, z float32 fields and `data`.
pub fn point_cloud(data: &[u8]) -> Bytes {
    let mut w = Writer::new();
    w.header(1, 2, "lidar").u32(1).u32(data.len() as u32 / 16);
    w.u32(3);
    for (i, name) in ["x", "y", "z"].iter().enumerate() {
        w.string(name).u32(4 * i as u32).u8(7).u32(1);
    }
    w.u8(0).u32(16).u32(data.len() as u32).bytes(data).u8(1);
    w.finish()
}

/// Deterministic xorshift64* for the property tests.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn truncated_samples_fail_cleanly() {
    for raw in cdr_samples() {
        let ty = message_type_in(&raw.distro, &raw.type_name);
        let full = raw.cdr.clone();
        // Every prefix decodes or fails; none panics. Prefixes that cut a value fail.
        for len in 0..full.len() {
            let _ = decode(&ty, &full.slice(..len));
        }
        assert!(decode(&ty, &full.slice(..full.len() / 2)).is_err() || full.len() < 16, "{}", raw.id());
    }
}

#[test]
fn random_bytes_never_panic() {
    let messages = definitions("msg");
    let types: Vec<_> = messages.keys().map(|(p, n)| message_type(&format!("{p}/{n}"))).collect();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let limits = DecodeLimits { max_values: 10_000 };
    for _ in 0..20 {
        for ty in &types {
            let len = rng.below(512);
            let mut payload: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            if payload.len() >= 4 && rng.below(4) != 0 {
                payload[..4].copy_from_slice(&[0, 1, 0, 0]);
            }
            let _ = decode_with(ty, &Bytes::from(payload), &limits);
        }
    }
}

#[test]
fn mutated_samples_never_panic() {
    let mut rng = Rng(42);
    for raw in cdr_samples() {
        let ty = message_type_in(&raw.distro, &raw.type_name);
        let original = raw.cdr.to_vec();
        for _ in 0..2_000 {
            let mut bytes = original.clone();
            for _ in 0..=rng.below(4) {
                let i = 4 + rng.below(bytes.len().saturating_sub(4).max(1));
                if let Some(b) = bytes.get_mut(i) {
                    *b = rng.next() as u8;
                }
            }
            let _ = decode(&ty, &Bytes::from(bytes));
        }
    }
}

#[test]
fn huge_lengths_are_rejected_before_allocating() {
    // LaserScan whose `ranges` claims 1 billion floats in a 100-byte payload.
    let ty = message_type("sensor_msgs/LaserScan");
    let mut w = Writer::new();
    w.header(0, 0, "").f32(0.0).f32(0.0).f32(0.0).f32(0.0).f32(0.0).f32(0.0).f32(0.0).u32(1_000_000_000);
    let err = decode(&ty, &w.finish()).unwrap_err();
    assert!(matches!(err, DecodeError::LengthTooLarge { len: 1_000_000_000, .. }), "{err:?}");

    // TFMessage with more transforms than the value limit allows.
    let ty = message_type("tf2_msgs/TFMessage");
    let mut w = Writer::new();
    w.u32(1000);
    for _ in 0..1000 {
        w.header(0, 0, "a").string("b").f64(0.0).f64(0.0).f64(0.0).f64(0.0).f64(0.0).f64(0.0).f64(1.0);
    }
    let payload = w.finish();
    assert!(decode(&ty, &payload).is_ok());
    let err = decode_with(&ty, &payload, &DecodeLimits { max_values: 5_000 }).unwrap_err();
    assert_eq!(err, DecodeError::TooManyValues { limit: 5_000 });
    assert_eq!(err.code(), ros2studio_domain::error::ErrorCode::ResourceExhausted);
}

#[test]
fn every_fixture_type_decodes_its_zero_payload() {
    // All-zero bodies are valid for every type whose arrays are all variable-length
    // (zero length) and whose strings are empty; a zero string length is accepted too.
    let messages = definitions("msg");
    for (package, name) in messages.keys() {
        let ty = message_type(&format!("{package}/{name}"));
        let mut payload = vec![0, 1, 0, 0];
        payload.resize(4 + 64 * 1024, 0);
        decode(&ty, &Bytes::from(payload)).unwrap_or_else(|e| panic!("{package}/{name}: {e}"));
    }
}

/// A random value of `ty`: arrays of up to 4 elements (sometimes 70 primitives, to cross
/// the slicing threshold), strings of mixed scripts within their bounds, finite floats.
fn random_value(ty: &FieldType, rng: &mut Rng) -> DecodedValue {
    let Some(array) = ty.array else {
        return random_element(&ty.element, rng);
    };
    let len = match array {
        Array::Fixed(n) => n as usize,
        Array::Bounded(bound) => rng.below(bound.min(4) as usize + 1),
        Array::Unbounded if matches!(ty.element, ElementType::Primitive(_)) && rng.below(4) == 0 => 70,
        Array::Unbounded => rng.below(5),
    };
    DecodedValue::Array((0..len).map(|_| random_element(&ty.element, rng)).collect())
}

fn random_element(element: &ElementType, rng: &mut Rng) -> DecodedValue {
    use DecodedValue::{Bool, Float, Int, UInt};
    match element {
        ElementType::Primitive(p) => {
            let bits = rng.next();
            match p {
                Primitive::Bool => Bool(bits & 1 == 1),
                Primitive::Byte | Primitive::Char | Primitive::UInt8 => UInt(u64::from(bits as u8)),
                Primitive::UInt16 => UInt(u64::from(bits as u16)),
                Primitive::UInt32 => UInt(u64::from(bits as u32)),
                Primitive::UInt64 => UInt(bits),
                Primitive::Int8 => Int(i64::from(bits as i8)),
                Primitive::Int16 => Int(i64::from(bits as i16)),
                Primitive::Int32 => Int(i64::from(bits as i32)),
                Primitive::Int64 => Int(bits as i64),
                Primitive::Float32 => Float(Some(f32::from_bits(bits as u32)).filter(|f| !f.is_nan()).map_or(0.5, f64::from)),
                Primitive::Float64 => Float(Some(f64::from_bits(bits)).filter(|f| !f.is_nan()).unwrap_or(0.5)),
            }
        }
        ElementType::String { wide, bound } => {
            const CHARS: [char; 8] = ['a', 'Z', '0', ' ', '\t', 'é', '中', '😀'];
            let mut text = String::new();
            for _ in 0..rng.below(9) {
                let c = CHARS[rng.below(CHARS.len())];
                let len = if *wide { text.encode_utf16().count() + c.len_utf16() } else { text.len() + c.len_utf8() };
                if bound.is_none_or(|b| len <= b as usize) {
                    text.push(c);
                }
            }
            DecodedValue::String(text)
        }
        ElementType::Message(m) => DecodedValue::Message(m.fields.iter().map(|f| random_value(&f.ty, rng)).collect()),
    }
}

/// Values with every sliced primitive array expanded, so both forms compare equal.
fn expand(value: &DecodedValue) -> DecodedValue {
    match value {
        DecodedValue::Primitives(items) => DecodedValue::Array(items.iter().collect()),
        DecodedValue::Array(items) => DecodedValue::Array(items.iter().map(expand).collect()),
        DecodedValue::Message(fields) => DecodedValue::Message(fields.iter().map(expand).collect()),
        other => other.clone(),
    }
}

#[test]
fn every_fixture_type_round_trips() {
    let types = all_message_types();
    assert_eq!(types.len(), 147 + 2 * 24);
    let mut rng = Rng(7);
    for ty in &types {
        // Defaults decode back exactly, in the same (sliced or expanded) form.
        let default = DecodedMessage::default_of(ty);
        let bytes = Bytes::from(encode(&default).unwrap_or_else(|e| panic!("{}: {e}", ty.name)));
        assert_eq!(decode(ty, &bytes).unwrap(), default, "{}", ty.name);

        for _ in 0..20 {
            let fields: Vec<_> = ty.fields.iter().map(|f| random_value(&f.ty, &mut rng)).collect();
            let message = DecodedMessage::new(ty.clone(), fields);
            let bytes = Bytes::from(encode(&message).unwrap_or_else(|e| panic!("{}: {e}", ty.name)));
            let decoded = decode(ty, &bytes).unwrap_or_else(|e| panic!("{}: {e}", ty.name));
            assert_eq!(decoded.fields().iter().map(expand).collect::<Vec<_>>(), message.fields(), "{}", ty.name);
            // Re-encoding the decoded form (sliced arrays copied as a whole) gives the same bytes.
            assert_eq!(encode(&decoded).unwrap(), bytes, "{}", ty.name);
        }
    }
}

#[test]
fn encoding_a_megabyte_point_cloud() {
    let ty = message_type("sensor_msgs/PointCloud2");
    let data: Vec<u8> = (0..1 << 20).map(|i| i as u8).collect();
    let payload = point_cloud(&data);
    let decoded = decode(&ty, &payload).unwrap();
    assert_eq!(encode(&decoded).unwrap(), payload);
}
