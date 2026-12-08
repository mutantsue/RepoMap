//! Core building blocks shared by every RepoMap crate.
//!
//! This crate owns the domain vocabulary (identifiers, entities, edges,
//! snapshots, analysis levels, languages, diagnostics), configuration, budgets
//! and cancellation, platform paths, hashing, source decoding, and the
//! repository scanner. It has no knowledge of storage, Git,
//! or user interfaces, which keeps it cheap to depend on and easy to test.

pub mod budget;
pub mod config;
pub mod diagnostic;
pub mod error;
pub mod graph;
pub mod hash;
pub mod ids;
pub mod language;
pub mod level;
pub mod model;
pub mod paths;
pub mod scan;
pub mod secrets;
pub mod source;

pub use budget::{Budget, CancellationToken, Cancelled, Truncation};
pub use config::{Config, ConfigLoader};
pub use diagnostic::{Diagnostic, Severity};
pub use error::{Error, Result};
pub use graph::{DEPENDENCY_KINDS, Dangling, Direction, GraphRead, Neighbor, Node};
pub use hash::ContentHash;
pub use ids::{EdgeId, EntityId, ProjectId, SnapshotId, VersionId};
pub use language::{Language, Priority};
pub use level::AnalysisLevel;
pub use model::{
    Confidence, EdgeKind, EntityKind, LineageRelation, Resolution, SnapshotKind, SnapshotStatus,
    Span, SymbolKind,
};
pub use paths::AppDirs;
pub use scan::{FileEntry, ScanReport, Scanner, SkipReason};
pub use source::SourceText;

/// The RepoMap version this crate was built as.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
