//! `DataSource` and `RecordSink` implementation for MCAP files (spec §8.2, §8.6).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. MCAP library types stay private to this crate.
//!
//! [`McapSource`] reads a file through its index (the summary's chunk indexes, or one scan
//! of the data section when there is no usable summary) and returns the messages of a
//! time range and of some channels in log-time order. Memory is bounded whatever the file
//! size: the index (a few dozen bytes per chunk and per channel) and the chunks a read
//! has loaded at once ([`McapLimits`]). Messages are slices of their decompressed chunk;
//! small ones are copied out (`domain::cdr::retain`) so that a cache holding them does
//! not hold the chunk.
//!
//! The `mcap` crate parses the records; I/O and chunk handling are this crate's, so that
//! a chunk is read into one `Bytes` that its messages share (the crate's own readers
//! decompress into a reused buffer and lend messages out of it).

mod chunk;
mod index;
mod io;
mod reader;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use ros2studio_application::model::{DataSourceInfo, SourceId, TimeRange};
use ros2studio_application::port::{ChannelInfo, DataSource, SourceError, SourceRecord};

pub use io::{LocalFile, ReadAt};

/// Bounds of what reading one file holds in memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct McapLimits {
    /// A chunk's size, compressed or not; larger ones are refused.
    pub max_chunk_bytes: u64,
    /// Chunks one read holds at once (chunks whose time spans overlap are merged).
    pub max_loaded_bytes: u64,
    /// The summary section, and a schema outside it.
    pub max_summary_bytes: u64,
}

impl Default for McapLimits {
    fn default() -> McapLimits {
        McapLimits { max_chunk_bytes: 256 << 20, max_loaded_bytes: 1 << 30, max_summary_bytes: 256 << 20 }
    }
}

/// An MCAP file as a [`DataSource`] (spec §8.2 File Source).
pub struct McapSource {
    inner: Inner,
    info: DataSourceInfo,
    channels: Vec<ChannelInfo>,
}

pub(crate) struct Inner {
    pub(crate) reader: Arc<dyn ReadAt>,
    pub(crate) index: index::Index,
    /// MCAP channel ID → index in `channels`.
    pub(crate) by_id: HashMap<u16, usize>,
    pub(crate) limits: McapLimits,
}

impl McapSource {
    /// Opens the file at `path` as the source `id`.
    pub fn open(path: &Path, id: SourceId) -> Result<McapSource, SourceError> {
        let file = LocalFile::open(path).map_err(io_error)?;
        McapSource::from_reader(Arc::new(file), id, McapLimits::default())
    }

    /// Opens the MCAP data `reader` gives.
    pub fn from_reader(reader: Arc<dyn ReadAt>, id: SourceId, limits: McapLimits) -> Result<McapSource, SourceError> {
        let index = index::read(reader.as_ref(), &limits)?;
        let channels: Vec<ChannelInfo> = index.channels.iter().map(|c| c.info.clone()).collect();
        let by_id = index.channels.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        Ok(McapSource { inner: Inner { reader, index, by_id, limits }, info: DataSourceInfo::file(id), channels })
    }

    /// The file has no usable summary: it was indexed by reading it through at open
    /// (a recording that did not finish, or written without chunks).
    pub fn scanned(&self) -> bool {
        self.inner.index.scanned
    }

    /// Reading it through found damage (it ends inside a record, a chunk does not
    /// decompress): the messages before or around it are still read.
    pub fn damaged(&self) -> bool {
        self.inner.index.damaged
    }

    /// Blocks of messages the index knows (chunks, or runs of messages outside chunks).
    pub fn block_count(&self) -> usize {
        self.inner.index.blocks.len()
    }
}

impl DataSource for McapSource {
    fn info(&self) -> &DataSourceInfo {
        &self.info
    }

    fn channels(&self) -> &[ChannelInfo] {
        &self.channels
    }

    fn time_range(&self) -> Option<TimeRange> {
        let (start, end) = self.inner.index.span?;
        let signed = |t: u64| i64::try_from(t).unwrap_or(i64::MAX);
        TimeRange::new(signed(start), signed(end).saturating_add(1))
    }

    fn read(
        &self,
        channels: &[usize],
        range: TimeRange,
    ) -> Result<Box<dyn Iterator<Item = Result<SourceRecord, SourceError>> + Send + '_>, SourceError> {
        Ok(Box::new(reader::Reader::new(&self.inner, channels, range)))
    }
}

pub(crate) fn io_error(e: std::io::Error) -> SourceError {
    match e.kind() {
        std::io::ErrorKind::NotFound => SourceError::NotFound,
        // The file is shorter than its records say (it was cut, or changed since opened).
        std::io::ErrorKind::UnexpectedEof => SourceError::Corrupt { offset: None },
        kind => SourceError::Io { kind },
    }
}

pub(crate) fn corrupt(offset: u64) -> SourceError {
    SourceError::Corrupt { offset: Some(offset) }
}

#[cfg(test)]
mod tests;
