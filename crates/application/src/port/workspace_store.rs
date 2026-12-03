//! `WorkspaceStore`: workspace files and the system keychain (spec §13.1, §14.2, §7.3).

use std::fmt;
use std::path::Path;

use crate::error::{CodedError, ErrorCode};
use crate::model::{Secret, SecretRef};

/// Provided by the desktop app and the CLI. File I/O only: the JSON shape, versions and
/// migration belong to the WorkspaceService.
pub trait WorkspaceStore: Send + Sync {
    fn read(&self, path: &Path) -> Result<Vec<u8>, StoreError>;
    /// Writes atomically: a temporary file next to `path`, then a rename (spec §14.2-5).
    fn write(&self, path: &Path, contents: &[u8]) -> Result<(), StoreError>;
    /// A secret from the system keychain; `None` if there is none under `key`.
    fn secret(&self, key: &SecretRef) -> Result<Option<Secret>, StoreError>;
    fn set_secret(&self, key: &SecretRef, secret: &Secret) -> Result<(), StoreError>;
    fn delete_secret(&self, key: &SecretRef) -> Result<(), StoreError>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StoreError {
    NotFound,
    Io {
        kind: std::io::ErrorKind,
    },
    /// The system keychain cannot be used.
    KeychainUnavailable,
}

impl CodedError for StoreError {
    fn code(&self) -> ErrorCode {
        match self {
            StoreError::NotFound => ErrorCode::NotFound,
            StoreError::Io { kind: std::io::ErrorKind::PermissionDenied } => ErrorCode::PermissionDenied,
            StoreError::Io { .. } | StoreError::KeychainUnavailable => ErrorCode::Unavailable,
        }
    }

    fn retryable(&self) -> bool {
        false
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::NotFound => f.write_str("file not found"),
            StoreError::Io { kind } => write!(f, "cannot access the file ({kind})"),
            StoreError::KeychainUnavailable => f.write_str("the system keychain is not available"),
        }
    }
}

impl std::error::Error for StoreError {}
