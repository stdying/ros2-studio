//! Reading files written by the `mcap` crate in every layout: chunked (each compression),
//! overlapping chunks, unchunked, without summary, cut short, damaged.

use std::collections::BTreeMap;
use std::io::Cursor;

use bytes::Bytes;
use mcap::records::MessageHeader;
use mcap::{Compression, WriteOptions, Writer};

use super::*;
use ros2studio_application::error::{CodedError, ErrorCode};
use ros2studio_application::model::{SourceCapability, SourceKind};
use ros2studio_application::port::DefinitionEncoding;

const STRING_DEF: &str = "string data";

/// A message to write: channel (0 /a, 1 /b, 2 /json), log time, payload size.
#[derive(Clone, Copy)]
struct Msg {
    channel: u16,
    log_time: u64,
    size: usize,
}

fn payload(m: &Msg) -> Vec<u8> {
    (0..m.size).map(|i| (i as u64 ^ m.log_time) as u8).collect()
}

fn write(options: WriteOptions, messages: &[Msg]) -> Bytes {
    let mut w = Writer::with_options(Cursor::new(Vec::new()), options).unwrap();
    let string = w.add_schema("std_msgs/msg/String", "ros2msg", STRING_DEF.as_bytes()).unwrap();
    let json = w.add_schema("Thing", "jsonschema", b"{}").unwrap();
    let a = w.add_channel(string, "/a", "cdr", &BTreeMap::new()).unwrap();
    let b = w.add_channel(string, "/b", "cdr", &BTreeMap::new()).unwrap();
    let j = w.add_channel(json, "/json", "json", &BTreeMap::new()).unwrap();
    let ids = [a, b, j];
    for (i, m) in messages.iter().enumerate() {
        let header = MessageHeader {
            channel_id: ids[m.channel as usize],
            sequence: i as u32 + 1,
            log_time: m.log_time,
            publish_time: m.log_time.saturating_sub(1),
        };
        w.write_to_known_channel(&header, &payload(m)).unwrap();
    }
    w.finish().unwrap();
    Bytes::from(w.into_inner().into_inner())
}

fn open(data: &Bytes) -> McapSource {
    McapSource::from_reader(Arc::new(data.clone()), SourceId::new("file:test"), McapLimits::default()).unwrap()
}

fn read_all(source: &McapSource, channels: &[usize], range: TimeRange) -> Vec<SourceRecord> {
    source.read(channels, range).unwrap().map(Result::unwrap).collect()
}

/// What a correct reader returns: the messages wanted, by log time, ties in file order.
fn expected(messages: &[Msg], channels: &[u16], range: TimeRange) -> Vec<(usize, i64, usize)> {
    let mut out: Vec<(usize, i64, usize)> = messages
        .iter()
        .filter(|m| (channels.is_empty() || channels.contains(&m.channel)) && range.contains(m.log_time as i64))
        .map(|m| (m.channel as usize, m.log_time as i64, m.size))
        .collect();
    out.sort_by_key(|&(_, t, _)| t);
    out
}

fn summary(records: &[SourceRecord]) -> Vec<(usize, i64, usize)> {
    records.iter().map(|r| (r.channel, r.log_time_ns, r.cdr.len())).collect()
}

/// Three channels, sizes from tiny to larger than a chunk, and log times that go back
/// now and then (so chunks overlap in time).
fn messages() -> Vec<Msg> {
    (0..400u64)
        .map(|i| {
            let back = if i % 37 == 5 { 2_000 } else { 0 };
            Msg { channel: (i % 3) as u16, log_time: 1_000_000 + i * 100 - back, size: [3, 40, 700, 9000][(i % 4) as usize] }
        })
        .collect()
}

fn layouts() -> Vec<(&'static str, WriteOptions)> {
    let chunked = |c| WriteOptions::new().compression(c).chunk_size(Some(16 * 1024));
    vec![
        ("uncompressed chunks", chunked(None)),
        ("zstd chunks", chunked(Some(Compression::Zstd))),
        ("lz4 chunks", chunked(Some(Compression::Lz4))),
        ("one chunk", WriteOptions::new().compression(Some(Compression::Zstd)).chunk_size(None)),
        ("no chunks", WriteOptions::new().use_chunks(false)),
        (
            "no summary",
            chunked(Some(Compression::Zstd))
                .emit_summary_records(false)
                .emit_statistics(false)
                .emit_chunk_indexes(false)
                .emit_summary_offsets(false),
        ),
        ("no summary, no chunks", WriteOptions::new().use_chunks(false).emit_summary_records(false).emit_statistics(false)),
    ]
}

#[test]
fn every_layout_reads_in_log_time_order() {
    let messages = messages();
    for (name, options) in layouts() {
        let data = write(options, &messages);
        let source = open(&data);
        let all = read_all(&source, &[], TimeRange::ALL);
        assert_eq!(summary(&all), expected(&messages, &[], TimeRange::ALL), "{name}");
        assert!(!source.damaged(), "{name}");
        let counts: Vec<_> = source.channels().iter().map(|c| c.message_count).collect();
        assert_eq!(counts, [Some(134), Some(133), Some(133)], "{name}");
        let first = messages.iter().map(|m| m.log_time).min().unwrap() as i64;
        let last = messages.iter().map(|m| m.log_time).max().unwrap() as i64;
        assert_eq!(source.time_range(), TimeRange::new(first, last + 1), "{name}");
        // Content, times and sequence numbers survive.
        let m = &all[10];
        let original = messages.iter().enumerate().find(|(_, o)| o.log_time as i64 == m.log_time_ns).unwrap();
        assert_eq!(&m.cdr[..], &payload(original.1)[..], "{name}");
        assert_eq!((m.publish_time_ns, m.sequence), (Some(m.log_time_ns - 1), Some(original.0 as u64 + 1)), "{name}");
    }
}

#[test]
fn reads_filter_by_channel_and_time_range() {
    let messages = messages();
    for (name, options) in layouts() {
        let source = open(&write(options, &messages));
        for (channels, range) in [
            (vec![1], TimeRange::ALL),
            (vec![0, 2], TimeRange::new(1_010_000, 1_020_050).unwrap()),
            (vec![], TimeRange::new(1_030_000, 1_030_001).unwrap()),
            (vec![], TimeRange::new(0, 10).unwrap()),
            (vec![1], TimeRange::new(1_039_900, i64::MAX).unwrap()),
        ] {
            let ids: Vec<u16> = channels.iter().map(|&c| c as u16).collect();
            assert_eq!(summary(&read_all(&source, &channels, range)), expected(&messages, &ids, range), "{name} {channels:?} {range:?}");
        }
        assert!(read_all(&source, &[99], TimeRange::ALL).is_empty(), "{name}: an unknown channel has no messages");
    }
}

#[test]
fn channels_carry_their_ros2msg_definitions() {
    let source = open(&write(WriteOptions::new(), &[Msg { channel: 0, log_time: 5, size: 8 }]));
    let channels = source.channels();
    assert_eq!(channels.iter().map(|c| c.topic.as_str()).collect::<Vec<_>>(), ["/a", "/b", "/json"]);
    let definition = channels[0].definition.as_ref().unwrap();
    assert_eq!(
        (definition.type_name.as_str(), definition.encoding, definition.text.as_str()),
        ("std_msgs/msg/String", DefinitionEncoding::Ros2Msg, STRING_DEF)
    );
    assert_eq!(channels[2].type_name, "Thing");
    assert_eq!(channels[2].definition, None, "JSON messages do not decode as CDR");
    assert_eq!(source.info().kind, SourceKind::File);
    assert!(source.info().can(SourceCapability::Seek) && source.info().can(SourceCapability::IndexedQuery));
    let empty = open(&write(WriteOptions::new(), &[]));
    assert_eq!(empty.time_range(), None);
    assert!(read_all(&empty, &[], TimeRange::ALL).is_empty());
}

#[test]
fn missing_publish_times_and_sequences_are_not_made_up() {
    let mut w = Writer::new(Cursor::new(Vec::new())).unwrap();
    let schema = w.add_schema("std_msgs/msg/String", "ros2msg", STRING_DEF.as_bytes()).unwrap();
    let channel = w.add_channel(schema, "/a", "cdr", &BTreeMap::new()).unwrap();
    w.write_to_known_channel(&MessageHeader { channel_id: channel, sequence: 0, log_time: 9, publish_time: 9 }, b"x").unwrap();
    w.finish().unwrap();
    let data = Bytes::from(w.into_inner().into_inner());
    let record = read_all(&open(&data), &[], TimeRange::ALL).remove(0);
    assert_eq!((record.log_time_ns, record.publish_time_ns, record.sequence), (9, None, None));
}

#[test]
fn a_file_cut_short_reads_up_to_the_cut() {
    let messages = messages();
    let original = expected(&messages, &[], TimeRange::ALL);
    for (name, options) in layouts() {
        let data = write(options, &messages);
        for cut in [data.len() / 4, data.len() / 2, data.len() * 3 / 4, data.len() - 1] {
            // No footer: the data section is scanned up to the cut (or the data end, if
            // the cut is in the summary).
            let source = open(&data.slice(..cut));
            assert!(source.scanned(), "{name} at {cut}");
            let some = summary(&read_all(&source, &[], TimeRange::ALL));
            assert!(some.len() <= original.len(), "{name} at {cut}");
            assert!(some.windows(2).all(|w| w[0].1 <= w[1].1), "{name} at {cut}: in log-time order");
            assert!(some.iter().all(|m| original.contains(m)), "{name} at {cut}: only messages of the file");
            if some.len() < original.len() {
                assert!(source.damaged(), "{name} at {cut}");
            }
        }
        // Cut in the middle of the messages: some are read, not all.
        if name == "uncompressed chunks" || name == "no chunks" {
            let some = read_all(&open(&data.slice(..data.len() / 2)), &[], TimeRange::ALL).len();
            assert!(some > 0 && some < original.len(), "{name}: {some} of {}", original.len());
        }
    }
}

#[test]
fn a_damaged_chunk_is_reported_and_ends_the_read() {
    let messages = messages();
    let data = write(WriteOptions::new().compression(None).chunk_size(Some(16 * 1024)).calculate_chunk_crcs(true), &messages);
    let source = open(&data);
    assert!(!source.scanned());
    // Flip a byte in the middle of the file: inside some chunk's messages.
    let mut bytes = data.to_vec();
    bytes[data.len() / 3] ^= 0xff;
    let damaged = Bytes::from(bytes);
    let source = open(&damaged);
    let results: Vec<_> = source.read(&[], TimeRange::ALL).unwrap().collect();
    let errors: Vec<&SourceError> = results.iter().filter_map(|r| r.as_ref().err()).collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(matches!(errors[0], SourceError::Corrupt { offset: Some(_) }), "{:?}", errors[0]);
    assert_eq!(errors[0].code(), ErrorCode::InvalidArgument);
    // Only that chunk is lost: messages before and after it are read.
    let read = results.iter().filter(|r| r.is_ok()).count();
    assert!(read < messages.len() && read > messages.len() / 2, "{read} of {}", messages.len());
    assert!(results.last().unwrap().is_ok(), "the read went on after the damaged chunk");
}

#[test]
fn files_that_are_not_mcap_or_too_large_are_refused() {
    let refuse = |data: Bytes, limits| McapSource::from_reader(Arc::new(data), SourceId::new("f"), limits).err().unwrap();
    assert_eq!(
        refuse(Bytes::from_static(b"PK\x03\x04 not an mcap"), McapLimits::default()),
        SourceError::Unsupported { feature: "not an MCAP file".into() }
    );
    assert_eq!(refuse(Bytes::new(), McapLimits::default()).code(), ErrorCode::Unimplemented);
    let data = write(WriteOptions::new().chunk_size(Some(64 * 1024)), &messages());
    let small = McapLimits { max_chunk_bytes: 1024, ..McapLimits::default() };
    assert_eq!(refuse(data.clone(), small).code(), ErrorCode::ResourceExhausted);
    // Overlapping chunks beyond what a read may hold at once.
    let overlapping: Vec<Msg> =
        (0..200u64).map(|i| Msg { channel: 0, log_time: if i % 2 == 0 { i } else { 1000 - i }, size: 500 }).collect();
    let data = write(WriteOptions::new().compression(None).chunk_size(Some(4096)), &overlapping);
    let limits = McapLimits { max_loaded_bytes: 16 * 1024, ..McapLimits::default() };
    let source = McapSource::from_reader(Arc::new(data), SourceId::new("f"), limits).unwrap();
    let refused = source.read(&[], TimeRange::ALL).unwrap().find_map(Result::err);
    assert!(matches!(refused, Some(SourceError::TooLarge { .. })), "{refused:?}");
    let missing = McapSource::open(Path::new("/nonexistent/x.mcap"), SourceId::new("f")).err().unwrap();
    assert_eq!(missing, SourceError::NotFound);
}

/// The P1-02 / P2-04 retention rule applied to chunks: large messages stay slices of their
/// decompressed chunk (not copied), small ones get their own buffer, so a cache keeping
/// small messages does not keep their chunks.
#[test]
fn large_messages_are_chunk_slices_small_ones_do_not_pin_the_chunk() {
    let big = 300 * 1024;
    let messages = [
        Msg { channel: 0, log_time: 10, size: big },
        Msg { channel: 1, log_time: 11, size: 1000 },
        Msg { channel: 0, log_time: 12, size: big },
        Msg { channel: 1, log_time: 13, size: 20 * 1024 },
    ];
    for compression in [None, Some(Compression::Zstd), Some(Compression::Lz4)] {
        // One chunk holds all four.
        let data = write(WriteOptions::new().compression(compression).chunk_size(Some(4 << 20)), &messages);
        let source = open(&data);
        assert_eq!(source.block_count(), 1);
        let records = read_all(&source, &[], TimeRange::ALL);
        let (a, small, b, medium) = (&records[0], &records[1], &records[2], &records[3]);
        // The two large ones are neighbours in one buffer: the small record between them
        // and their message headers separate them, nothing was copied.
        let a_end = a.cdr.as_ptr() as usize + a.cdr.len();
        let gap = 2 * (9 + 22) + small.cdr.len();
        assert_eq!(b.cdr.as_ptr() as usize, a_end + gap, "{compression:?}: large messages are slices of the chunk");
        assert!(!a.cdr.is_unique(), "{compression:?}: the chunk is shared");
        // The small ones were copied out: each has a buffer of its own, outside the chunk.
        for m in [small, medium] {
            assert!(m.cdr.is_unique(), "{compression:?}: {} bytes copied", m.cdr.len());
            let p = m.cdr.as_ptr() as usize;
            assert!(p + m.cdr.len() <= a.cdr.as_ptr() as usize || p >= b.cdr.as_ptr() as usize + b.cdr.len());
        }
        assert_eq!(&small.cdr[..], &payload(&messages[1])[..]);
        // Once the large ones are gone only the copies are left: nothing holds the chunk.
        let kept = (small.cdr.clone(), medium.cdr.clone());
        drop(records);
        assert!(kept.0.is_unique() && kept.1.is_unique());
    }
}

/// Damaged files (random bytes changed, cut anywhere) give errors or fewer messages,
/// never a panic.
#[test]
fn damaged_files_never_panic() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let messages: Vec<Msg> = messages().into_iter().take(60).collect();
    for (name, options) in layouts() {
        let data = write(options, &messages);
        for round in 0..300 {
            let mut bytes = data.to_vec();
            for _ in 0..1 + next() % 4 {
                let at = (next() % bytes.len() as u64) as usize;
                bytes[at] = next() as u8;
            }
            if round % 3 == 0 {
                bytes.truncate((next() % bytes.len() as u64) as usize);
            }
            let damaged = Bytes::from(bytes);
            let opened = McapSource::from_reader(Arc::new(damaged), SourceId::new("f"), McapLimits::default());
            if let Ok(source) = opened {
                let read = source.read(&[], TimeRange::ALL).unwrap().count();
                assert!(read <= 10 * messages.len(), "{name}");
            }
        }
    }
}

/// Review fix: a block of top-level messages never takes in other records, so a large
/// attachment between messages of an unchunked file is not read with them.
#[test]
fn blocks_outside_chunks_hold_messages_only() {
    let mut w = Writer::with_options(Cursor::new(Vec::new()), WriteOptions::new().use_chunks(false)).unwrap();
    let schema = w.add_schema("std_msgs/msg/String", "ros2msg", STRING_DEF.as_bytes()).unwrap();
    let channel = w.add_channel(schema, "/a", "cdr", &BTreeMap::new()).unwrap();
    let message = |w: &mut Writer<_>, t| {
        w.write_to_known_channel(&MessageHeader { channel_id: channel, sequence: 1, log_time: t, publish_time: t }, b"abc").unwrap()
    };
    message(&mut w, 1);
    let attachment = mcap::Attachment {
        log_time: 1,
        create_time: 1,
        name: "big".into(),
        media_type: "application/octet-stream".into(),
        data: std::borrow::Cow::Owned(vec![7; 3 << 20]),
    };
    w.attach(&attachment).unwrap();
    message(&mut w, 2);
    w.finish().unwrap();
    let data = Bytes::from(w.into_inner().into_inner());
    let limits = McapLimits { max_chunk_bytes: 1 << 20, ..McapLimits::default() };
    let source = McapSource::from_reader(Arc::new(data), SourceId::new("f"), limits).unwrap();
    assert!(source.scanned());
    let times: Vec<i64> = read_all(&source, &[], TimeRange::ALL).iter().map(|r| r.log_time_ns).collect();
    assert_eq!(times, [1, 2], "read within the 1 MiB limit, the 3 MiB attachment left out");
}

/// Review fix: a summary that does not read falls back to scanning the data section.
#[test]
fn a_damaged_summary_falls_back_to_a_scan() {
    let messages = messages();
    let data = write(WriteOptions::new().compression(Some(Compression::Zstd)).chunk_size(Some(16 * 1024)), &messages);
    let footer = data.len() - 37;
    let summary_start = u64::from_le_bytes(data[footer + 9..footer + 17].try_into().unwrap()) as usize;
    let mut bytes = data.to_vec();
    // The first summary record's length now runs past the file.
    bytes[summary_start + 1..summary_start + 9].copy_from_slice(&u64::MAX.to_le_bytes());
    let source = open(&Bytes::from(bytes));
    assert!(source.scanned() && source.damaged());
    assert_eq!(summary(&read_all(&source, &[], TimeRange::ALL)), expected(&messages, &[], TimeRange::ALL));
}
