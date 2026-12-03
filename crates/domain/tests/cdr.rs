//! CDR decoding against real ROS 2 payloads, robustness and the no-copy guarantee.

mod support;

use bytes::Bytes;
use ros2studio_domain::cdr::{decode, decode_with, DecodeError, DecodeLimits, DecodedMessage, DecodedValue};
use ros2studio_domain::error::CodedError;
use ros2studio_domain::msgdef::Primitive;
use support::{definitions, message_type, Writer};

/// `(type, payload)` serialized by `rclpy.serialization.serialize_message` on ROS 2 Jazzy
/// (rmw_fastrtps_cpp); the inputs are in the comments of `check_samples`. Padding bytes
/// carry whatever was in memory, as in real traffic.
const SAMPLES: &[(&str, &str)] = &[
    ("std_msgs/Empty", "0001000000620000"),
    ("std_msgs/String", "0001000003000000686900"),
    ("std_msgs/Char", "00010000c8620000"),
    ("std_msgs/Byte", "0001000007620000"),
    ("std_msgs/Int8MultiArray", "00010000000000000000000003000000ff0280"),
    ("std_msgs/Int16MultiArray", "00010000000000000000000002000000ffff0200"),
    ("rcl_interfaces/ParameterValue", "000100000901000000000000fbffffffffffffff000000000000f83f0700000068c3a96c6c6f000003000000010203000200000001000000020000000100000000000000feffffffffffffff0100000000000000000000000000e03f02000000020000006100000003000000626300"),
    ("rcl_interfaces/ParameterDescriptor", "00010000020000007000026a02000000640000000100000000010000000000000100000001000000000000000a000000000000000100000000000000"),
    ("sensor_msgs/CameraInfo", "0001000001000000020000000400000063616d00e0010000800200000a000000706c756d625f626f6200000005000000000000009a9999999999b93f9a9999999999c93f333333333333d33f9a9999999999d93f000000000000e03f0000000000000000000000000000f03f000000000000004000000000000008400000000000001040000000000000144000000000000018400000000000001c400000000000002040000000000000f03f000000000000f03f000000000000f03f000000000000f03f000000000000f03f000000000000f03f000000000000f03f000000000000f03f000000000000f03f0000000000000000000000000000f03f000000000000004000000000000008400000000000001040000000000000144000000000000018400000000000001c40000000000000204000000000000022400000000000002440000000000000264001000000020000000300000004000000050000000600000001"),
    ("sensor_msgs/LaserScan", "0001000000f1536515cd5b07060000006c617365720000000000c0bf0000c03f8fc2f53c00000000cdcccc3dcdcccc3d0000f04164000000000000000000803e0000003f0000403f0000803f0000a03f0000c03f0000e03f0000004000001040000020400000304000004040000050400000604000007040000080400000884000009040000098400000a0400000a8400000b0400000b8400000c0400000c8400000d0400000d8400000e0400000e8400000f0400000f84000000041000004410000084100000c4100001041000014410000184100001c4100002041000024410000284100002c4100003041000034410000384100003c4100004041000044410000484100004c4100005041000054410000584100005c4100006041000064410000684100006c4100007041000074410000784100007c41000080410000824100008441000086410000884100008a4100008c4100008e41000090410000924100009441000096410000984100009a4100009c4100009e410000a0410000a2410000a4410000a6410000a8410000aa410000ac410000ae410000b0410000b2410000b4410000b6410000b8410000ba410000bc410000be410000c0410000c2410000c4410000c641030000000000803f0000004000004040"),
    ("sensor_msgs/PointCloud2", "000100000500000006000000060000006c696461720000000100000002000000020000000200000078000000000000000700000001000000020000007900000004000000070000000100000000000000080000001000000010000000000102030405060708090a0b0c0d0e0f01"),
    ("tf2_msgs/TFMessage", "00010000020000000a00000014000000040000006d617000050000006f646f6d00e3efa6000000000000f03f00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f03f0b00000015000000050000006f646f6d00ffffff0a000000626173655f6c696e6b00000000000000000000000000000000000000000004c0000000000000000000000000000000000000000000000000000000000000e03f000000000000f03f"),
    ("geometry_msgs/PoseWithCovariance", "00010000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f03f0000000000000000000000000000f03f000000000000004000000000000008400000000000001040000000000000144000000000000018400000000000001c40000000000000204000000000000022400000000000002440000000000000264000000000000028400000000000002a400000000000002c400000000000002e4000000000000030400000000000003140000000000000324000000000000033400000000000003440000000000000354000000000000036400000000000003740000000000000384000000000000039400000000000003a400000000000003b400000000000003c400000000000003d400000000000003e400000000000003f400000000000004040000000000080404000000000000041400000000000804140"),
    ("diagnostic_msgs/DiagnosticArray", "000100000300000004000000010000000012b96a0100000002000000060000006d6f746f7200000004000000686f7400030000006d310000010000000500000074656d700000000003000000393000"),
];

fn hex(text: &str) -> Bytes {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect::<Vec<u8>>().into()
}

fn sample(type_name: &str) -> DecodedMessage {
    let (_, payload) = SAMPLES.iter().find(|(name, _)| *name == type_name).unwrap();
    decode(&message_type(type_name), &hex(payload)).unwrap_or_else(|e| panic!("{type_name}: {e}"))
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
    assert!(sample("std_msgs/Empty").fields().is_empty());
    // String(data='hi'), Char(data=200), Byte(data=7)
    assert_eq!(string(sample("std_msgs/String").field("data").unwrap()), "hi");
    assert_eq!(sample("std_msgs/Char").field("data"), Some(&UInt(200)));
    assert_eq!(sample("std_msgs/Byte").field("data"), Some(&UInt(7)));
    // Int8MultiArray(data=[-1, 2, -128]): a byte array, sliced; Int16MultiArray: expanded.
    let int8 = sample("std_msgs/Int8MultiArray");
    assert!(matches!(int8.field("data"), Some(DecodedValue::Primitives(_))));
    assert_eq!(items(int8.field("data").unwrap()), [Int(-1), Int(2), Int(-128)]);
    assert_eq!(sample("std_msgs/Int16MultiArray").field("data"), Some(&DecodedValue::Array(vec![Int(-1), Int(2)])));

    // ParameterValue(type=9, bool_value=True, integer_value=-5, double_value=1.5,
    //   string_value='héllo', byte_array_value=[1, 2, 3], bool_array_value=[True, False],
    //   integer_array_value=[1, -2], double_array_value=[0.5], string_array_value=['a', 'bc'])
    let p = sample("rcl_interfaces/ParameterValue");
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
    let d = sample("rcl_interfaces/ParameterDescriptor");
    let range = items(d.field("integer_range").unwrap());
    assert_eq!(range, [DecodedValue::Message(vec![Int(1), Int(10), UInt(1)])]);
    assert_eq!(d.field("read_only"), Some(&Bool(true)));
    assert_eq!(items(d.field("floating_point_range").unwrap()), []);

    // CameraInfo(header=(1 s, 2 ns, 'cam'), 480x640, 'plumb_bob', d=[0.1..0.5], k=[0..8],
    //   r=[1]*9, p=[0..11], binning 1/2, roi=(3, 4, 5, 6, do_rectify=True))
    let c = sample("sensor_msgs/CameraInfo");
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
    let l = sample("sensor_msgs/LaserScan");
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
    let pc = sample("sensor_msgs/PointCloud2");
    assert_eq!(pc.header_frame_id(), Some("lidar"));
    let fields = items(pc.field("fields").unwrap());
    assert_eq!(fields[1], DecodedValue::Message(vec![DecodedValue::String("y".into()), UInt(4), UInt(7), UInt(1)]));
    let Some(DecodedValue::Primitives(data)) = pc.field("data") else { panic!("data is not sliced") };
    assert_eq!(data.bytes().as_ref(), (0..16).collect::<Vec<u8>>());
    assert_eq!(pc.field("is_dense"), Some(&Bool(true)));

    // TFMessage([(10 s, 20 ns, 'map' -> 'odom', x=1, w=1), (11, 21, 'odom' -> 'base_link', y=-2.5, z=0.5)])
    let tf = sample("tf2_msgs/TFMessage");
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
    let pose = sample("geometry_msgs/PoseWithCovariance");
    assert_eq!(items(pose.field("covariance").unwrap())[35], Float(35.0));
    assert!(matches!(pose.field("covariance"), Some(DecodedValue::Array(_))));

    // DiagnosticArray(header=(3, 4, ''), [Status(level=2, 'motor', 'hot', 'm1', [('temp', '90')])])
    let diag = sample("diagnostic_msgs/DiagnosticArray");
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
    for (type_name, payload) in SAMPLES {
        let ty = message_type(type_name);
        let full = hex(payload);
        // Every prefix decodes or fails; none panics. Prefixes that cut a value fail.
        for len in 0..full.len() {
            let _ = decode(&ty, &full.slice(..len));
        }
        assert!(decode(&ty, &full.slice(..full.len() / 2)).is_err() || full.len() < 16, "{type_name}");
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
    for (type_name, payload) in SAMPLES {
        let ty = message_type(type_name);
        let original = hex(payload).to_vec();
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
