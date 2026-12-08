//! Opening databases, connection settings, and schema migrations.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::error::{Error, Result};

/// Ordered schema migrations. Index `i` upgrades version `i` to `i + 1`.
const MIGRATIONS: &[&str] = &[include_str!("schema/v1.sql"), include_str!("schema/v2.sql")];

/// Newest schema version this build understands.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// How a database is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read and write; migrations are applied.
    ReadWrite,
    /// Read only; the schema must already be current.
    ReadOnly,
}

/// Opens a project index database, applying pragmas and migrations.
pub fn open(path: &Path, access: Access) -> Result<Connection> {
    let flags = match access {
        Access::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
    } | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(path, flags)?;
    configure(&conn, access)?;
    match access {
        Access::ReadWrite => migrate(&conn)?,
        Access::ReadOnly => {
            let version = schema_version(&conn)?;
            if version > SCHEMA_VERSION {
                return Err(Error::SchemaTooNew {
                    found: version,
                    supported: SCHEMA_VERSION,
                });
            }
            if version < SCHEMA_VERSION {
                return Err(Error::NotIndexed(path.to_path_buf()));
            }
        }
    }
    Ok(conn)
}

/// Opens a migrated in-memory database (tests and scratch work).
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure(&conn, Access::ReadWrite)?;
    migrate(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection, access: Access) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    if access == Access::ReadWrite {
        // `journal_mode` returns the resulting mode; in-memory databases
        // report "memory", which is fine.
        let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(())
}

/// Reads the schema version (0 for an empty database).
pub fn schema_version(conn: &Connection) -> Result<u32> {
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
        [],
        |r| r.get(0),
    )?;
    if !has_meta {
        return Ok(0);
    }
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    value
        .map(|v| {
            v.parse::<u32>()
                .map_err(|_| Error::Corrupt(format!("bad schema_version `{v}`")))
        })
        .transpose()
        .map(|v| v.unwrap_or(0))
}

/// Applies pending migrations in one transaction each.
pub fn migrate(conn: &Connection) -> Result<()> {
    let current = schema_version(conn)?;
    if current > SCHEMA_VERSION {
        return Err(Error::SchemaTooNew {
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let target = index as u32 + 1;
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![target.to_string()],
        )?;
        if target == 1 {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('created_with', ?1)",
                params![repomap_core::VERSION],
            )?;
            tx.execute(
                "INSERT INTO search_state (id, generation) VALUES (1, 0)",
                [],
            )?;
        }
        tx.commit()?;
    }
    Ok(())
}

/// Reads a `meta` value.
pub fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

/// Writes a `meta` value.
pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Milliseconds since the Unix epoch.
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_empty_database_to_current_version() {
        let conn = open_in_memory().unwrap();
        assert_eq!(schema_version(&conn).unwrap(), SCHEMA_VERSION);
        assert_eq!(
            meta_get(&conn, "created_with").unwrap().as_deref(),
            Some(repomap_core::VERSION)
        );
        // Running migrations again is a no-op.
        migrate(&conn).unwrap();
    }

    #[test]
    fn fts5_is_available() {
        let conn = open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO search_docs (name, qualified_name, path, kind, terms, entity_id)
             VALUES ('AuthService', 'app.auth.AuthService', 'src/auth.ts', 'class',
                     'app auth auth service', 1)",
            [],
        )
        .unwrap();
        let hits: i64 = conn
            .query_row(
                "SELECT count(*) FROM search_docs WHERE search_docs MATCH 'auth*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        {
            let conn = open(&path, Access::ReadWrite).unwrap();
            meta_set(&conn, "schema_version", "999").unwrap();
        }
        assert!(matches!(
            open(&path, Access::ReadWrite),
            Err(Error::SchemaTooNew { found: 999, .. })
        ));
        assert!(matches!(
            open(&path, Access::ReadOnly),
            Err(Error::SchemaTooNew { .. })
        ));
    }

    #[test]
    fn uses_wal_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("index.sqlite"), Access::ReadWrite).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn check_constraints_reject_unknown_kinds() {
        let conn = open_in_memory().unwrap();
        let err = conn.execute(
            "INSERT INTO entities (kind, first_snapshot_id) VALUES ('galaxy', 1)",
            [],
        );
        assert!(err.is_err());
    }
}
