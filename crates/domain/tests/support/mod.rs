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
    fixtures_in("jazzy")
}

/// The msg/srv fixtures of a Distribution.
pub fn fixtures_in(distro: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/msgdefs").join(distro)
}

/// `(package, name) -> definition text` for every `.msg` (`kind = "msg"`) or `.srv` file.
pub fn definitions(kind: &str) -> BTreeMap<(String, String), String> {
    definitions_in("jazzy", kind)
}

pub fn definitions_in(distro: &str, kind: &str) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for package in fs::read_dir(fixtures_in(distro)).expect("fixtures directory") {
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
    message_type_in("jazzy", type_name)
}

/// The resolved type `package/Name` from the fixtures of a Distribution.
pub fn message_type_in(distro: &str, type_name: &str) -> Arc<MessageType> {
    let (package, name) = type_name.split_once('/').expect("package/Name");
    let messages = definitions_in(distro, "msg");
    let definition = &messages[&(package.to_owned(), name.to_owned())];
    TypeRegistry::new().add_message(type_name, &full_text(&messages, package, definition)).expect("fixture parses")
}

/// Every message type of the fixtures, service requests and responses included, from one
/// registry.
pub fn all_message_types() -> Vec<Arc<MessageType>> {
    let mut pending: Vec<_> = definitions("msg").into_iter().collect();
    let mut registry = TypeRegistry::new();
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|((package, name), text)| registry.add_message(&format!("{package}/{name}"), text).is_err());
        assert!(pending.len() < before, "unresolvable fixtures");
    }
    for ((package, name), text) in definitions("srv") {
        registry.add_service(&format!("{package}/{name}"), &text).expect("fixture parses");
    }
    registry.messages().cloned().collect()
}

/// A little-endian XCDR1 writer for building test payloads independently of the encoder.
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

/// A CDR compatibility sample: `tests/fixtures/cdr/<distro>/<package>/<Type>/<case>.cdr`.
pub struct CdrSample {
    pub distro: String,
    /// `package/Type`.
    pub type_name: String,
    pub case: String,
    pub path: PathBuf,
    pub cdr: bytes::Bytes,
}

impl CdrSample {
    /// `distro/package/Type/case`.
    pub fn id(&self) -> String {
        format!("{}/{}/{}", self.distro, self.type_name, self.case)
    }
}

/// Every CDR sample of every Distribution, sorted.
pub fn cdr_samples() -> Vec<CdrSample> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/cdr");
    let mut out = Vec::new();
    for distro in sorted_dirs(&root) {
        for package in sorted_dirs(&distro) {
            for ty in sorted_dirs(&package) {
                let mut files: Vec<PathBuf> =
                    fs::read_dir(&ty).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "cdr")).collect();
                files.sort();
                for path in files {
                    out.push(CdrSample {
                        distro: file_name(&distro),
                        type_name: format!("{}/{}", file_name(&package), file_name(&ty)),
                        case: path.file_stem().unwrap().to_string_lossy().into_owned(),
                        cdr: bytes::Bytes::from(fs::read(&path).unwrap()),
                        path,
                    });
                }
            }
        }
    }
    // Guards against a moved directory silently skipping everything.
    assert!(out.len() >= 37, "only {} CDR samples found under {}", out.len(), root.display());
    out
}

/// The sample `distro/package/Type/case`.
pub fn cdr_sample(distro: &str, type_name: &str, case: &str) -> CdrSample {
    cdr_samples()
        .into_iter()
        .find(|s| s.distro == distro && s.type_name == type_name && s.case == case)
        .unwrap_or_else(|| panic!("no CDR sample {distro}/{type_name}/{case}"))
}

fn sorted_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}
