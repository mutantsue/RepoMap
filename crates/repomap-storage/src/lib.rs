//! SQLite-backed temporal index for RepoMap.
//!
//! Responsibilities (see `docs/data-model.md` and ADR-0004):
//!
//! - Schema creation and forward-only migrations.
//! - WAL configuration and single-writer coordination per project.
//! - The registry of known projects.
//! - Staging, validation, and atomic publication of snapshots.
//! - Persistence of entity and edge versions, per-parent deltas, and
//!   checkpoints.
//! - Full-text search synchronized with snapshot generations.

pub mod cache;
pub mod db;
pub mod error;
pub mod graph;
pub mod history;
pub mod lock;
pub mod paths;
pub mod project;
pub mod query;
pub mod records;
pub mod registry;
pub mod retention;
pub mod search;
pub mod write;

pub use db::SCHEMA_VERSION;
pub use error::{Error, Result};
pub use graph::GraphIndex;
pub use history::{
    Members, SnapshotRow, commit_snapshot, current_snapshot, list_snapshots, members,
};
pub use lock::WriterLock;
pub use project::{ProjectStore, Writer};
pub use query::{SnapshotGraph, StoredEdge, StoredEntity, load_graph};
pub use records::{
    DependencyRecord, EdgeRecord, EdgeTarget, EntityRecord, FileStateRecord, InputKind,
    LineageRecord, NewSnapshot, RunKind, RunRecord, SnapshotContent, WorktreeState,
};
pub use registry::{ProjectRecord, Registry};
pub use retention::{GcReport, RetentionPolicy};
pub use search::{
    SearchHit, SearchPage, SearchQuery, SearchState, search, search_is_current, search_state,
};
pub use write::{DeltaCounts, PublishOutcome, WriteOptions};
