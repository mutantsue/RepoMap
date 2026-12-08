//! Core building blocks shared by every RepoMap crate.
//!
//! This crate owns the domain vocabulary (identifiers, analysis levels, and,
//! as the roadmap progresses, entities, edges, snapshots, configuration, the
//! file scanner, and platform paths). It has no knowledge of storage, Git, or
//! user interfaces, which keeps it cheap to depend on and easy to test.

pub mod ids;
pub mod level;

pub use ids::{EdgeId, EntityId, ProjectId, SnapshotId, VersionId};
pub use level::AnalysisLevel;

/// The RepoMap version this crate was built as.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
