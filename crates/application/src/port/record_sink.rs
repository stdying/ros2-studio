//! `RecordSink`: Studio-side recording output (spec §8.6, §7.3).

use std::collections::BTreeMap;
use std::fmt;

use super::data_source::{ChannelInfo, SourceRecord};
use crate::error::{CodedError, ErrorCode};

/// What a finished recording contains.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct RecordSummary {
    pub messages: u64,
    pub bytes: u64,
}

/// A recording being written (`source-mcap`). Called on the file thread pool. A sink that
/// fails or is dropped without `finish` still leaves a readable file of what was written.
pub trait RecordSink: Send {
    /// Declares a topic; returns the channel index for [`write`](Self::write).
    fn add_channel(&mut self, channel: &ChannelInfo) -> Result<usize, RecordError>;
    /// `record.channel` is an index returned by `add_channel`.
    fn write(&mut self, record: &SourceRecord) -> Result<(), RecordError>;
    /// Named metadata (rate limits, drops, clock offsets, gaps: spec §8.6).
    fn add_metadata(&mut self, name: &str, entries: &BTreeMap<String, String>) -> Result<(), RecordError>;
    fn finish(self: Box<Self>) -> Result<RecordSummary, RecordError>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RecordError {
    Io {
        kind: std::io::ErrorKind,
    },
    /// The disk or the configured quota is full.
    StorageFull,
    /// `write` with a channel index `add_channel` did not return.
    UnknownChannel {
        channel: usize,
    },
}

impl CodedError for RecordError {
    fn code(&self) -> ErrorCode {
        match self {
            RecordError::Io { kind: std::io::ErrorKind::PermissionDenied } => ErrorCode::PermissionDenied,
            RecordError::Io { .. } => ErrorCode::Unavailable,
            RecordError::StorageFull => ErrorCode::ResourceExhausted,
            RecordError::UnknownChannel { .. } => ErrorCode::InvalidArgument,
        }
    }

    fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordError::Io { kind } => write!(f, "cannot write the recording ({kind})"),
            RecordError::StorageFull => f.write_str("the disk or recording quota is full"),
            RecordError::UnknownChannel { channel } => write!(f, "unknown recording channel {channel}"),
        }
    }
}

impl std::error::Error for RecordError {}
