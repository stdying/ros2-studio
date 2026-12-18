//! sqlite3 storage of rosbag2 (MAY, spec §8.2): `topics`, `messages` and, since Iron,
//! `message_definitions`.
//!
//! Reads page through `messages` by `(timestamp, id)` (the `timestamp_idx` index), a few
//! hundred rows or a few MB at a time, so a read holds no lock and no statement between
//! pages and its memory is bounded. A BLOB is copied once out of SQLite's page cache into
//! the message's own buffer: unlike MCAP chunks, nothing is shared with other messages.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use ros2studio_application::model::{DataSourceInfo, SourceId, TimeRange};
use ros2studio_application::port::{ChannelInfo, DataSource, DefinitionEncoding, SourceError, SourceRecord, TypeDefinition};
use rusqlite::{Connection, OpenFlags};

/// Rows read per page, and the bytes after which a page ends early.
const PAGE_ROWS: usize = 256;
const PAGE_BYTES: usize = 8 << 20;

pub(crate) struct Sqlite3Storage {
    path: PathBuf,
    info: DataSourceInfo,
    channels: Vec<ChannelInfo>,
    /// `topics.id` of each channel.
    topic_ids: Vec<i64>,
    span: Option<(i64, i64)>,
}

fn db_error(e: rusqlite::Error) -> SourceError {
    use rusqlite::ffi::ErrorCode;
    match e.sqlite_error_code() {
        Some(ErrorCode::CannotOpen) => SourceError::NotFound,
        Some(ErrorCode::PermissionDenied | ErrorCode::ReadOnly) => SourceError::Io { kind: std::io::ErrorKind::PermissionDenied },
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => SourceError::Io { kind: std::io::ErrorKind::WouldBlock },
        Some(ErrorCode::NotADatabase) => SourceError::Unsupported { feature: "not a rosbag2 sqlite3 file".into() },
        Some(ErrorCode::DatabaseCorrupt) => SourceError::Corrupt { offset: None },
        _ => SourceError::Io { kind: std::io::ErrorKind::Other },
    }
}

fn connect(path: &Path) -> Result<Connection, SourceError> {
    if !path.is_file() {
        return Err(SourceError::NotFound);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags).map_err(db_error)?;
    // A recorder may be writing to it.
    connection.busy_timeout(std::time::Duration::from_secs(2)).map_err(db_error)?;
    Ok(connection)
}

impl Sqlite3Storage {
    pub(crate) fn open(path: &Path, id: SourceId) -> Result<Sqlite3Storage, SourceError> {
        let db = connect(path)?;
        let tables: Vec<String> = db
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .and_then(|mut s| s.query_map([], |row| row.get(0))?.collect())
            .map_err(db_error)?;
        let has = |name: &str| tables.iter().any(|t| t == name);
        if !has("topics") || !has("messages") {
            return Err(SourceError::Unsupported { feature: "not a rosbag2 sqlite3 file".into() });
        }
        let mut definitions = Vec::new();
        if has("message_definitions") {
            let mut statement =
                db.prepare("SELECT topic_type, encoding, encoded_message_definition FROM message_definitions").map_err(db_error)?;
            let rows = statement
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))
                .map_err(db_error)?;
            for row in rows {
                let (type_name, encoding, text) = row.map_err(db_error)?;
                let encoding = match encoding.as_str() {
                    "ros2msg" => DefinitionEncoding::Ros2Msg,
                    "ros2idl" => DefinitionEncoding::Ros2Idl,
                    // "" when the recorder did not find the definition.
                    _ => continue,
                };
                definitions.push(TypeDefinition { type_name, encoding, text });
            }
        }
        let mut statement = db.prepare("SELECT id, name, type, serialization_format FROM topics ORDER BY id").map_err(db_error)?;
        let rows = statement
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?)))
            .map_err(db_error)?;
        let (mut channels, mut topic_ids) = (Vec::new(), Vec::new());
        for row in rows {
            let (id, topic, type_name, format) = row.map_err(db_error)?;
            let definition = definitions.iter().find(|d| d.type_name == type_name && format == "cdr").cloned();
            channels.push(ChannelInfo { topic, type_name, definition, message_count: None });
            topic_ids.push(id);
        }
        drop(statement);
        let span = db
            .query_row("SELECT MIN(timestamp), MAX(timestamp) FROM messages", [], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(db_error)?;
        let span = match span {
            (Some(start), Some(end)) => Some((start, end)),
            _ => None,
        };
        Ok(Sqlite3Storage { path: path.to_owned(), info: DataSourceInfo::file(id), channels, topic_ids, span })
    }
}

impl DataSource for Sqlite3Storage {
    fn info(&self) -> &DataSourceInfo {
        &self.info
    }

    fn channels(&self) -> &[ChannelInfo] {
        &self.channels
    }

    fn time_range(&self) -> Option<TimeRange> {
        let (start, end) = self.span?;
        TimeRange::new(start, end.saturating_add(1))
    }

    fn read(
        &self,
        channels: &[usize],
        range: TimeRange,
    ) -> Result<Box<dyn Iterator<Item = Result<SourceRecord, SourceError>> + Send + '_>, SourceError> {
        let wanted: Vec<(i64, usize)> = if channels.is_empty() {
            self.topic_ids.iter().copied().zip(0..).collect()
        } else {
            channels.iter().filter_map(|&i| Some((*self.topic_ids.get(i)?, i))).collect()
        };
        // The IDs come from the file's own `topics` table: integers, safe to inline.
        let ids = wanted.iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT id, topic_id, timestamp, data FROM messages \
             WHERE timestamp >= ?1 AND timestamp < ?2 AND NOT (timestamp = ?3 AND id <= ?4) \
             AND topic_id IN ({ids}) ORDER BY timestamp, id LIMIT {PAGE_ROWS}"
        );
        Ok(Box::new(Pages {
            path: self.path.clone(),
            db: None,
            sql,
            wanted,
            range,
            after: (i64::MIN, i64::MIN),
            page: VecDeque::new(),
            done: false,
        }))
    }
}

/// A read: one connection of its own, a page of rows at a time.
struct Pages {
    path: PathBuf,
    db: Option<Connection>,
    sql: String,
    /// `(topics.id, channel index)`.
    wanted: Vec<(i64, usize)>,
    range: TimeRange,
    /// `(timestamp, id)` of the last row read.
    after: (i64, i64),
    page: VecDeque<SourceRecord>,
    done: bool,
}

impl Pages {
    /// Reads the next page; `false` at the end.
    fn fetch(&mut self) -> Result<bool, SourceError> {
        if self.wanted.is_empty() {
            return Ok(false);
        }
        let db = match &mut self.db {
            Some(db) => db,
            None => self.db.insert(connect(&self.path)?),
        };
        let mut statement = db.prepare(&self.sql).map_err(db_error)?;
        // The lower bound moves with the cursor, so each page starts its index range where
        // the last one ended (instead of walking past everything before it again).
        let lower = self.range.start_ns().max(self.after.0);
        let mut rows = statement.query(rusqlite::params![lower, self.range.end_ns(), self.after.0, self.after.1]).map_err(db_error)?;
        let (mut count, mut bytes) = (0, 0);
        while let Some(row) = rows.next().map_err(db_error)? {
            let (id, topic, timestamp): (i64, i64, i64) =
                (row.get(0).map_err(db_error)?, row.get(1).map_err(db_error)?, row.get(2).map_err(db_error)?);
            // The one copy out of SQLite.
            let data: Vec<u8> = row.get(3).map_err(db_error)?;
            self.after = (timestamp, id);
            count += 1;
            bytes += data.len();
            if let Some(&(_, channel)) = self.wanted.iter().find(|(t, _)| *t == topic) {
                self.page.push_back(SourceRecord {
                    channel,
                    log_time_ns: timestamp,
                    publish_time_ns: None,
                    sequence: None,
                    cdr: Bytes::from(data),
                });
            }
            if bytes >= PAGE_BYTES {
                break;
            }
        }
        Ok(count > 0)
    }
}

impl Iterator for Pages {
    type Item = Result<SourceRecord, SourceError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(record) = self.page.pop_front() {
                return Some(Ok(record));
            }
            if self.done {
                return None;
            }
            match self.fetch() {
                Ok(true) => {}
                Ok(false) => self.done = true,
                Err(e) => {
                    // The connection is gone or the file broken: nothing more will come.
                    self.done = true;
                    return Some(Err(e));
                }
            }
        }
    }
}
