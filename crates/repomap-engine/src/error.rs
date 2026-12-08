//! Error type for application services.

use std::path::PathBuf;

/// Broad error categories that front ends map to exit codes or messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// I/O, database, or Git failure.
    Runtime,
    /// Invalid arguments, unknown symbol or revision.
    Usage,
    /// Another process is writing to the project.
    Locked,
    /// The project has no index yet.
    NotIndexed,
    /// The operation was cancelled.
    Cancelled,
}

/// Errors raised by engine services.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Error from the core crate.
    #[error(transparent)]
    Core(#[from] repomap_core::Error),
    /// Error from the storage crate.
    #[error(transparent)]
    Storage(#[from] repomap_storage::Error),
    /// Error reading the Git repository.
    #[error(transparent)]
    Git(#[from] repomap_history::GitError),
    /// The request itself is invalid.
    #[error("{0}")]
    Usage(String),
    /// The project path is not usable.
    #[error("{path}: {reason}")]
    Project {
        /// The path given by the user.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The operation was cancelled.
    #[error("operation cancelled")]
    Cancelled,
}

impl Error {
    /// Category of this error.
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Storage(repomap_storage::Error::Locked(_)) => ErrorKind::Locked,
            Self::Storage(repomap_storage::Error::NotIndexed(_)) => ErrorKind::NotIndexed,
            Self::Core(
                repomap_core::Error::ConfigInvalid(_)
                | repomap_core::Error::ConfigParse { .. }
                | repomap_core::Error::InvalidRoot { .. },
            )
            | Self::Usage(_)
            | Self::Project { .. } => ErrorKind::Usage,
            Self::Cancelled | Self::Storage(repomap_storage::Error::Cancelled) => {
                ErrorKind::Cancelled
            }
            _ => ErrorKind::Runtime,
        }
    }
}

impl From<repomap_core::Cancelled> for Error {
    fn from(_: repomap_core::Cancelled) -> Self {
        Self::Cancelled
    }
}

/// Result alias for engine services.
pub type Result<T, E = Error> = std::result::Result<T, E>;
