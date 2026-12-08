//! Lossless storage of file system paths.
//!
//! Paths are identities only through their raw OS representation: bytes on
//! Unix, UTF-16 code units (little endian) on Windows. A lossy UTF-8 form is
//! stored alongside for display and search.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;

/// Encodes a path into its raw, lossless byte form.
pub fn path_to_raw(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.to_string_lossy().as_bytes().to_vec()
    }
}

/// Decodes a raw byte form produced by [`path_to_raw`] on the same platform.
pub fn raw_to_path(raw: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(raw))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let wide: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        PathBuf::from(std::ffi::OsString::from_wide(&wide))
    }
    #[cfg(not(any(unix, windows)))]
    {
        PathBuf::from(String::from_utf8_lossy(raw).into_owned())
    }
}

/// Display form with `/` separators, used in output and search.
pub fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '\\' {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// Returns the id of `path` in the `paths` table, inserting it if needed.
pub fn intern(conn: &Connection, path: &Path) -> Result<i64> {
    let raw = path_to_raw(path);
    if let Some(id) = conn
        .query_row("SELECT id FROM paths WHERE raw = ?1", [&raw], |r| r.get(0))
        .optional()?
    {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO paths (raw, display) VALUES (?1, ?2)",
        params![raw, display_path(path)],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Looks up a path id without inserting.
pub fn lookup(conn: &Connection, path: &Path) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM paths WHERE raw = ?1",
            [path_to_raw(path)],
            |r| r.get(0),
        )
        .optional()?)
}

/// Loads a path by id.
pub fn load(conn: &Connection, id: i64) -> Result<Option<PathBuf>> {
    Ok(conn
        .query_row("SELECT raw FROM paths WHERE id = ?1", [id], |r| {
            r.get::<_, Vec<u8>>(0)
        })
        .optional()?
        .map(|raw| raw_to_path(&raw)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_round_trip_preserves_paths() {
        for p in ["src/main.rs", "소스/모듈 파일.py", "a b/c.ts"] {
            let path = PathBuf::from(p);
            assert_eq!(raw_to_path(&path_to_raw(&path)), path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_keep_their_identity() {
        use std::os::unix::ffi::OsStrExt;
        let a = PathBuf::from(std::ffi::OsStr::from_bytes(b"caf\xe9.rs"));
        let b = PathBuf::from(std::ffi::OsStr::from_bytes(b"caf\xe8.rs"));
        let conn = crate::db::open_in_memory().unwrap();
        let ia = intern(&conn, &a).unwrap();
        let ib = intern(&conn, &b).unwrap();
        assert_ne!(
            ia, ib,
            "lossy display forms are equal but identities differ"
        );
        assert_eq!(load(&conn, ia).unwrap(), Some(a));
    }

    #[test]
    fn interning_is_idempotent() {
        let conn = crate::db::open_in_memory().unwrap();
        let p = Path::new("src/lib.rs");
        let id = intern(&conn, p).unwrap();
        assert_eq!(intern(&conn, p).unwrap(), id);
        assert_eq!(lookup(&conn, p).unwrap(), Some(id));
        assert_eq!(lookup(&conn, Path::new("missing")).unwrap(), None);
    }
}
