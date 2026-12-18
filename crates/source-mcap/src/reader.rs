//! Reading messages in log-time order across blocks (spec §8.2: seek, time ranges).
//!
//! Blocks are visited by their first log time. A block is loaded once the earliest
//! message not yet returned could be in it, i.e. when its first log time is not after the
//! earliest message of the loaded blocks; so blocks whose spans overlap are loaded
//! together and merged, and blocks that follow each other (the usual case) are loaded
//! one at a time. Loaded blocks together stay within [`McapLimits::max_loaded_bytes`].
//!
//! Each message is a slice of its block (not copied one by one), passed through
//! `domain::cdr::retain`: a message that is a small part of its block is copied out, so
//! keeping it does not keep the whole block in memory.

use std::collections::{HashSet, VecDeque};

use bytes::Bytes;
use mcap::records::op;
use ros2studio_application::model::TimeRange;
use ros2studio_application::port::{SourceError, SourceRecord};
use ros2studio_domain::cdr::retain;

use crate::chunk::{self, records, ChunkError};
use crate::index::{message_header, Block, BlockKind, MESSAGE_HEADER};
use crate::io::read_bytes;
use crate::{corrupt, io_error, Inner};

/// Which messages a read returns.
struct Filter {
    /// MCAP channel IDs; `None`: all.
    channels: Option<HashSet<u16>>,
    /// Log time `[start, end)`.
    start: u64,
    end: u64,
}

impl Filter {
    fn wants(&self, channel: u16, log_time: u64) -> bool {
        self.start <= log_time && log_time < self.end && self.channels.as_ref().is_none_or(|c| c.contains(&channel))
    }

    fn may_be_in(&self, block: &Block) -> bool {
        let channels = match (&self.channels, &block.channels) {
            (Some(wanted), Some(present)) => present.iter().any(|c| wanted.contains(c)),
            _ => true,
        };
        channels && block.end >= self.start && block.start < self.end
    }
}

/// A message located in a loaded block.
#[derive(Clone, Copy)]
struct Entry {
    log_time: u64,
    publish_time: u64,
    sequence: u32,
    channel: usize,
    start: usize,
    end: usize,
}

struct Loaded {
    data: Bytes,
    /// In log-time order (stable: file order among equal times).
    entries: Vec<Entry>,
    next: usize,
    /// Load order, which breaks ties between blocks.
    order: u64,
    size: u64,
}

impl Loaded {
    fn head(&self) -> Option<&Entry> {
        self.entries.get(self.next)
    }
}

pub(crate) struct Reader<'a> {
    inner: &'a Inner,
    filter: Filter,
    pending: VecDeque<&'a Block>,
    loaded: Vec<Loaded>,
    loaded_bytes: u64,
    loads: u64,
}

/// `u64` MCAP times as `i64` nanoseconds (times after 2262 saturate).
fn signed(t: u64) -> i64 {
    i64::try_from(t).unwrap_or(i64::MAX)
}

impl<'a> Reader<'a> {
    pub(crate) fn new(inner: &'a Inner, channels: &[usize], range: TimeRange) -> Reader<'a> {
        let channels = (!channels.is_empty())
            .then(|| channels.iter().filter_map(|&i| inner.index.channels.get(i)).map(|c| c.id).collect::<HashSet<u16>>());
        let filter =
            Filter { channels, start: u64::try_from(range.start_ns()).unwrap_or(0), end: u64::try_from(range.end_ns()).unwrap_or(0) };
        let pending = inner.index.blocks.iter().filter(|b| filter.may_be_in(b)).collect();
        Reader { inner, filter, pending, loaded: Vec::new(), loaded_bytes: 0, loads: 0 }
    }

    /// The loaded block holding the earliest message, and that message's log time.
    fn earliest(&self) -> Option<(usize, u64)> {
        self.loaded.iter().enumerate().filter_map(|(i, l)| l.head().map(|e| (e.log_time, l.order, i))).min().map(|(t, _, i)| (i, t))
    }

    fn load(&mut self, block: &Block) -> Result<(), SourceError> {
        let size = block.loaded_size();
        let limits = &self.inner.limits;
        if block.length.max(size) > limits.max_chunk_bytes || size > limits.max_loaded_bytes {
            return Err(SourceError::TooLarge { what: format!("a block of {} bytes", block.length.max(size)) });
        }
        if !self.loaded.is_empty() && self.loaded_bytes + size > limits.max_loaded_bytes {
            return Err(SourceError::TooLarge { what: "chunks overlapping in time".into() });
        }
        let length = usize::try_from(block.length).map_err(|_| corrupt(block.offset))?;
        let raw = read_bytes(self.inner.reader.as_ref(), block.offset, length).map_err(io_error)?;
        let data = match &block.kind {
            BlockKind::Records => raw,
            BlockKind::Chunk { uncompressed_size } => chunk::load(raw, *uncompressed_size).map_err(|e| match e {
                ChunkError::Damaged => corrupt(block.offset),
                ChunkError::Unsupported(feature) => SourceError::Unsupported { feature },
            })?,
        };
        let mut entries = Vec::new();
        for record in records(&data) {
            let (opcode, body_at, body) = record.map_err(|()| corrupt(block.offset))?;
            if opcode != op::MESSAGE {
                continue;
            }
            let (channel, sequence, log_time, publish_time) = message_header(body).ok_or_else(|| corrupt(block.offset))?;
            if !self.filter.wants(channel, log_time) {
                continue;
            }
            // A message of a channel the index does not know is skipped: it cannot be
            // named.
            let Some(&channel) = self.inner.by_id.get(&channel) else { continue };
            let start = body_at + MESSAGE_HEADER;
            entries.push(Entry { log_time, publish_time, sequence, channel, start, end: body_at + body.len() });
        }
        entries.sort_by_key(|e| e.log_time);
        if !entries.is_empty() {
            self.loads += 1;
            self.loaded_bytes += size;
            self.loaded.push(Loaded { data, entries, next: 0, order: self.loads, size });
        }
        Ok(())
    }

    fn record(loaded: &Loaded, entry: &Entry) -> SourceRecord {
        let payload = loaded.data.slice(entry.start..entry.end);
        SourceRecord {
            channel: entry.channel,
            log_time_ns: signed(entry.log_time),
            // MCAP writers put the log time (or 0) there when they have no publish time,
            // and 0 when they number nothing: neither is reported (spec §8.3).
            publish_time_ns: (entry.publish_time != entry.log_time && entry.publish_time != 0).then(|| signed(entry.publish_time)),
            sequence: (entry.sequence != 0).then_some(u64::from(entry.sequence)),
            cdr: retain(payload, loaded.data.len()),
        }
    }
}

impl Iterator for Reader<'_> {
    type Item = Result<SourceRecord, SourceError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let earliest = self.earliest();
            if let Some(&block) = self.pending.front() {
                if earliest.is_none_or(|(_, t)| block.start <= t) {
                    self.pending.pop_front();
                    // A block that cannot be read only loses itself.
                    if let Err(e) = self.load(block) {
                        return Some(Err(e));
                    }
                    continue;
                }
            }
            let (i, _) = earliest?;
            let loaded = &mut self.loaded[i];
            let entry = loaded.entries[loaded.next];
            loaded.next += 1;
            let record = Reader::record(loaded, &entry);
            if loaded.head().is_none() {
                self.loaded_bytes -= loaded.size;
                self.loaded.swap_remove(i);
            }
            return Some(Ok(record));
        }
    }
}
