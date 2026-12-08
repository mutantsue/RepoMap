//! Registry of known projects (root paths, ids, recent use).
//!
//! The registry lives in the user data directory, never in a project.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use repomap_core::{AppDirs, ProjectId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::db::now_millis;
use crate::error::{Error, Result};
use crate::paths::{display_path, path_to_raw, raw_to_path};

const REGISTRY_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects (
    id             TEXT PRIMARY KEY,
    root_raw       BLOB NOT NULL UNIQUE,
    root_display   TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    last_opened_at INTEGER NOT NULL
);
";

/// A known project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRecord {
    /// Stable id.
    pub id: ProjectId,
    /// Canonical root directory.
    pub root: PathBuf,
    /// Creation time (ms since epoch).
    pub created_at: i64,
    /// Last time the project was opened (ms since epoch).
    pub last_opened_at: i64,
}

/// Handle to the project registry database.
#[derive(Debug)]
pub struct Registry {
    conn: Connection,
}

impl Registry {
    /// Opens (and creates if needed) the registry for these directories.
    pub fn open(dirs: &AppDirs) -> Result<Self> {
        let path = dirs.registry_file();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(REGISTRY_SCHEMA)?;
        Ok(Self { conn })
    }

    /// Finds the project registered for a canonical root.
    pub fn find_by_root(&self, root: &Path) -> Result<Option<ProjectRecord>> {
        self.conn
            .query_row(
                "SELECT id, root_raw, created_at, last_opened_at FROM projects WHERE root_raw = ?1",
                [path_to_raw(root)],
                row_to_record,
            )
            .optional()?
            .transpose()
    }

    /// Finds a project by id.
    pub fn find_by_id(&self, id: ProjectId) -> Result<Option<ProjectRecord>> {
        self.conn
            .query_row(
                "SELECT id, root_raw, created_at, last_opened_at FROM projects WHERE id = ?1",
                [id.to_string()],
                row_to_record,
            )
            .optional()?
            .transpose()
    }

    /// Returns the record for `root`, registering it first if necessary, and
    /// marks it as recently opened.
    pub fn register(&self, root: &Path) -> Result<ProjectRecord> {
        let now = now_millis();
        if let Some(mut existing) = self.find_by_root(root)? {
            self.conn.execute(
                "UPDATE projects SET last_opened_at = ?1 WHERE id = ?2",
                params![now, existing.id.to_string()],
            )?;
            existing.last_opened_at = now;
            return Ok(existing);
        }
        let id = new_project_id(root);
        self.conn.execute(
            "INSERT INTO projects (id, root_raw, root_display, created_at, last_opened_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id.to_string(), path_to_raw(root), display_path(root), now],
        )?;
        Ok(ProjectRecord {
            id,
            root: root.to_path_buf(),
            created_at: now,
            last_opened_at: now,
        })
    }

    /// Most recently opened projects first.
    pub fn recent(&self, limit: usize) -> Result<Vec<ProjectRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, root_raw, created_at, last_opened_at FROM projects
             ORDER BY last_opened_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([i64::try_from(limit).unwrap_or(i64::MAX)], row_to_record)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Forgets a project. Index files are removed separately.
    pub fn remove(&self, id: ProjectId) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])?
            > 0)
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ProjectRecord>> {
    let id: String = row.get(0)?;
    let raw: Vec<u8> = row.get(1)?;
    let created_at = row.get(2)?;
    let last_opened_at = row.get(3)?;
    Ok(id
        .parse::<ProjectId>()
        .map_err(|_| Error::Corrupt(format!("bad project id `{id}`")))
        .map(|id| ProjectRecord {
            id,
            root: raw_to_path(&raw),
            created_at,
            last_opened_at,
        }))
}

/// Derives a fresh project id from the root, the time, the process, and a
/// counter. Ids only need to be unique, not secret.
fn new_project_id(root: &Path) -> ProjectId {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = blake3::Hasher::new();
    hasher.update(&path_to_raw(root));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.update(&nanos.to_le_bytes());
    hasher.update(&std::process::id().to_le_bytes());
    hasher.update(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest.as_bytes()[..16]);
    ProjectId::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_once_per_root_and_lists_recent() {
        let data = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(data.path(), data.path());
        let registry = Registry::open(&dirs).unwrap();
        let a = registry.register(Path::new("/work/a")).unwrap();
        let b = registry.register(Path::new("/work/b")).unwrap();
        assert_ne!(a.id, b.id);
        let again = registry.register(Path::new("/work/a")).unwrap();
        assert_eq!(again.id, a.id);
        let recent = registry.recent(10).unwrap();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].id, a.id, "most recently opened first");
        assert_eq!(
            registry.find_by_id(b.id).unwrap().unwrap().root,
            PathBuf::from("/work/b")
        );
        assert!(registry.remove(b.id).unwrap());
        assert!(
            registry
                .find_by_root(Path::new("/work/b"))
                .unwrap()
                .is_none()
        );
    }
}
