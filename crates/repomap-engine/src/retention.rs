//! Snapshot pinning and retention.

use std::path::{Path, PathBuf};

use repomap_core::{CancellationToken, Config, SnapshotId};
use repomap_storage::{GcReport, ProjectStore, RetentionPolicy};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::project;

/// The retention policy configured for a project. With history disabled
/// only the current and pinned snapshots are kept.
pub fn policy(config: &Config) -> RetentionPolicy {
    let max_bytes = Some(config.storage.max_cache_size_mb.saturating_mul(1024 * 1024));
    if config.history.enabled {
        RetentionPolicy {
            keep_days: config.history.retention_days,
            keep_count: config.history.max_local_snapshots,
            max_bytes,
        }
    } else {
        RetentionPolicy {
            keep_days: 0,
            keep_count: 0,
            max_bytes,
        }
    }
}

/// Result of `snapshot gc`.
#[derive(Debug, Clone, Serialize)]
pub struct GcOutcome {
    /// Project root.
    pub root: PathBuf,
    /// Whether this was a preview.
    pub dry_run: bool,
    /// Removed snapshots, oldest first.
    pub removed: Vec<i64>,
    /// Pinned snapshots kept although a rule would remove them.
    pub protected_pinned: Vec<i64>,
    /// Snapshots re-linked to the parents of a removed snapshot.
    pub relinked: Vec<i64>,
    /// Snapshots that received a checkpoint to stay reconstructible.
    pub checkpoints_added: Vec<i64>,
    /// Entity and edge versions deleted.
    pub versions_deleted: u64,
    /// Bytes in use before.
    pub bytes_before: u64,
    /// Bytes in use after, before compaction.
    pub bytes_after: u64,
    /// Whether the database file was compacted.
    pub compacted: bool,
}

impl GcOutcome {
    fn new(root: PathBuf, report: GcReport, compacted: bool) -> Self {
        Self {
            root,
            dry_run: report.dry_run,
            removed: report.removed,
            protected_pinned: report.protected_pinned,
            relinked: report.relinked,
            checkpoints_added: report.checkpoints_added,
            versions_deleted: report.versions_deleted,
            bytes_before: report.bytes_before,
            bytes_after: report.bytes_after,
            compacted,
        }
    }
}

/// Result of `snapshot pin` and `snapshot unpin`.
#[derive(Debug, Clone, Serialize)]
pub struct PinOutcome {
    /// Snapshot id.
    pub snapshot: i64,
    /// New pinned state.
    pub pinned: bool,
}

fn writer(dirs: &repomap_core::AppDirs, root: &Path) -> Result<(PathBuf, repomap_storage::Writer)> {
    let root = project::resolve_root(root)?;
    let Some(id) = project::find_project(dirs, &root)? else {
        return Err(repomap_storage::Error::NotIndexed(root).into());
    };
    let writer = ProjectStore::new(dirs, id).open_writer()?;
    Ok((root, writer))
}

/// Pins or unpins a snapshot.
pub fn set_pinned(
    dirs: &repomap_core::AppDirs,
    root: &Path,
    snapshot: i64,
    pinned: bool,
) -> Result<PinOutcome> {
    let (_, mut writer) = writer(dirs, root)?;
    if !writer.set_pinned(SnapshotId::new(snapshot), pinned)? {
        return Err(Error::Usage(format!(
            "no complete snapshot snap:{snapshot}"
        )));
    }
    Ok(PinOutcome { snapshot, pinned })
}

/// Applies the configured retention policy.
pub fn collect(
    dirs: &repomap_core::AppDirs,
    root: &Path,
    config: &Config,
    dry_run: bool,
    cancel: &CancellationToken,
) -> Result<GcOutcome> {
    let (root, mut writer) = writer(dirs, root)?;
    let report = writer.collect_garbage(policy(config), dry_run, cancel)?;
    let compacted = !dry_run && !report.removed.is_empty();
    if compacted {
        writer.compact()?;
    }
    Ok(GcOutcome::new(root, report, compacted))
}
