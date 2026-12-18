//! `DataSource` implementation for rosbag2 (MCAP storage MUST, sqlite3 MAY; spec §8.2).
//!
//! Port implementation crate (spec §4.2, §7.3): depends only on the Port traits in
//! `application` and on `domain`. Storage library types stay private to this crate.
//!
//! A bag is a directory: `metadata.yaml` (topics, message counts, storage, compression,
//! the files in order) and one or more storage files (split by size or duration). A
//! [`Rosbag2Source`] lists the bag's topics and reads its files as one, merged in log-time
//! order; it opens only the files a read reaches, one after the other when they follow
//! each other in time.
//!
//! - MCAP storage files are opened through a [`StorageOpener`] the app passes in (the
//!   `source-mcap` reader: Port crates do not depend on each other, spec §4.2).
//! - sqlite3 storage files (`.db3`) are read here ([`sqlite`]).
//! - Messages compressed one by one (`compression_mode: MESSAGE`, zstd) are decompressed
//!   when read; files compressed whole (`FILE`) are not supported.
//! - A bag without `metadata.yaml` (a recording that did not finish) is read from the
//!   storage files found in the directory; a lone `.db3` file is a bag too.

mod metadata;
mod sqlite;

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use bytes::Bytes;
use ros2studio_application::model::{DataSourceInfo, SourceId, TimeRange};
use ros2studio_application::port::{ChannelInfo, DataSource, SourceError, SourceRecord};

/// Opens an MCAP storage file of a bag (the app passes the `source-mcap` reader).
pub type StorageOpener<'a> = &'a dyn Fn(&Path) -> Result<Box<dyn DataSource>, SourceError>;

/// A message compressed on its own larger than this once decompressed is refused.
pub const MAX_MESSAGE_BYTES: u64 = 1 << 30;

/// Whether `path` is a rosbag2 bag: a directory (with `metadata.yaml` or storage files),
/// its `metadata.yaml`, or a `.db3` file. A lone `.mcap` file is an MCAP file, not a bag.
pub fn is_bag(path: &Path) -> bool {
    path.is_dir() || path.file_name().is_some_and(|n| n == "metadata.yaml") || path.extension().is_some_and(|e| e == "db3")
}

/// A rosbag2 bag as a [`DataSource`] (spec §8.2 File Source).
pub struct Rosbag2Source {
    info: DataSourceInfo,
    channels: Vec<ChannelInfo>,
    files: Vec<StorageFile>,
    compressed_messages: bool,
    storage: String,
}

struct StorageFile {
    source: Box<dyn DataSource>,
    /// The file's channel index → the bag's.
    channels: Vec<Option<usize>>,
    span: Option<TimeRange>,
}

fn io_error(e: std::io::Error) -> SourceError {
    match e.kind() {
        std::io::ErrorKind::NotFound => SourceError::NotFound,
        kind => SourceError::Io { kind },
    }
}

/// A path from `metadata.yaml`, inside the bag's directory. Up to metadata version 3
/// (Foxy) the paths start with the bag directory's name and are relative to its parent.
fn file_in(dir: &Path, relative: &str, version: u32) -> Result<PathBuf, SourceError> {
    let path = Path::new(relative);
    // Metadata is not trusted to point outside the bag.
    if path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(SourceError::Corrupt { offset: None });
    }
    let inside = dir.join(path);
    if version < 4 && !inside.exists() {
        if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) {
            if path.starts_with(name) {
                return Ok(parent.join(path));
            }
        }
    }
    Ok(inside)
}

/// Storage files in `dir` when there is no `metadata.yaml`, in split order (`name_0`,
/// `name_1`, ..., `name_10`).
fn storage_files(dir: &Path) -> Result<Vec<PathBuf>, SourceError> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(io_error)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "mcap" || e == "db3"))
        .collect();
    let split = |p: &PathBuf| -> (u64, String) {
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        let index = stem.rsplit_once('_').and_then(|(_, n)| n.parse().ok()).unwrap_or(0);
        (index, stem.to_owned())
    };
    files.sort_by_key(split);
    Ok(files)
}

impl Rosbag2Source {
    /// Opens the bag at `path` (see [`is_bag`]) as the source `id`.
    pub fn open(path: &Path, id: SourceId, open_mcap: StorageOpener<'_>) -> Result<Rosbag2Source, SourceError> {
        let db3 = path.is_file() && path.extension().is_some_and(|e| e == "db3");
        let dir = if path.is_dir() { path } else { path.parent().unwrap_or(Path::new(".")) };
        let meta_path = dir.join("metadata.yaml");
        let meta = if meta_path.is_file() {
            let file = std::fs::File::open(&meta_path).map_err(io_error)?;
            let mut text = String::new();
            let read = file.take(metadata::MAX_METADATA_BYTES).read_to_string(&mut text);
            match read.ok().and_then(|_| metadata::parse(&text)) {
                Some(meta) => Some(meta),
                // A .db3 still opens on its own next to metadata that does not read.
                None if db3 => None,
                None => return Err(SourceError::Corrupt { offset: None }),
            }
        } else {
            None
        };
        // A .db3 the metadata next to it lists opens as that bag (its compression, counts);
        // otherwise on its own.
        let listed = |m: &metadata::BagInfo| m.relative_file_paths.iter().any(|p| Path::new(p).file_name() == path.file_name());
        let lone_db3 = db3 && !meta.as_ref().is_some_and(listed);
        let meta = if lone_db3 { None } else { meta };
        let mut compressed_messages = false;
        if let Some(meta) = &meta {
            match (meta.compression_mode.as_str(), meta.compression_format.as_str()) {
                ("" | "NONE", _) => {}
                ("MESSAGE", "zstd") => compressed_messages = true,
                ("FILE", _) => {
                    return Err(SourceError::Unsupported { feature: "rosbag2 files compressed whole (compression mode FILE)".into() })
                }
                (mode, format) => {
                    return Err(SourceError::Unsupported { feature: format!("rosbag2 compression `{format}` ({mode})") });
                }
            }
        }
        let paths = match &meta {
            _ if lone_db3 => vec![path.to_owned()],
            Some(meta) if !meta.relative_file_paths.is_empty() => {
                meta.relative_file_paths.iter().map(|p| file_in(dir, p, meta.version)).collect::<Result<Vec<_>, _>>()?
            }
            _ => storage_files(dir)?,
        };
        if paths.is_empty() {
            return Err(SourceError::NotFound);
        }
        let mut files = Vec::with_capacity(paths.len());
        for path in &paths {
            let source: Box<dyn DataSource> = match path.extension().and_then(|e| e.to_str()) {
                Some("mcap") => open_mcap(path)?,
                Some("db3") => Box::new(sqlite::Sqlite3Storage::open(path, id.clone())?),
                _ => return Err(SourceError::Unsupported { feature: format!("rosbag2 storage file `{}`", path.display()) }),
            };
            files.push(source);
        }
        let storage = meta
            .as_ref()
            .map(|m| m.storage_identifier.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| if paths[0].extension().is_some_and(|e| e == "db3") { "sqlite3" } else { "mcap" }.to_owned());
        // The bag's topics: those of metadata.yaml (with its counts), then any only the
        // files know; definitions come from the files.
        let mut channels: Vec<ChannelInfo> = meta
            .iter()
            .flat_map(|m| &m.topics_with_message_count)
            .map(|t| ChannelInfo {
                topic: t.topic_metadata.name.clone(),
                type_name: t.topic_metadata.type_name.clone(),
                definition: None,
                message_count: Some(t.message_count),
            })
            .collect();
        channels.sort_by(|a, b| a.topic.cmp(&b.topic));
        let counted = meta.is_some();
        let files = files
            .into_iter()
            .map(|source| {
                let map = source
                    .channels()
                    .iter()
                    .map(|c| {
                        let at = channels.iter().position(|b| b.topic == c.topic && b.type_name == c.type_name);
                        let at = at.unwrap_or_else(|| {
                            channels.push(ChannelInfo { definition: None, message_count: (!counted).then_some(0), ..c.clone() });
                            channels.len() - 1
                        });
                        let bag = &mut channels[at];
                        if bag.definition.is_none() {
                            bag.definition = c.definition.clone();
                        }
                        if !counted {
                            bag.message_count = bag.message_count.zip(c.message_count).map(|(a, b)| a + b);
                        }
                        Some(at)
                    })
                    .collect();
                StorageFile { span: source.time_range(), channels: map, source }
            })
            .collect();
        // Only CDR decodes (rosbag2 can record other serialization formats).
        for t in meta.iter().flat_map(|m| &m.topics_with_message_count) {
            if !matches!(t.topic_metadata.serialization_format.as_str(), "" | "cdr") {
                if let Some(c) = channels.iter_mut().find(|c| c.topic == t.topic_metadata.name && c.type_name == t.topic_metadata.type_name)
                {
                    c.definition = None;
                }
            }
        }
        Ok(Rosbag2Source { info: DataSourceInfo::file(id), channels, files, compressed_messages, storage })
    }

    /// `mcap` or `sqlite3`.
    pub fn storage(&self) -> &str {
        &self.storage
    }

    /// Storage files of the bag.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
}

impl DataSource for Rosbag2Source {
    fn info(&self) -> &DataSourceInfo {
        &self.info
    }

    fn channels(&self) -> &[ChannelInfo] {
        &self.channels
    }

    fn time_range(&self) -> Option<TimeRange> {
        let spans = self.files.iter().filter_map(|f| f.span);
        let start = spans.clone().map(|s| s.start_ns()).min()?;
        TimeRange::new(start, spans.map(|s| s.end_ns()).max()?)
    }

    fn read(
        &self,
        channels: &[usize],
        range: TimeRange,
    ) -> Result<Box<dyn Iterator<Item = Result<SourceRecord, SourceError>> + Send + '_>, SourceError> {
        // Files in the order of their first message; those without a wanted channel or
        // outside the range are skipped.
        let mut pending: Vec<(usize, Vec<usize>)> = Vec::new();
        for (i, file) in self.files.iter().enumerate() {
            if file.span.is_none_or(|s| s.intersect(&range).is_none()) {
                continue;
            }
            let wanted: Vec<usize> = file
                .channels
                .iter()
                .enumerate()
                .filter(|(_, bag)| bag.is_some_and(|b| channels.is_empty() || channels.contains(&b)))
                .map(|(i, _)| i)
                .collect();
            if !wanted.is_empty() {
                pending.push((i, wanted));
            }
        }
        pending.sort_by_key(|(i, _)| (self.files[*i].span.map(|s| s.start_ns()), *i));
        Ok(Box::new(Merge { bag: self, range, pending: pending.into(), open: Vec::new(), errors: VecDeque::new() }))
    }
}

type Records<'a> = Box<dyn Iterator<Item = Result<SourceRecord, SourceError>> + Send + 'a>;

/// Errors a read keeps to return between messages.
const MAX_DEFERRED_ERRORS: usize = 16;

/// The files of a read merged by log time; a file is opened once its first message could
/// come next.
struct Merge<'a> {
    bag: &'a Rosbag2Source,
    range: TimeRange,
    pending: VecDeque<(usize, Vec<usize>)>,
    /// Open files with their next message.
    open: Vec<(usize, SourceRecord, Records<'a>)>,
    /// Errors met while looking for a file's next message, returned before it.
    errors: VecDeque<SourceError>,
}

impl<'a> Merge<'a> {
    /// The next message of file `i` in the bag's terms; errors on the way are kept in
    /// `errors` (they only lose what they are about).
    fn advance(&mut self, i: usize, records: &mut Records<'a>) -> Option<SourceRecord> {
        loop {
            let result = records.next()?.and_then(|mut record| {
                // Every channel of a file maps to one of the bag (see `open`).
                record.channel = self.bag.files[i].channels.get(record.channel).copied().flatten().unwrap_or(record.channel);
                if self.bag.compressed_messages {
                    record.cdr = decompress(&record.cdr)?;
                }
                Ok(record)
            });
            match result {
                Ok(record) => return Some(record),
                Err(e) if self.errors.len() < MAX_DEFERRED_ERRORS => self.errors.push_back(e),
                Err(_) => {}
            }
        }
    }

    fn start(&mut self, i: usize, channels: &[usize]) {
        match self.bag.files[i].source.read(channels, self.range) {
            Ok(mut records) => {
                if let Some(first) = self.advance(i, &mut records) {
                    self.open.push((i, first, records));
                }
            }
            Err(e) => self.errors.push_back(e),
        }
    }
}

impl Iterator for Merge<'_> {
    type Item = Result<SourceRecord, SourceError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(e) = self.errors.pop_front() {
                return Some(Err(e));
            }
            let earliest = self
                .open
                .iter()
                .enumerate()
                .min_by_key(|(_, (file, record, _))| (record.log_time_ns, *file))
                .map(|(at, (_, record, _))| (at, record.log_time_ns));
            if let Some((file, _)) = self.pending.front() {
                let start = self.bag.files[*file].span.map_or(i64::MIN, |s| s.start_ns());
                if earliest.is_none_or(|(_, t)| start <= t) {
                    let (file, channels) = self.pending.pop_front()?;
                    self.start(file, &channels);
                    continue;
                }
            }
            let (at, _) = earliest?;
            let (file, record, mut records) = self.open.swap_remove(at);
            if let Some(next) = self.advance(file, &mut records) {
                self.open.push((file, next, records));
            }
            return Some(Ok(record));
        }
    }
}

/// A message rosbag2 compressed on its own (zstd), decompressed into its own buffer.
fn decompress(data: &[u8]) -> Result<Bytes, SourceError> {
    let mut out = Vec::new();
    zstd::stream::read::Decoder::new(data)
        .and_then(|d| d.take(MAX_MESSAGE_BYTES + 1).read_to_end(&mut out))
        .map_err(|_| SourceError::Corrupt { offset: None })?;
    if out.len() as u64 > MAX_MESSAGE_BYTES {
        return Err(SourceError::TooLarge { what: "a compressed message".into() });
    }
    Ok(Bytes::from(out))
}

#[cfg(test)]
mod tests;
