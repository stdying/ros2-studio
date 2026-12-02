//! Parses every message and service of the ROS 2 interface packages in
//! `tests/fixtures/msgdefs/` (copied from a Jazzy installation, see its README).
//!
//! Each type is given as rosbag2 / MCAP would store it: its definition followed by every
//! dependency after a `====` line and a `MSG: package/Type` header.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ros2studio_domain::msgdef::{Array, DefaultValue, ElementType, FieldPath, Primitive, TypeRegistry, Value};

const PACKAGES: &[&str] = &[
    "std_msgs",
    "geometry_msgs",
    "sensor_msgs",
    "nav_msgs",
    "tf2_msgs",
    "diagnostic_msgs",
    "visualization_msgs",
    "rcl_interfaces",
    "lifecycle_msgs",
];

const PRIMITIVES: &[&str] =
    &["bool", "byte", "char", "float32", "float64", "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64"];

const DELIMITER: &str = "================================================================================";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/msgdefs/jazzy")
}

/// `(package, name) -> definition text` for every `.msg` (`kind = "msg"`) or `.srv` file.
fn definitions(kind: &str) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for package in fs::read_dir(fixtures()).expect("fixtures directory") {
        let package = package.unwrap().path();
        let Ok(files) = fs::read_dir(package.join(kind)) else { continue };
        let package_name = package.file_name().unwrap().to_string_lossy().into_owned();
        for file in files {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|e| e == kind) {
                let name = file.file_stem().unwrap().to_string_lossy().into_owned();
                out.insert((package_name.clone(), name), fs::read_to_string(&file).unwrap());
            }
        }
    }
    out
}

/// The message types a definition refers to, as `(package, name)` (a light scan, like
/// rosbag2's dependency lookup; the parser under test is not used for it).
fn references(package: &str, text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap().trim();
        let Some(token) = line.split_whitespace().next() else { continue };
        if token == "---" {
            continue;
        }
        let base = token.split('[').next().unwrap();
        if PRIMITIVES.contains(&base) || base.starts_with("string") || base.starts_with("wstring") {
            continue;
        }
        out.push(match base.split_once('/') {
            Some((p, n)) => (p.to_owned(), n.to_owned()),
            None => (package.to_owned(), base.to_owned()),
        });
    }
    out
}

/// The full text of a type: its definition plus all transitive dependencies.
fn full_text(messages: &BTreeMap<(String, String), String>, package: &str, definition: &str) -> String {
    let mut text = definition.to_owned();
    let mut seen = BTreeSet::new();
    let mut queue = references(package, definition);
    while let Some(dep) = queue.pop() {
        if !seen.insert(dep.clone()) {
            continue;
        }
        let dep_text = messages.get(&dep).unwrap_or_else(|| panic!("fixture missing {}/{}", dep.0, dep.1));
        text.push_str(&format!("\n{DELIMITER}\nMSG: {}/{}\n{dep_text}", dep.0, dep.1));
        queue.extend(references(&dep.0, dep_text));
    }
    text
}

#[test]
fn every_message_and_service_parses_from_its_full_text() {
    let messages = definitions("msg");
    let services = definitions("srv");
    let mut parsed = (0, 0);
    for ((package, name), definition) in &messages {
        let text = full_text(&messages, package, definition);
        let ty =
            TypeRegistry::new().add_message(&format!("{package}/msg/{name}"), &text).unwrap_or_else(|e| panic!("{package}/{name}: {e}"));
        assert_eq!(ty.name.to_string(), format!("{package}/{name}"));
        parsed.0 += 1;
    }
    for ((package, name), definition) in &services {
        let text = full_text(&messages, package, definition);
        TypeRegistry::new().add_service(&format!("{package}/srv/{name}"), &text).unwrap_or_else(|e| panic!("{package}/{name}: {e}"));
        parsed.1 += 1;
    }
    // Every listed package is present.
    for package in PACKAGES {
        assert!(messages.keys().chain(services.keys()).any(|(p, _)| p == package), "no fixtures for {package}");
    }
    assert_eq!(parsed, (134, 21), "(messages, services) parsed");
}

#[test]
fn one_registry_accepts_definitions_without_dependencies() {
    // Register each bare `.msg` once its dependencies are known: the registry supplies them.
    let messages = definitions("msg");
    let mut pending: Vec<_> = messages.iter().collect();
    let mut registry = TypeRegistry::new();
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|((package, name), text)| registry.add_message(&format!("{package}/{name}"), text).is_err());
        assert!(pending.len() < before, "cannot register: {:?}", pending.iter().map(|(k, _)| k).collect::<Vec<_>>());
    }
    for ((package, name), definition) in definitions("srv") {
        registry.add_service(&format!("{package}/{name}"), &definition).unwrap();
    }
    assert_eq!(registry.messages().count(), 134 + 2 * 21);
    assert_eq!(registry.services().count(), 21);

    // A full text agrees with what the registry already has and shares its instances.
    let text = full_text(&messages, "sensor_msgs", &messages[&("sensor_msgs".into(), "Image".into())]);
    let image = registry.add_message("sensor_msgs/msg/Image", &text).unwrap();
    assert!(Arc::ptr_eq(&image, registry.message("sensor_msgs/Image").unwrap()));
}

#[test]
fn spot_checks() {
    let messages = definitions("msg");
    let mut registry = TypeRegistry::new();
    let mut add = |package: &str, name: &str| {
        let text = full_text(&messages, package, &messages[&(package.to_owned(), name.to_owned())]);
        registry.add_message(&format!("{package}/msg/{name}"), &text).unwrap()
    };

    let image = add("sensor_msgs", "Image");
    let names: Vec<_> = image.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["header", "height", "width", "encoding", "is_bigendian", "step", "data"]);
    assert_eq!(image.field("data").unwrap().ty.to_string(), "uint8[]");
    let stamp = FieldPath::parse("header.stamp.nanosec").unwrap().resolve(&image).unwrap();
    assert_eq!(stamp.element, ElementType::Primitive(Primitive::UInt32));

    let camera = add("sensor_msgs", "CameraInfo");
    assert_eq!(camera.field("k").unwrap().ty.array, Some(Array::Fixed(9)));
    assert_eq!(FieldPath::parse("roi.x_offset").unwrap().resolve(&camera).unwrap().to_string(), "uint32");

    let quaternion = add("geometry_msgs", "Quaternion");
    assert_eq!(quaternion.field("w").unwrap().default, Some(DefaultValue::Scalar(Value::Float(1.0))));

    let descriptor = add("rcl_interfaces", "ParameterDescriptor");
    assert_eq!(descriptor.field("integer_range").unwrap().ty.array, Some(Array::Bounded(1)));
    assert_eq!(descriptor.field("read_only").unwrap().default, Some(DefaultValue::Scalar(Value::Bool(false))));

    let state = add("lifecycle_msgs", "State");
    assert_eq!(state.constant("PRIMARY_STATE_ACTIVE").unwrap().value, Value::UInt(3));

    let status = add("diagnostic_msgs", "DiagnosticStatus");
    assert_eq!(status.constant("ERROR").unwrap().ty, ElementType::Primitive(Primitive::Byte));
    assert_eq!(FieldPath::parse("values[0].key").unwrap().resolve(&status).unwrap().to_string(), "string");

    let markers = add("visualization_msgs", "MarkerArray");
    let path = FieldPath::parse("markers[3].points[0].x").unwrap();
    assert_eq!(path.resolve(&markers).unwrap().to_string(), "float64");

    let tf = add("tf2_msgs", "TFMessage");
    let path = FieldPath::parse("transforms[0].transform.rotation.w").unwrap();
    assert_eq!(path.resolve(&tf).unwrap().to_string(), "float64");
}
