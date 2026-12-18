//! Opening and reading a large MCAP file (P4-01, spec §16.1 MCAP): open time, read
//! throughput and peak memory, with a cache-like consumer that keeps the last messages.
//! Also how long the one copy of `pread` takes next to the reading itself (should
//! uncompressed chunks be mapped instead? see the P4-01 record).
//!
//! ```text
//! cargo run --release -p ros2studio_source_mcap --example large_file -- [FILE] [--mb N] [--compression none|zstd|lz4] [--no-summary]
//! ```
//!
//! FILE is written first if it does not exist (default: `<temp>/ros2studio-large.mcap`,
//! 1024 MB, zstd): /chatter 200 B at 1 kHz, /scan 8 KB at 40 Hz, /image 900 KB at 30 Hz,
//! /points 1 MB at 10 Hz. Memory figures are Linux's VmRSS / VmHWM.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Read};
use std::path::PathBuf;
use std::time::Instant;

use mcap::records::MessageHeader;
use mcap::{Compression, WriteOptions, Writer};
use ros2studio_application::model::{SourceId, TimeRange};
use ros2studio_application::port::DataSource;
use ros2studio_source_mcap::McapSource;

fn status(field: &str) -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = text.lines().find(|l| l.starts_with(field)).unwrap_or("");
    line.split_whitespace().nth(1).and_then(|kb| kb.parse::<u64>().ok()).unwrap_or(0) / 1024
}

/// Resets VmHWM to the current RSS (Linux).
fn reset_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

fn write(path: &PathBuf, mb: u64, compression: Option<Compression>, summary: bool) {
    let started = Instant::now();
    let file = BufWriter::new(File::create(path).unwrap());
    let mut options = WriteOptions::new().compression(compression);
    if !summary {
        // What a recording that did not finish leaves: no summary, no indexes.
        options = options.emit_summary_records(false).emit_statistics(false).emit_chunk_indexes(false).emit_summary_offsets(false);
    }
    let mut w = Writer::with_options(file, options).unwrap();
    let mut topics = Vec::new();
    for (topic, size, hz) in [("/chatter", 200usize, 1000u64), ("/scan", 8_000, 40), ("/image", 900_000, 30), ("/points", 1_000_000, 10)] {
        let schema = w.add_schema("std_msgs/msg/UInt8MultiArray", "ros2msg", b"uint8[] data").unwrap();
        let channel = w.add_channel(schema, topic, "cdr", &BTreeMap::new()).unwrap();
        topics.push((channel, size, 1_000_000_000 / hz));
    }
    let target = mb << 20;
    let (mut written, mut t, mut sequence) = (0u64, 1_700_000_000_000_000_000u64, 0u32);
    let mut next: Vec<u64> = vec![t; topics.len()];
    let mut payload = vec![0u8; 1_000_000 + 8];
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    while written < target {
        let i = (0..topics.len()).min_by_key(|&i| next[i]).unwrap();
        let (channel, size, period) = topics[i];
        t = next[i];
        next[i] += period;
        sequence += 1;
        // Sensor-like data: noise in the low bits (compresses about 2:1).
        let data = &mut payload[..size];
        for chunk in data.chunks_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let noise = (state & 0x0f0f_0f0f_0f0f_0f0f).to_le_bytes();
            chunk.copy_from_slice(&noise[..chunk.len()]);
        }
        data[..4].copy_from_slice(&[0, 1, 0, 0]);
        w.write_to_known_channel(&MessageHeader { channel_id: channel, sequence, log_time: t, publish_time: t }, data).unwrap();
        written += size as u64;
    }
    w.finish().unwrap();
    println!(
        "wrote {} ({} MB of messages, {sequence} messages) in {:.1} s",
        path.display(),
        written >> 20,
        started.elapsed().as_secs_f64()
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut path, mut mb, mut compression, mut summary) = (None, 1024, Some(Compression::Zstd), true);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mb" => mb = args.next().and_then(|v| v.parse().ok()).expect("--mb N"),
            "--no-summary" => summary = false,
            "--compression" => {
                compression = match args.next().as_deref() {
                    Some("none") => None,
                    Some("zstd") => Some(Compression::Zstd),
                    Some("lz4") => Some(Compression::Lz4),
                    other => panic!("--compression none|zstd|lz4, not {other:?}"),
                }
            }
            other => path = Some(PathBuf::from(other)),
        }
    }
    let path = path.unwrap_or_else(|| std::env::temp_dir().join("ros2studio-large.mcap"));
    if !path.exists() {
        write(&path, mb, compression, summary);
    }
    let size = std::fs::metadata(&path).unwrap().len();
    println!("file: {} ({:.2} GB)", path.display(), size as f64 / 1e9);

    reset_peak();
    let base = status("VmRSS:");
    let started = Instant::now();
    let source = McapSource::open(&path, SourceId::new("file:large")).unwrap();
    println!(
        "open: {:.1} ms, {} blocks, scanned {}; RSS +{} MB (peak +{} MB)",
        started.elapsed().as_secs_f64() * 1e3,
        source.block_count(),
        source.scanned(),
        status("VmRSS:").saturating_sub(base),
        status("VmHWM:").saturating_sub(base)
    );
    for c in source.channels() {
        println!("  {} {} {:?}", c.topic, c.type_name, c.message_count);
    }

    // A cache-like consumer: the last 1000 small messages and the last 10 large ones.
    reset_peak();
    let started = Instant::now();
    let (mut small, mut large) = (VecDeque::new(), VecDeque::new());
    let (mut count, mut bytes, mut checksum) = (0u64, 0u64, 0u64);
    for record in source.read(&[], TimeRange::ALL).unwrap() {
        let record = record.unwrap();
        count += 1;
        bytes += record.cdr.len() as u64;
        checksum = checksum.wrapping_add(u64::from(record.cdr[record.cdr.len() / 2]));
        let (queue, keep) = if record.cdr.len() < 16 * 1024 { (&mut small, 1000) } else { (&mut large, 10) };
        queue.push_back(record.cdr);
        if queue.len() > keep {
            queue.pop_front();
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "read: {count} messages, {:.0} MB in {:.2} s ({:.0} MB/s, {:.0} k msg/s); RSS +{} MB (peak +{} MB) with {} + {} messages kept (checksum {checksum})",
        bytes as f64 / 1e6,
        elapsed,
        bytes as f64 / 1e6 / elapsed,
        count as f64 / 1e3 / elapsed,
        status("VmRSS:").saturating_sub(base),
        status("VmHWM:").saturating_sub(base),
        small.len(),
        large.len(),
    );
    let kept: usize = small.iter().chain(&large).map(|b| b.len()).sum();
    println!("kept: {:.1} MB of message bytes", kept as f64 / 1e6);
    drop((small, large));

    // The copy `pread` makes (page cache → buffer), in 1 MiB reads over the whole file.
    let started = Instant::now();
    let mut file = File::open(&path).unwrap();
    let mut buf = vec![0u8; 1 << 20];
    let mut sum = 0u64;
    loop {
        let n = file.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        sum = sum.wrapping_add(u64::from(buf[n / 2]));
    }
    let elapsed = started.elapsed().as_secs_f64();
    println!("pread of the whole file (warm cache): {:.2} s ({:.0} MB/s, sum {sum})", elapsed, size as f64 / 1e6 / elapsed);
}
