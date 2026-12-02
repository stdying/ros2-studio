//! Helpers shared by the integration tests and benchmarks: the msg/srv fixtures and a
//! minimal CDR writer.

#![allow(dead_code, unreachable_pub)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ros2studio_domain::msgdef::{MessageType, TypeRegistry};

const PRIMITIVES: &[&str] =
    &["bool", "byte", "char", "float32", "float64", "int8", "uint8", "int16", "uint16", "int32", "uint32", "int64", "uint64"];

const DELIMITER: &str = "================================================================================";

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/msgdefs/jazzy")
}

/// `(package, name) -> definition text` for every `.msg` (`kind = "msg"`) or `.srv` file.
pub fn definitions(kind: &str) -> BTreeMap<(String, String), String> {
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
pub fn references(package: &str, text: &str) -> Vec<(String, String)> {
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
pub fn full_text(messages: &BTreeMap<(String, String), String>, package: &str, definition: &str) -> String {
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

/// The resolved type `package/Name` from the fixtures.
pub fn message_type(type_name: &str) -> Arc<MessageType> {
    let (package, name) = type_name.split_once('/').expect("package/Name");
    let messages = definitions("msg");
    let definition = &messages[&(package.to_owned(), name.to_owned())];
    TypeRegistry::new().add_message(type_name, &full_text(&messages, package, definition)).expect("fixture parses")
}

/// A little-endian XCDR1 writer for building test payloads (the real encoder is P1-03).
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer { buf: vec![0x00, 0x01, 0x00, 0x00] }
    }

    fn align(&mut self, n: usize) {
        while !(self.buf.len() - 4).is_multiple_of(n) {
            self.buf.push(0);
        }
    }

    pub fn u8(&mut self, v: u8) -> &mut Writer {
        self.buf.push(v);
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Writer {
        self.align(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i32(&mut self, v: i32) -> &mut Writer {
        self.u32(v as u32)
    }

    pub fn f32(&mut self, v: f32) -> &mut Writer {
        self.u32(v.to_bits())
    }

    pub fn f64(&mut self, v: f64) -> &mut Writer {
        self.align(8);
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn string(&mut self, s: &str) -> &mut Writer {
        self.u32(s.len() as u32 + 1);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        self
    }

    /// A `uint8[]` sequence.
    pub fn bytes(&mut self, data: &[u8]) -> &mut Writer {
        self.u32(data.len() as u32);
        self.buf.extend_from_slice(data);
        self
    }

    pub fn header(&mut self, sec: i32, nanosec: u32, frame_id: &str) -> &mut Writer {
        self.i32(sec).u32(nanosec).string(frame_id)
    }

    pub fn finish(&mut self) -> bytes::Bytes {
        bytes::Bytes::from(std::mem::take(&mut self.buf))
    }
}
