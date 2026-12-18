//! Bags of the sqlite3 fixtures (`tests/fixtures/bags`), and of MCAP files stood in for by
//! an in-memory storage: the comparison of real MCAP bags with the official tools is in
//! `tests/compatibility`, where `source-mcap` is at hand.

use std::fs;
use std::sync::Mutex;

use ros2studio_application::error::{CodedError, ErrorCode};
use ros2studio_application::model::{SourceId, TimeRange};
use ros2studio_application::testing::temp_file;

use super::*;

fn fixture(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/bags/jazzy").join(case)
}

fn no_mcap(_: &Path) -> Result<Box<dyn DataSource>, SourceError> {
    panic!("no MCAP file expected")
}

fn open(path: &Path) -> Rosbag2Source {
    Rosbag2Source::open(path, SourceId::new("file:bag"), &no_mcap).unwrap()
}

fn read(bag: &Rosbag2Source, channels: &[usize], range: TimeRange) -> Vec<SourceRecord> {
    bag.read(channels, range).unwrap().map(Result::unwrap).collect()
}

fn topics(bag: &Rosbag2Source) -> Vec<(&str, &str, Option<u64>, bool)> {
    bag.channels().iter().map(|c| (c.topic.as_str(), c.type_name.as_str(), c.message_count, c.definition.is_some())).collect()
}

#[test]
fn sqlite3_bags_list_their_topics_and_read_in_log_time_order() {
    let bag = open(&fixture("sqlite3"));
    assert_eq!((bag.storage(), bag.file_count()), ("sqlite3", 1));
    assert_eq!(
        topics(&bag),
        [
            ("/chatter", "std_msgs/msg/String", Some(26), true),
            ("/image", "sensor_msgs/msg/Image", Some(5), true),
            // The recorder found no definition for it.
            ("/silent", "std_msgs/msg/Empty", Some(0), false),
            ("/tf", "tf2_msgs/msg/TFMessage", Some(13), true),
        ]
    );
    let def = bag.channels()[3].definition.as_ref().unwrap();
    assert!(def.text.contains("MSG: geometry_msgs/TransformStamped"), "dependencies are bundled");
    let all = read(&bag, &[], TimeRange::ALL);
    assert_eq!(all.len(), 44);
    assert!(all.windows(2).all(|w| w[0].log_time_ns <= w[1].log_time_ns));
    assert_eq!(bag.time_range(), TimeRange::new(all[0].log_time_ns, all[43].log_time_ns + 1));
    assert!(all.iter().all(|r| r.publish_time_ns.is_none() && r.sequence.is_none()), "sqlite3 stores neither");
    // Filters agree with filtering everything.
    let range = TimeRange::new(all[5].log_time_ns, all[30].log_time_ns).unwrap();
    let want = |r: &&SourceRecord| (r.channel == 0 || r.channel == 3) && range.contains(r.log_time_ns);
    let expected: Vec<_> = all.iter().filter(want).map(|r| (r.channel, r.log_time_ns)).collect();
    let got: Vec<_> = read(&bag, &[0, 3], range).iter().map(|r| (r.channel, r.log_time_ns)).collect();
    assert_eq!(got, expected);
    assert!(read(&bag, &[2], TimeRange::ALL).is_empty());
}

#[test]
fn compressed_messages_read_like_plain_ones() {
    let plain = read(&open(&fixture("sqlite3")), &[], TimeRange::ALL);
    let compressed = open(&fixture("sqlite3_zstd_message"));
    let decompressed = read(&compressed, &[], TimeRange::ALL);
    let shape = |r: &[SourceRecord]| r.iter().map(|r| (r.channel, r.log_time_ns, r.cdr.len())).collect::<Vec<_>>();
    assert_eq!(shape(&decompressed), shape(&plain));
    let image = decompressed.iter().find(|r| r.channel == 1).unwrap();
    assert_eq!(&image.cdr[..4], &[0, 1, 0, 0], "a CDR header after decompression");
}

#[test]
fn a_lone_db3_and_a_bag_without_metadata_still_open() {
    let db3 = fixture("sqlite3").join("sqlite3_0.db3");
    let alone = temp_file("bag", b"").parent().unwrap().join("alone.db3");
    fs::copy(&db3, &alone).unwrap();
    let lone = open(&alone);
    assert_eq!(lone.channels().iter().map(|c| c.message_count).collect::<Vec<_>>(), [None; 4], "counts come from metadata.yaml");
    assert_eq!(read(&lone, &[], TimeRange::ALL).len(), 44);
    // A directory of split files and no metadata.yaml (the recording did not finish).
    let dir = temp_file("bag", b"").parent().unwrap().to_owned();
    for n in [0, 1] {
        fs::copy(&db3, dir.join(format!("run_{n}.db3"))).unwrap();
    }
    fs::write(dir.join("notes.txt"), "x").unwrap();
    let bag = open(&dir);
    assert_eq!(bag.file_count(), 2);
    assert_eq!(read(&bag, &[], TimeRange::ALL).len(), 88, "both files, merged");
    assert!(is_bag(&dir) && is_bag(&db3) && is_bag(&fixture("mcap").join("metadata.yaml")));
    assert!(!is_bag(&fixture("mcap").join("mcap_0.mcap")));
}

#[test]
fn unsupported_and_damaged_bags_are_refused() {
    let refuse = |path: &Path| Rosbag2Source::open(path, SourceId::new("b"), &no_mcap).err().unwrap();
    assert_eq!(refuse(&fixture("mcap_zstd_file")).code(), ErrorCode::Unimplemented);
    assert_eq!(refuse(&fixture("no_such_bag")), SourceError::NotFound);
    let dir = temp_file("bag", b"").parent().unwrap().to_owned();
    let meta = fs::read_to_string(fixture("sqlite3").join("metadata.yaml")).unwrap();
    fs::write(dir.join("metadata.yaml"), meta.replace("- sqlite3_0.db3", "- ../../etc/passwd")).unwrap();
    assert_eq!(refuse(&dir), SourceError::Corrupt { offset: None }, "metadata does not lead outside the bag");
    fs::write(dir.join("metadata.yaml"), "rosbag2_bagfile_information: [").unwrap();
    assert_eq!(refuse(&dir).code(), ErrorCode::InvalidArgument);
    let not_db = temp_file("bag", b"SQLite format 3? no.");
    let not_db3 = not_db.with_extension("db3");
    fs::rename(&not_db, &not_db3).unwrap();
    assert_eq!(refuse(&not_db3).code(), ErrorCode::Unimplemented);
}

/// An MCAP storage file stood in for: fixed records of one channel.
struct Storage {
    info: DataSourceInfo,
    channels: Vec<ChannelInfo>,
    times: Vec<i64>,
    /// Times at which an error is returned instead.
    errors: Vec<i64>,
}

impl DataSource for Storage {
    fn info(&self) -> &DataSourceInfo {
        &self.info
    }
    fn channels(&self) -> &[ChannelInfo] {
        &self.channels
    }
    fn time_range(&self) -> Option<TimeRange> {
        TimeRange::new(*self.times.first()?, self.times.last()? + 1)
    }
    fn read(
        &self,
        channels: &[usize],
        range: TimeRange,
    ) -> Result<Box<dyn Iterator<Item = Result<SourceRecord, SourceError>> + Send + '_>, SourceError> {
        assert!(channels.is_empty() || channels == [0]);
        Ok(Box::new(self.times.iter().filter(move |t| range.contains(**t)).map(|&t| {
            if self.errors.contains(&t) {
                return Err(SourceError::Corrupt { offset: Some(t as u64) });
            }
            Ok(SourceRecord {
                channel: 0,
                log_time_ns: t,
                publish_time_ns: Some(t - 1),
                sequence: None,
                cdr: Bytes::from_static(&[0, 1, 0, 0]),
            })
        })))
    }
}

#[test]
fn split_mcap_files_are_merged_by_log_time() {
    // Three files: a and b follow each other, c overlaps b (a late message) and has its
    // own topic.
    let dir = temp_file("bag", b"").parent().unwrap().to_owned();
    let meta = fs::read_to_string(fixture("mcap").join("metadata.yaml")).unwrap();
    fs::write(dir.join("metadata.yaml"), meta).unwrap();
    let opened = Mutex::new(Vec::new());
    let open_mcap = |path: &Path| -> Result<Box<dyn DataSource>, SourceError> {
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        opened.lock().unwrap().push(name.clone());
        let (topic, type_name, times, errors) = match name.as_str() {
            "mcap_0.mcap" => ("/chatter", "std_msgs/msg/String", vec![10, 20, 30], vec![]),
            "mcap_1.mcap" => ("/chatter", "std_msgs/msg/String", vec![40, 50, 60], vec![50]),
            _ => ("/extra", "std_msgs/msg/Empty", vec![45, 70], vec![]),
        };
        let channel =
            ChannelInfo { topic: topic.into(), type_name: type_name.into(), definition: None, message_count: Some(times.len() as u64) };
        Ok(Box::new(Storage { info: DataSourceInfo::file(SourceId::new(name)), channels: vec![channel], times, errors }))
    };
    let bag = Rosbag2Source::open(&dir, SourceId::new("b"), &open_mcap).unwrap();
    assert_eq!(bag.file_count(), 3);
    assert_eq!(*opened.lock().unwrap(), ["mcap_0.mcap", "mcap_1.mcap", "mcap_2.mcap"], "in metadata order");
    let names: Vec<_> = bag.channels().iter().map(|c| c.topic.as_str()).collect();
    assert_eq!(names, ["/chatter", "/image", "/silent", "/tf", "/extra"], "metadata topics first, then what only a file has");
    assert_eq!(bag.channels()[4].message_count, None, "metadata does not count it");
    let got: Vec<_> = bag.read(&[], TimeRange::ALL).unwrap().map(|r| r.map(|r| (r.channel, r.log_time_ns))).collect();
    // The damaged message is reported as soon as it is met; it only loses itself.
    let corrupt = Err(SourceError::Corrupt { offset: Some(50) });
    assert_eq!(got, [Ok((0, 10)), Ok((0, 20)), Ok((0, 30)), Ok((0, 40)), corrupt, Ok((4, 45)), Ok((0, 60)), Ok((4, 70))]);
    assert_eq!(bag.time_range(), TimeRange::new(10, 71));
    // A read past the first file does not touch it.
    let late: Vec<_> = bag.read(&[4], TimeRange::new(41, 100).unwrap()).unwrap().map(|r| r.unwrap().log_time_ns).collect();
    assert_eq!(late, [45, 70]);
}

/// Review fix: paging moves its lower bound with the cursor; messages with equal
/// timestamps across page boundaries are all read, once, in `(timestamp, id)` order.
#[test]
fn sqlite3_pages_through_equal_timestamps() {
    let dir = temp_file("bag", b"").parent().unwrap().to_owned();
    let path = dir.join("many.db3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE topics(id INTEGER PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL, serialization_format TEXT NOT NULL);
         CREATE TABLE messages(id INTEGER PRIMARY KEY, topic_id INTEGER NOT NULL, timestamp INTEGER NOT NULL, data BLOB NOT NULL);
         CREATE INDEX timestamp_idx ON messages (timestamp ASC);
         INSERT INTO topics VALUES (1, '/a', 'std_msgs/msg/String', 'cdr'), (2, '/b', 'std_msgs/msg/String', 'cdr');",
    )
    .unwrap();
    // Written out of time order; three messages per timestamp.
    db.execute_batch("BEGIN").unwrap();
    for i in (0..1000i64).rev() {
        db.execute(
            "INSERT INTO messages (topic_id, timestamp, data) VALUES (?1, ?2, ?3)",
            rusqlite::params![1 + i % 2, i / 3, i.to_le_bytes().to_vec()],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
    drop(db);
    let bag = open(&path);
    let all = read(&bag, &[], TimeRange::ALL);
    assert_eq!(all.len(), 1000);
    assert!(all.windows(2).all(|w| w[0].log_time_ns <= w[1].log_time_ns));
    let mut seen: Vec<i64> = all.iter().map(|r| i64::from_le_bytes(r.cdr[..8].try_into().unwrap())).collect();
    seen.sort();
    assert_eq!(seen, (0..1000).collect::<Vec<_>>(), "each message once");
    let late = read(&bag, &[1], TimeRange::new(300, 310).unwrap());
    assert_eq!(late.len(), 15, "30 messages in [300, 310), half of them on /b");
}

/// Review fix: a .db3 listed by the metadata next to it opens as its bag (here: its
/// messages are decompressed); Foxy-era paths (version 3) are relative to the bag's parent.
#[test]
fn a_db3_of_a_bag_and_foxy_paths_open_as_the_bag() {
    let plain = read(&open(&fixture("sqlite3")), &[], TimeRange::ALL);
    let db3 = open(&fixture("sqlite3_zstd_message").join("sqlite3_zstd_message_0.db3"));
    let shape = |r: &[SourceRecord]| r.iter().map(|r| (r.channel, r.log_time_ns, r.cdr.len())).collect::<Vec<_>>();
    assert_eq!(shape(&read(&db3, &[], TimeRange::ALL)), shape(&plain), "decompressed as its bag says");
    assert_eq!(db3.channels()[0].message_count, Some(26), "counts from the bag's metadata");

    let root = temp_file("bag", b"").parent().unwrap().to_owned();
    let dir = root.join("old_bag");
    fs::create_dir(&dir).unwrap();
    fs::copy(fixture("sqlite3").join("sqlite3_0.db3"), dir.join("old_bag_0.db3")).unwrap();
    let meta = fs::read_to_string(fixture("sqlite3").join("metadata.yaml")).unwrap();
    let meta = meta.replace("version: 9", "version: 3").replace("- sqlite3_0.db3", "- old_bag/old_bag_0.db3");
    fs::write(dir.join("metadata.yaml"), meta).unwrap();
    assert_eq!(read(&open(&dir), &[], TimeRange::ALL).len(), 44);
}
