//! Error type for the storage crate.

use std::path::PathBuf;

/// Errors raised by storage operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// SQLite reported an error.
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A file system operation failed.
    #[error("{path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The database was written by a newer RepoMap.
    #[error(
        "index schema version {found} is newer than supported version {supported}; upgrade RepoMap"
    )]
    SchemaTooNew {
        /// Version in the database.
        found: u32,
        /// Newest version this build understands.
        supported: u32,
    },
    /// Another process holds the project's writer lock.
    #[error("project is busy: another RepoMap process is writing to {0}")]
    Locked(PathBuf),
    /// The project has never been indexed.
    #[error("project has not been indexed yet: {0}")]
    NotIndexed(PathBuf),
    /// Stored data violates an invariant.
    #[error("corrupt index: {0}")]
    Corrupt(String),
    /// The data handed to a write violates its contract.
    #[error("invalid snapshot input: {0}")]
    InvalidInput(String),
    /// The operation was cancelled; nothing was published.
    #[error("cancelled")]
    Cancelled,
    /// Error from the core crate.
    #[error(transparent)]
    Core(#[from] repomap_core::Error),
}

/// Result alias for storage operations.
pub type Result<T, E = Error> = std::result::Result<T, E>;
