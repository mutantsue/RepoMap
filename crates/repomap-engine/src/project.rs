//! Project lookup, status, and cache management.

use std::path::{Path, PathBuf};

use repomap_core::{AppDirs, ProjectId, paths::canonical_root};
use repomap_storage::{ProjectStore, Registry, SCHEMA_VERSION, db};
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::error::{Error, Result};

/// Status of a project's index.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectInfo {
    /// Canonical project root.
    pub root: PathBuf,
    /// Project id, when the project has been registered.
    pub project_id: Option<String>,
    /// Whether an index database exists.
    pub indexed: bool,
    /// Directory holding the index files.
    pub index_dir: Option<PathBuf>,
    /// Index size in bytes.
    pub index_bytes: u64,
    /// Schema version of the index database.
    pub schema_version: Option<u32>,
    /// Number of complete snapshots.
    pub snapshots: u64,
    /// The latest complete snapshot.
    pub latest_snapshot: Option<SnapshotSummary>,
    /// Whether the root is inside a Git repository.
    pub git: bool,
}

/// Short description of a snapshot.
#[derive(Debug, Clone, Serialize)]
pub struct SnapshotSummary {
    /// Snapshot id.
    pub id: i64,
    /// Snapshot kind.
    pub kind: String,
    /// Git commit, when the snapshot is tied to one.
    pub git_commit: Option<String>,
    /// Creation time, milliseconds since the Unix epoch.
    pub created_at: i64,
}

/// Result of clearing a project's cache.
#[derive(Debug, Clone, Serialize)]
pub struct ClearOutcome {
    /// Canonical project root.
    pub root: PathBuf,
    /// Whether any index data existed.
    pub existed: bool,
    /// Bytes removed from the index directory.
    pub bytes_freed: u64,
}

/// Canonicalizes a user-supplied project path.
pub fn resolve_root(path: &Path) -> Result<PathBuf> {
    canonical_root(path).map_err(|err| match err {
        repomap_core::Error::Io { source, .. } => Error::Project {
            path: path.to_path_buf(),
            reason: source.to_string(),
        },
        other => other.into(),
    })
}

/// Finds a registered project without creating the registry.
pub fn find_project(dirs: &AppDirs, root: &Path) -> Result<Option<ProjectId>> {
    if !dirs.registry_file().is_file() {
        return Ok(None);
    }
    let registry = Registry::open(dirs)?;
    Ok(registry.find_by_root(root)?.map(|r| r.id))
}

/// Reports index status without writing anything.
pub fn info(dirs: &AppDirs, root: &Path) -> Result<ProjectInfo> {
    let root = resolve_root(root)?;
    let git = is_git_work_tree(&root);
    let Some(id) = find_project(dirs, &root)? else {
        return Ok(ProjectInfo {
            root,
            project_id: None,
            indexed: false,
            index_dir: None,
            index_bytes: 0,
            schema_version: None,
            snapshots: 0,
            latest_snapshot: None,
            git,
        });
    };
    let store = ProjectStore::new(dirs, id);
    let mut info = ProjectInfo {
        root,
        project_id: Some(id.to_string()),
        indexed: store.exists(),
        index_dir: Some(store.dir().to_path_buf()),
        index_bytes: store.size_on_disk(),
        schema_version: None,
        snapshots: 0,
        latest_snapshot: None,
        git,
    };
    if info.indexed {
        let conn = store.open_reader()?;
        info.schema_version = Some(db::schema_version(&conn).map_err(Error::from)?);
        debug_assert_eq!(info.schema_version, Some(SCHEMA_VERSION));
        info.snapshots = conn
            .query_row(
                "SELECT count(*) FROM snapshots WHERE status = 'complete'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(repomap_storage::Error::from)?
            .try_into()
            .unwrap_or(0);
        info.latest_snapshot = conn
            .query_row(
                "SELECT id, kind, git_commit_oid, created_at FROM snapshots
                 WHERE status = 'complete' ORDER BY id DESC LIMIT 1",
                [],
                |r| {
                    Ok(SnapshotSummary {
                        id: r.get(0)?,
                        kind: r.get(1)?,
                        git_commit: r.get(2)?,
                        created_at: r.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(repomap_storage::Error::from)?;
    }
    Ok(info)
}

/// Deletes the project's index data. Never touches the project directory.
pub fn clear_cache(dirs: &AppDirs, root: &Path) -> Result<ClearOutcome> {
    let root = resolve_root(root)?;
    let Some(id) = find_project(dirs, &root)? else {
        return Ok(ClearOutcome {
            root,
            existed: false,
            bytes_freed: 0,
        });
    };
    let store = ProjectStore::new(dirs, id);
    let existed = store.dir().exists();
    let bytes_freed = store.clear()?;
    Ok(ClearOutcome {
        root,
        existed,
        bytes_freed,
    })
}

/// True when `root` or one of its ancestors contains a `.git` entry.
pub fn is_git_work_tree(root: &Path) -> bool {
    root.ancestors().any(|dir| dir.join(".git").exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_on_unknown_project_writes_nothing() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(data.path().join("d"), data.path().join("c"));
        let info = info(&dirs, project.path()).unwrap();
        assert!(!info.indexed);
        assert!(info.project_id.is_none());
        assert!(
            !dirs.data_dir().exists(),
            "info must not create data directories"
        );
    }

    #[test]
    fn clear_cache_reports_freed_bytes() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(data.path(), data.path());
        let root = resolve_root(project.path()).unwrap();
        let record = Registry::open(&dirs).unwrap().register(&root).unwrap();
        drop(ProjectStore::new(&dirs, record.id).open_writer().unwrap());

        let before = info(&dirs, &root).unwrap();
        assert!(before.indexed);
        assert_eq!(before.snapshots, 0);

        let outcome = clear_cache(&dirs, &root).unwrap();
        assert!(outcome.existed);
        assert!(outcome.bytes_freed > 0);
        assert!(!info(&dirs, &root).unwrap().indexed);
    }

    #[test]
    fn missing_root_is_a_usage_error() {
        let data = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(data.path(), data.path());
        let err = info(&dirs, &data.path().join("nope")).unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Usage);
    }
}
