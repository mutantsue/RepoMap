//! History and change intelligence for RepoMap.
//!
//! Responsibilities (see `docs/architecture.md` and `docs/data-model.md`):
//!
//! - Snapshot identity for Git commits, worktree states, and projects
//!   without Git.
//! - Git access (commit DAG, worktree status, rename hints) without any
//!   network capability.
//! - Change detection and invalidation for incremental analysis.
//! - Symbol lineage mapping with evidence, confidence, and candidates.
//! - Snapshot reconstruction from checkpoints and deltas, retention, and
//!   garbage collection.
//! - File, symbol, relationship, and flow diffs between snapshots.

pub mod diff;
pub mod git;
pub mod lineage;

pub use diff::{SnapshotDiff, diff};
pub use git::{CommitInfo, GitError, GitRepo, RenameHint};
pub use lineage::{ALGORITHM_VERSION as LINEAGE_ALGORITHM_VERSION, Item, Lineage};
