//! rosbag2 bags written by a ROS 2 Distribution (`tests/fixtures/bags/<distro>`, from
//! `agent/tools/bag_samples.py`) read by `source-rosbag2` and `source-mcap`, compared with
//! what the official tools read from them: `ros2 bag info` (topics, counts, start and
//! duration) and every message, in the order `rosbag2_py.SequentialReader` returns them,
//! decoded and compared as JSON.

use std::fs;
use std::path::{Path, PathBuf};

use ros2studio_application::error::{CodedError, ErrorCode};
use ros2studio_application::model::{SourceId, TimeRange};
use ros2studio_application::port::{DataSource, DefinitionEncoding, SourceError, SourceRecord};
use ros2studio_domain::cdr::decode;
use ros2studio_domain::cdr::json::to_json;
use ros2studio_domain::msgdef::TypeRegistry;
use ros2studio_source_mcap::McapSource;
use ros2studio_source_rosbag2::{is_bag, Rosbag2Source};
use serde_json::Value;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/bags/jazzy")
}

fn open_mcap(path: &Path) -> Result<Box<dyn DataSource>, SourceError> {
    Ok(Box::new(McapSource::open(path, SourceId::new(format!("file:{}", path.display())))?))
}

/// What the Studio's assembly does: a bag, or an MCAP file.
fn open(path: &Path) -> Result<Box<dyn DataSource>, SourceError> {
    if is_bag(path) {
        Ok(Box::new(Rosbag2Source::open(path, SourceId::new("file:bag"), &open_mcap)?))
    } else {
        open_mcap(path)
    }
}

fn cases() -> Vec<(String, Value)> {
    let mut cases: Vec<(String, Value)> = fs::read_dir(fixtures())
        .unwrap()
        .filter_map(|e| {
            let path = e.unwrap().path();
            let name = path.file_stem()?.to_str()?.to_owned();
            (path.extension()? == "json" && name != "info")
                .then(|| (name, serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()))
        })
        .collect();
    cases.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(cases.len(), 9, "every case of bag_samples.py");
    cases
}

/// `(topic, log time, message as JSON)` of every record.
fn decoded(source: &dyn DataSource, records: &[SourceRecord]) -> Vec<(String, i64, Value)> {
    records
        .iter()
        .map(|r| {
            let channel = &source.channels()[r.channel];
            let definition = channel.definition.as_ref().unwrap_or_else(|| panic!("{}: no definition", channel.topic));
            assert_eq!(definition.encoding, DefinitionEncoding::Ros2Msg);
            let ty = TypeRegistry::new().add_message(&definition.type_name, &definition.text).unwrap();
            let message = decode(&ty, &r.cdr).unwrap_or_else(|e| panic!("{} at {}: {e}", channel.topic, r.log_time_ns));
            (channel.topic.clone(), r.log_time_ns, to_json(&message))
        })
        .collect()
}

/// The official reader's messages in log-time order. It reads split files one after the
/// other, so a message logged earlier than the end of the previous file comes after it
/// there; the Studio merges the files by log time (spec §8.4: one timeline). Within a file
/// both orders are the same (ties keep the official order).
fn expected_messages(expected: &Value) -> Vec<(String, i64, Value)> {
    let mut messages: Vec<(String, i64, Value)> = expected["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["topic"].as_str().unwrap().to_owned(), m["log_time_ns"].as_i64().unwrap(), m["value"].clone()))
        .collect();
    messages.sort_by_key(|(_, t, _)| *t);
    messages
}

#[test]
fn bags_read_as_the_official_tools_read_them() {
    for (case, expected) in cases() {
        let path = fixtures().join(&case);
        let source = match open(&path) {
            Ok(source) => source,
            Err(e) if case == "mcap_zstd_file" => {
                assert_eq!(e.code(), ErrorCode::Unimplemented, "{case}: {e}");
                continue;
            }
            Err(e) => panic!("{case}: {e}"),
        };
        let info = &expected["info"];
        // `ros2 bag info`: topics with types and counts.
        let mut topics: Vec<Value> = source
            .channels()
            .iter()
            .map(|c| serde_json::json!({"name": c.topic, "type": c.type_name, "serialization_format": "cdr", "message_count": c.message_count.unwrap()}))
            .collect();
        topics.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        assert_eq!(Value::Array(topics), info["topics"], "{case}: topics");
        // Start and duration (rosbag2's duration is last minus first).
        let range = source.time_range().unwrap();
        assert_eq!(range.start_ns(), info["starting_time_ns"].as_i64().unwrap(), "{case}: start");
        assert_eq!(range.duration_ns() - 1, info["duration_ns"].as_u64().unwrap(), "{case}: duration");
        // Every message, in order, with its content.
        let records: Vec<SourceRecord> = source.read(&[], TimeRange::ALL).unwrap().map(Result::unwrap).collect();
        assert_eq!(records.len() as u64, info["message_count"].as_u64().unwrap(), "{case}: message count");
        let got = decoded(source.as_ref(), &records);
        let want = expected_messages(&expected);
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            assert_eq!(g, w, "{case}: message {i}");
        }
        assert_eq!(got.len(), want.len(), "{case}");
    }
}

#[test]
fn the_mcap_files_of_a_bag_read_on_their_own() {
    // Each MCAP storage file is an MCAP file: together they hold the bag's messages.
    for (case, expected) in cases() {
        let dir = fixtures().join(&case);
        let mut files: Vec<PathBuf> =
            fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "mcap")).collect();
        if files.is_empty() || case.contains("zstd") {
            continue; // sqlite3, or compressed messages (plain MCAP readers see zstd data)
        }
        files.sort();
        let mut all = Vec::new();
        for file in &files {
            let source = McapSource::open(file, SourceId::new("file:x")).unwrap();
            assert_eq!(source.scanned(), case == "mcap_unchunked" || case == "mcap_no_summary", "{case}: index from the summary");
            assert!(!source.damaged(), "{case}");
            let records: Vec<SourceRecord> = source.read(&[], TimeRange::ALL).unwrap().map(Result::unwrap).collect();
            // rosbag2 had no publish time to give (written from Python) and numbers nothing:
            // neither is made up.
            assert!(records.iter().all(|r| r.sequence.is_none() && r.publish_time_ns.is_none()), "{case}");
            all.extend(decoded(&source, &records));
        }
        all.sort_by_key(|(_, t, _)| *t);
        assert_eq!(all, expected_messages(&expected), "{case}");
    }
}
