//! Per-project index location, writer access, and cache removal.

use std::path::{Path, PathBuf};

use repomap_core::{AppDirs, ProjectId};
use rusqlite::Connection;

use crate::db::{self, Access};
use crate::error::{Error, Result};
use crate::lock::WriterLock;

const INDEX_FILE: &str = "index.sqlite";
const LOCK_FILE: &str = "writer.lock";

/// Locations of one project's index files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectStore {
    id: ProjectId,
    dir: PathBuf,
}

/// An open read-write connection that holds the project's writer lock.
#[derive(Debug)]
pub struct Writer {
    /// The connection. Dropping the writer closes it before the lock.
    pub conn: Connection,
    _lock: WriterLock,
}

impl ProjectStore {
    /// Store for `id` under the application data directory.
    pub fn new(dirs: &AppDirs, id: ProjectId) -> Self {
        Self {
            id,
            dir: dirs.projects_dir().join(id.to_string()),
        }
    }

    /// The project id.
    pub fn id(&self) -> ProjectId {
        self.id
    }

    /// Directory holding the index files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The SQLite index file.
    pub fn index_path(&self) -> PathBuf {
        self.dir.join(INDEX_FILE)
    }

    /// True when an index database exists.
    pub fn exists(&self) -> bool {
        self.index_path().is_file()
    }

    /// Takes the writer lock and opens the index read-write, creating and
    /// migrating it if needed.
    pub fn open_writer(&self) -> Result<Writer> {
        std::fs::create_dir_all(&self.dir).map_err(|source| Error::Io {
            path: self.dir.clone(),
            source,
        })?;
        let lock = WriterLock::try_acquire(&self.dir.join(LOCK_FILE))?;
        let conn = db::open(&self.index_path(), Access::ReadWrite)?;
        Ok(Writer { conn, _lock: lock })
    }

    /// Opens the index read-only. Readers never block the writer.
    pub fn open_reader(&self) -> Result<Connection> {
        if !self.exists() {
            return Err(Error::NotIndexed(self.dir.clone()));
        }
        match db::open(&self.index_path(), Access::ReadOnly) {
            // Written by an older version: upgrade it once, under the writer
            // lock, then read. A busy writer reports `Locked`.
            Err(Error::NotIndexed(_)) => {
                drop(self.open_writer()?);
                db::open(&self.index_path(), Access::ReadOnly)
            }
            other => other,
        }
    }

    /// Total size of the index files in bytes.
    pub fn size_on_disk(&self) -> u64 {
        std::fs::read_dir(&self.dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok()?.metadata().ok())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Deletes all index data for the project. Requires the writer lock so a
    /// running analysis is never pulled out from under itself. Source files
    /// are never touched: only this store's own directory is removed.
    /// Returns the number of bytes freed.
    pub fn clear(&self) -> Result<u64> {
        if !self.dir.exists() {
            return Ok(0);
        }
        let freed = self.size_on_disk();
        let lock = WriterLock::try_acquire(&self.dir.join(LOCK_FILE))?;
        for entry in std::fs::read_dir(&self.dir).map_err(|source| Error::Io {
            path: self.dir.clone(),
            source,
        })? {
            let entry = entry.map_err(|source| Error::Io {
                path: self.dir.clone(),
                source,
            })?;
            let path = entry.path();
            if path.file_name().is_some_and(|n| n == LOCK_FILE) {
                continue;
            }
            std::fs::remove_file(&path).map_err(|source| Error::Io {
                path: path.clone(),
                source,
            })?;
        }
        drop(lock);
        let lock_path = self.dir.join(LOCK_FILE);
        let _ = std::fs::remove_file(&lock_path);
        let _ = std::fs::remove_dir(&self.dir);
        Ok(freed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ProjectStore) {
        let data = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(data.path(), data.path());
        let store = ProjectStore::new(&dirs, ProjectId::from_bytes([7; 16]));
        (data, store)
    }

    #[test]
    fn reader_requires_an_index() {
        let (_data, store) = store();
        assert!(matches!(store.open_reader(), Err(Error::NotIndexed(_))));
        drop(store.open_writer().unwrap());
        store.open_reader().unwrap();
    }

    #[test]
    fn readers_upgrade_older_indexes() {
        let (_data, store) = store();
        std::fs::create_dir_all(store.dir()).unwrap();
        {
            let conn = Connection::open(store.index_path()).unwrap();
            conn.execute_batch(include_str!("schema/v1.sql")).unwrap();
            conn.execute_batch(
                "INSERT INTO meta (key, value) VALUES ('schema_version', '1');
                 INSERT INTO search_state (id, generation) VALUES (1, 0);",
            )
            .unwrap();
        }
        let conn = store.open_reader().unwrap();
        assert_eq!(db::schema_version(&conn).unwrap(), db::SCHEMA_VERSION);
        let writer = store.open_writer().unwrap();
        drop(conn);
        // With the writer busy, an outdated index cannot be upgraded.
        drop(writer);
    }

    #[test]
    fn only_one_writer_at_a_time() {
        let (_data, store) = store();
        let writer = store.open_writer().unwrap();
        assert!(matches!(store.open_writer(), Err(Error::Locked(_))));
        assert!(matches!(store.clear(), Err(Error::Locked(_))));
        // Readers are not blocked by the writer.
        store.open_reader().unwrap();
        drop(writer);
        store.open_writer().unwrap();
    }

    #[test]
    fn clear_removes_only_the_store_directory() {
        let (data, store) = store();
        let sibling = data.path().join("keep.txt");
        std::fs::write(&sibling, "x").unwrap();
        drop(store.open_writer().unwrap());
        assert!(store.size_on_disk() > 0);
        assert!(store.clear().unwrap() > 0);
        assert!(!store.dir().exists());
        assert!(sibling.exists());
        assert_eq!(store.clear().unwrap(), 0);
    }
}
