//! SQLite-backed temporal index for RepoMap.
//!
//! Responsibilities (see `docs/data-model.md`):
//!
//! - Schema creation and forward-only migrations.
//! - WAL configuration and single-writer coordination per project.
//! - Staging, validation, and atomic publication of snapshots.
//! - Persistence of entity and edge versions, per-parent deltas, and
//!   checkpoints.
//! - Full-text search synchronized with snapshot generations.
//! - Bounded subgraph loading for the analysis crate's algorithms.
