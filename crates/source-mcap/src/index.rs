//! What an MCAP file holds and where: channels with their schemas, and the blocks of
//! messages with their time spans (spec §8.2: located by index, memory bounded).
//!
//! The index comes from the summary section when the file has a usable one (chunk
//! indexes and statistics). Otherwise (a recording that did not finish, a file written
//! without chunks) the data section is scanned once at open, a window at a time: each
//! chunk becomes a block, and runs of messages outside chunks become blocks of about
//! [`RECORDS_BLOCK`] bytes of the file.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use mcap::records::{op, Record};
use ros2studio_application::port::{ChannelInfo, DefinitionEncoding, SourceError, TypeDefinition};

use crate::chunk::{decompress, records, Compression};
use crate::io::{ReadAt, Sequential};
use crate::{corrupt, io_error, McapLimits};

pub(crate) const MAGIC: &[u8; 8] = mcap::MAGIC.first_chunk().expect("8 bytes");

/// Opcode and length before every record's body.
pub(crate) const RECORD_HEADER: u64 = 9;

/// Footer record (opcode, length, body of 20 bytes) and the closing magic.
const FOOTER_LEN: u64 = RECORD_HEADER + 20 + 8;

/// Messages outside chunks are read in blocks of about this many file bytes.
pub(crate) const RECORDS_BLOCK: u64 = 1 << 20;

/// Message record header: channel (2), sequence (4), log time (8), publish time (8).
pub(crate) const MESSAGE_HEADER: usize = 22;

pub(crate) struct Index {
    /// In order of their MCAP ID; [`ChannelInfo`] indexes refer to this order.
    pub(crate) channels: Vec<Channel>,
    /// In the order they are read: by first log time, then by position in the file.
    pub(crate) blocks: Vec<Block>,
    /// First and last log time (inclusive), if there are messages.
    pub(crate) span: Option<(u64, u64)>,
    /// Built by scanning the data section (no usable summary).
    pub(crate) scanned: bool,
    /// The scan stopped early (the file ends inside a record), skipped damaged chunks or
    /// messages too large to read, or the summary did not read.
    pub(crate) damaged: bool,
}

pub(crate) struct Channel {
    pub(crate) id: u16,
    pub(crate) info: ChannelInfo,
}

#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub(crate) kind: BlockKind,
    /// File range read for the block: a chunk record, or top-level records.
    pub(crate) offset: u64,
    pub(crate) length: u64,
    /// Log time span of its messages (inclusive).
    pub(crate) start: u64,
    pub(crate) end: u64,
    /// The channels with messages in it; `None`: not known (all may be).
    pub(crate) channels: Option<BTreeSet<u16>>,
}

#[derive(Clone, Debug)]
pub(crate) enum BlockKind {
    /// Its records take this many bytes once decompressed.
    Chunk { uncompressed_size: u64 },
    /// Records outside chunks, read as they are in the file.
    Records,
}

impl Block {
    /// Bytes the block holds in memory once loaded.
    pub(crate) fn loaded_size(&self) -> u64 {
        match &self.kind {
            BlockKind::Chunk { uncompressed_size } => *uncompressed_size,
            BlockKind::Records => self.length,
        }
    }
}

struct SchemaEntry {
    name: String,
    encoding: String,
    data: Vec<u8>,
}

/// Schemas, channels and counts gathered from the summary or a scan.
#[derive(Default)]
struct Catalog {
    schemas: BTreeMap<u16, SchemaEntry>,
    channels: BTreeMap<u16, mcap::records::Channel>,
    /// `None`: not known.
    counts: Option<BTreeMap<u16, u64>>,
}

impl Catalog {
    fn add(&mut self, record: Record<'_>) {
        match record {
            Record::Schema { header, data } => {
                self.schemas.entry(header.id).or_insert(SchemaEntry {
                    name: header.name,
                    encoding: header.encoding,
                    data: data.into_owned(),
                });
            }
            Record::Channel(channel) => {
                self.channels.entry(channel.id).or_insert(channel);
            }
            _ => {}
        }
    }

    fn channels(&self) -> Vec<Channel> {
        self.channels
            .values()
            .map(|c| {
                let schema = self.schemas.get(&c.schema_id).filter(|_| c.schema_id != 0);
                let encoding = schema.and_then(|s| match s.encoding.as_str() {
                    "ros2msg" => Some(DefinitionEncoding::Ros2Msg),
                    "ros2idl" => Some(DefinitionEncoding::Ros2Idl),
                    _ => None,
                });
                // Only CDR messages decode; others are listed with their size only.
                let definition =
                    schema.zip(encoding).filter(|(s, _)| c.message_encoding == "cdr" && !s.data.is_empty()).and_then(|(s, encoding)| {
                        let text = String::from_utf8(s.data.clone()).ok()?;
                        Some(TypeDefinition { type_name: s.name.clone(), encoding, text })
                    });
                let message_count = self.counts.as_ref().map(|counts| counts.get(&c.id).copied().unwrap_or(0));
                Channel {
                    id: c.id,
                    info: ChannelInfo {
                        topic: c.topic.clone(),
                        type_name: schema.map(|s| s.name.clone()).unwrap_or_default(),
                        definition,
                        message_count,
                    },
                }
            })
            .collect()
    }
}

/// Reads the index of the file behind `reader`.
pub(crate) fn read(reader: &dyn ReadAt, limits: &McapLimits) -> Result<Index, SourceError> {
    let size = reader.size();
    let mut magic = [0; 8];
    if size < 8 || reader.read_exact_at(&mut magic, 0).is_err() || &magic != MAGIC {
        return Err(SourceError::Unsupported { feature: "not an MCAP file".into() });
    }
    let footer = footer(reader)?;
    let mut summary_damaged = false;
    if let Some(summary_start) = footer.filter(|&s| s != 0) {
        match from_summary(reader, summary_start, limits) {
            Ok(Some(index)) => return Ok(index),
            Ok(None) => {}
            // A summary that does not read (cut, damaged, too large) does not make the
            // data section unreadable: it is scanned like a file without summary.
            Err(_) => summary_damaged = true,
        }
    }
    // No usable summary: scan up to the summary or the footer, or to the end.
    let end = match footer {
        Some(0) => size - FOOTER_LEN,
        Some(summary_start) => summary_start,
        None => size,
    };
    let mut catalog = Catalog::default();
    if let Some(summary_start) = footer.filter(|&s| s != 0) {
        // Schemas and channels from the summary still count (they may not be repeated
        // in the data section).
        let _ = summary(reader, summary_start, limits, &mut catalog, &mut Vec::new(), &mut None);
    }
    let mut index = scan(reader, end, limits, catalog)?;
    index.damaged |= summary_damaged;
    Ok(index)
}

/// `summary_start` from the footer, if the file ends with one (0: no summary).
fn footer(reader: &dyn ReadAt) -> Result<Option<u64>, SourceError> {
    let size = reader.size();
    if size < 8 + FOOTER_LEN {
        return Ok(None);
    }
    let mut buf = [0; FOOTER_LEN as usize];
    reader.read_exact_at(&mut buf, size - FOOTER_LEN).map_err(io_error)?;
    if &buf[29..] != MAGIC || buf[0] != op::FOOTER || u64::from_le_bytes(buf[1..9].try_into().expect("8 bytes")) != 20 {
        return Ok(None);
    }
    let summary_start = u64::from_le_bytes(buf[9..17].try_into().expect("8 bytes"));
    if summary_start >= size - FOOTER_LEN || (summary_start != 0 && summary_start < 8) {
        return Ok(None);
    }
    Ok(Some(summary_start))
}

/// Reads the summary section's records into `catalog`, `chunks` and `stats`.
fn summary(
    reader: &dyn ReadAt,
    summary_start: u64,
    limits: &McapLimits,
    catalog: &mut Catalog,
    chunks: &mut Vec<mcap::records::ChunkIndex>,
    stats: &mut Option<mcap::records::Statistics>,
) -> Result<(), SourceError> {
    let end = reader.size() - FOOTER_LEN;
    if end - summary_start > limits.max_summary_bytes {
        return Err(SourceError::TooLarge { what: "the file's summary".into() });
    }
    let mut seq = Sequential::new(reader);
    let mut at = summary_start;
    while at + RECORD_HEADER <= end {
        let (opcode, len) = record_header(&mut seq, at)?;
        let body_at = at + RECORD_HEADER;
        if len > end - body_at {
            return Err(corrupt(at));
        }
        if matches!(opcode, op::SCHEMA | op::CHANNEL | op::CHUNK_INDEX | op::STATISTICS) {
            let body = seq.get(body_at, len as usize).map_err(io_error)?;
            match mcap::parse_record(opcode, body).map_err(|_| corrupt(at))? {
                Record::ChunkIndex(chunk) => chunks.push(chunk),
                Record::Statistics(s) => *stats = Some(s),
                other => catalog.add(other),
            }
        }
        at = body_at + len;
    }
    Ok(())
}

/// The index from the summary, if it describes every message: `None` when the data
/// section has to be scanned (messages outside chunks, chunk indexes missing).
fn from_summary(reader: &dyn ReadAt, summary_start: u64, limits: &McapLimits) -> Result<Option<Index>, SourceError> {
    let (mut catalog, mut chunks, mut stats) = (Catalog::default(), Vec::new(), None);
    summary(reader, summary_start, limits, &mut catalog, &mut chunks, &mut stats)?;
    let complete = match &stats {
        Some(s) => chunks.len() == s.chunk_count as usize && (s.chunk_count > 0 || s.message_count == 0),
        None => !chunks.is_empty(),
    };
    if !complete {
        return Ok(None);
    }
    let mut blocks = Vec::with_capacity(chunks.len());
    for chunk in &chunks {
        let offset = chunk.chunk_start_offset;
        if offset < MAGIC.len() as u64 || offset.checked_add(chunk.chunk_length).is_none_or(|end| end > summary_start) {
            return Err(corrupt(offset));
        }
        if chunk.chunk_length.max(chunk.uncompressed_size) > limits.max_chunk_bytes {
            return Err(SourceError::TooLarge { what: format!("a chunk of {} bytes", chunk.uncompressed_size) });
        }
        blocks.push(Block {
            kind: BlockKind::Chunk { uncompressed_size: chunk.uncompressed_size },
            offset,
            length: chunk.chunk_length,
            start: chunk.message_start_time,
            end: chunk.message_end_time,
            channels: (!chunk.message_index_offsets.is_empty()).then(|| chunk.message_index_offsets.keys().copied().collect()),
        });
    }
    sort(&mut blocks);
    // Some writers leave the per-channel counts out: then they are not known (not 0).
    catalog.counts =
        stats.as_ref().filter(|s| s.message_count == 0 || !s.channel_message_counts.is_empty()).map(|s| s.channel_message_counts.clone());
    let span = match &stats {
        Some(s) if s.message_count > 0 => Some((s.message_start_time, s.message_end_time)),
        Some(_) => None,
        None => span_of(&blocks),
    };
    Ok(Some(Index { channels: catalog.channels(), blocks, span, scanned: false, damaged: false }))
}

fn sort(blocks: &mut [Block]) {
    blocks.sort_by_key(|b| (b.start, b.offset));
}

fn span_of(blocks: &[Block]) -> Option<(u64, u64)> {
    let start = blocks.iter().map(|b| b.start).min()?;
    Some((start, blocks.iter().map(|b| b.end).max()?))
}

fn record_header(seq: &mut Sequential<'_>, at: u64) -> Result<(u8, u64), SourceError> {
    let header = seq.get(at, RECORD_HEADER as usize).map_err(io_error)?;
    Ok((header[0], u64::from_le_bytes(header[1..9].try_into().expect("8 bytes"))))
}

/// Times and channel of a message record's body, if it is long enough.
pub(crate) fn message_header(body: &[u8]) -> Option<(u16, u32, u64, u64)> {
    let h = body.get(..MESSAGE_HEADER)?;
    Some((
        u16::from_le_bytes([h[0], h[1]]),
        u32::from_le_bytes(h[2..6].try_into().ok()?),
        u64::from_le_bytes(h[6..14].try_into().ok()?),
        u64::from_le_bytes(h[14..22].try_into().ok()?),
    ))
}

/// A block of top-level message records being gathered by the scan.
struct Run {
    offset: u64,
    end_offset: u64,
    start: u64,
    end: u64,
    channels: BTreeSet<u16>,
}

impl Run {
    fn block(self) -> Block {
        Block {
            kind: BlockKind::Records,
            offset: self.offset,
            length: self.end_offset - self.offset,
            start: self.start,
            end: self.end,
            channels: Some(self.channels),
        }
    }
}

/// Builds the index by reading the data section `[8, end)` record by record.
fn scan(reader: &dyn ReadAt, end: u64, limits: &McapLimits, mut catalog: Catalog) -> Result<Index, SourceError> {
    let mut seq = Sequential::new(reader);
    let mut counts = BTreeMap::<u16, u64>::new();
    let mut blocks = Vec::new();
    let mut run: Option<Run> = None;
    let mut damaged = false;
    let mut at = MAGIC.len() as u64;
    while at < end {
        let Some(len) = (at + RECORD_HEADER <= end).then(|| record_header(&mut seq, at)).transpose()? else {
            damaged = true;
            break;
        };
        let (opcode, len) = len;
        let body_at = at + RECORD_HEADER;
        if len > end - body_at {
            // The file ends inside this record: what came before is still readable.
            damaged = true;
            break;
        }
        let next = body_at + len;
        match opcode {
            op::MESSAGE => {
                let body = seq.get(body_at, (len as usize).min(MESSAGE_HEADER)).map_err(io_error)?;
                match message_header(body) {
                    // A message too large to be read on its own is skipped.
                    Some(_) if len + RECORD_HEADER > limits.max_chunk_bytes => {
                        blocks.extend(run.take().map(Run::block));
                        damaged = true;
                    }
                    Some((channel, _, log_time, _)) => {
                        *counts.entry(channel).or_default() += 1;
                        // A block is at most RECORDS_BLOCK, or one message.
                        if run.as_ref().is_some_and(|r| next - r.offset > RECORDS_BLOCK) {
                            blocks.extend(run.take().map(Run::block));
                        }
                        let r = run.get_or_insert_with(|| Run {
                            offset: at,
                            end_offset: at,
                            start: log_time,
                            end: log_time,
                            channels: BTreeSet::new(),
                        });
                        r.end_offset = next;
                        r.start = r.start.min(log_time);
                        r.end = r.end.max(log_time);
                        r.channels.insert(channel);
                        if r.end_offset - r.offset >= RECORDS_BLOCK {
                            blocks.extend(run.take().map(Run::block));
                        }
                    }
                    None => damaged = true,
                }
            }
            // A block holds messages only: other records (attachments, metadata) may be
            // large, and are not read with them.
            _ => blocks.extend(run.take().map(Run::block)),
        }
        match opcode {
            op::SCHEMA | op::CHANNEL => {
                if len > limits.max_summary_bytes {
                    return Err(SourceError::TooLarge { what: "a schema".into() });
                }
                let body = seq.get(body_at, len as usize).map_err(io_error)?;
                match mcap::parse_record(opcode, body) {
                    Ok(record) => catalog.add(record),
                    Err(_) => damaged = true,
                }
            }
            op::CHUNK => {
                if len > limits.max_chunk_bytes {
                    return Err(SourceError::TooLarge { what: format!("a chunk of {len} bytes") });
                }
                let body = seq.get(body_at, len as usize).map_err(io_error)?;
                match scan_chunk(body, at, limits, &mut catalog, &mut counts) {
                    Some(block) => blocks.extend(block),
                    None => damaged = true,
                }
            }
            op::DATA_END | op::FOOTER => break,
            _ => {}
        }
        at = next;
    }
    blocks.extend(run.take().map(Run::block));
    sort(&mut blocks);
    catalog.counts = Some(counts);
    let span = span_of(&blocks);
    Ok(Index { channels: catalog.channels(), blocks, span, scanned: true, damaged })
}

/// The chunk record at `at` found by the scan: its schemas and channels go into
/// `catalog`, its messages are counted. `None` if it is damaged; `Some(None)` if it holds
/// no message.
fn scan_chunk(body: &[u8], at: u64, limits: &McapLimits, catalog: &mut Catalog, counts: &mut BTreeMap<u16, u64>) -> Option<Option<Block>> {
    let Ok(Record::Chunk { header, data }) = mcap::parse_record(op::CHUNK, body) else { return None };
    if header.uncompressed_size > limits.max_chunk_bytes {
        return None;
    }
    let compression = Compression::of(&header.compression);
    let content = decompress(&compression, Bytes::copy_from_slice(&data), header.uncompressed_size, header.uncompressed_crc).ok()?;
    let (mut start, mut end, mut channels) = (u64::MAX, 0, BTreeSet::new());
    // Taken into `catalog` and `counts` only once the whole chunk reads.
    let (mut found, mut counted) = (Catalog::default(), BTreeMap::<u16, u64>::new());
    for record in records(&content) {
        let (opcode, _, body) = record.ok()?;
        match opcode {
            op::MESSAGE => {
                let (channel, _, log_time, _) = message_header(body)?;
                *counted.entry(channel).or_default() += 1;
                start = start.min(log_time);
                end = end.max(log_time);
                channels.insert(channel);
            }
            op::SCHEMA | op::CHANNEL => found.add(mcap::parse_record(opcode, body).ok()?),
            _ => {}
        }
    }
    for (id, schema) in found.schemas {
        catalog.schemas.entry(id).or_insert(schema);
    }
    for (id, channel) in found.channels {
        catalog.channels.entry(id).or_insert(channel);
    }
    for (channel, n) in counted {
        *counts.entry(channel).or_default() += n;
    }
    if channels.is_empty() {
        return Some(None);
    }
    Some(Some(Block {
        kind: BlockKind::Chunk { uncompressed_size: header.uncompressed_size },
        offset: at,
        length: RECORD_HEADER + body.len() as u64,
        start,
        end,
        channels: Some(channels),
    }))
}
