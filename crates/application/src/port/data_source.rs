//! `DataSource`: files and custom sources (spec §8.2, §7.3).

use std::fmt;

use bytes::Bytes;

use super::ros_link::TypeDefinition;
use crate::error::{CodedError, ErrorCode};
use crate::model::{DataSourceInfo, TimeRange};

/// A topic in a source (an MCAP channel).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ChannelInfo {
    pub topic: String,
    pub type_name: String,
    /// `None` when the source carries no definition for the type.
    pub definition: Option<TypeDefinition>,
    pub message_count: Option<u64>,
}

/// One stored message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SourceRecord {
    /// Index into [`DataSource::channels`].
    pub channel: usize,
    pub log_time_ns: i64,
    pub publish_time_ns: Option<i64>,
    pub sequence: Option<u64>,
    /// Encapsulation header + CDR.
    pub cdr: Bytes,
}

/// A readable source with random access (spec §8.2 File Source). Implementations:
/// `source-mcap`, `source-rosbag2`, plugin sources. Called on the file thread pool;
/// memory use is bounded regardless of file size.
pub trait DataSource: Send + Sync {
    fn info(&self) -> &DataSourceInfo;
    fn channels(&self) -> &[ChannelInfo];
    /// The log-time span of the messages, if known.
    fn time_range(&self) -> Option<TimeRange>;
    /// Messages of the `channels` given (all when empty) with log time in `range`, in
    /// log-time order. Seeking is reading from a new start. An `Err` item reports a part
    /// that could not be read (a damaged chunk): it only loses that part, the messages
    /// after it still follow.
    fn read(
        &self,
        channels: &[usize],
        range: TimeRange,
    ) -> Result<Box<dyn Iterator<Item = Result<SourceRecord, SourceError>> + Send + '_>, SourceError>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SourceError {
    NotFound,
    Io {
        kind: std::io::ErrorKind,
    },
    /// The file is damaged at or after `offset`.
    Corrupt {
        offset: Option<u64>,
    },
    /// A format feature this reader does not support (named for the user).
    Unsupported {
        feature: String,
    },
    /// Reading it needs more memory than the reader's limits allow (`what` is named for
    /// the user).
    TooLarge {
        what: String,
    },
}

impl CodedError for SourceError {
    fn code(&self) -> ErrorCode {
        match self {
            SourceError::NotFound => ErrorCode::NotFound,
            SourceError::Io { kind: std::io::ErrorKind::PermissionDenied } => ErrorCode::PermissionDenied,
            SourceError::Io { .. } => ErrorCode::Unavailable,
            SourceError::Corrupt { .. } => ErrorCode::InvalidArgument,
            SourceError::Unsupported { .. } => ErrorCode::Unimplemented,
            SourceError::TooLarge { .. } => ErrorCode::ResourceExhausted,
        }
    }

    fn retryable(&self) -> bool {
        matches!(self, SourceError::Io { kind } if *kind != std::io::ErrorKind::PermissionDenied)
    }
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SourceError::NotFound => f.write_str("file not found"),
            SourceError::Io { kind } => write!(f, "cannot read the file ({kind})"),
            SourceError::Corrupt { offset: Some(offset) } => write!(f, "the file is damaged at byte {offset}"),
            SourceError::Corrupt { offset: None } => f.write_str("the file is damaged"),
            SourceError::Unsupported { feature } => write!(f, "unsupported: {feature}"),
            SourceError::TooLarge { what } => write!(f, "too large to read: {what}"),
        }
    }
}

impl std::error::Error for SourceError {}
