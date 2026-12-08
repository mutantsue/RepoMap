//! Error type for the core crate.

use std::path::PathBuf;

/// Errors raised by core operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A file system operation failed.
    #[error("{path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// A configuration file could not be parsed.
    #[error("invalid configuration{}: {message}", path.as_ref().map(|p| format!(" in {}", p.display())).unwrap_or_default())]
    ConfigParse {
        /// The file, when known.
        path: Option<PathBuf>,
        /// Parser message.
        message: String,
    },
    /// A configuration parsed but violates constraints.
    #[error("invalid configuration: {}", .0.join("; "))]
    ConfigInvalid(Vec<String>),
    /// No platform data directory could be determined.
    #[error("cannot determine the user data directory; set REPOMAP_DATA_DIR")]
    NoDataDir,
    /// The project root is unusable.
    #[error("{path}: {reason}")]
    InvalidRoot {
        /// The requested root.
        path: PathBuf,
        /// Why it cannot be used.
        reason: String,
    },
}

/// Result alias for core operations.
pub type Result<T, E = Error> = std::result::Result<T, E>;
