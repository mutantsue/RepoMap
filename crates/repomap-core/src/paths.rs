//! Platform data and configuration locations.
//!
//! | OS | Data directory |
//! |---|---|
//! | Windows | `%LOCALAPPDATA%\RepoMap` |
//! | macOS | `~/Library/Application Support/RepoMap` |
//! | Linux | `$XDG_DATA_HOME/RepoMap` or `~/.local/share/RepoMap` |
//!
//! `REPOMAP_DATA_DIR` and `REPOMAP_CONFIG_DIR` override the defaults, which is
//! useful for portable installs and tests.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

const APP_DIR: &str = "RepoMap";

/// Resolved application directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    data: PathBuf,
    config: PathBuf,
}

impl AppDirs {
    /// Resolves directories from the environment and platform conventions.
    pub fn from_env() -> Result<Self> {
        let base = directories::BaseDirs::new();
        let data = match std::env::var_os("REPOMAP_DATA_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => base
                .as_ref()
                .ok_or(Error::NoDataDir)?
                .data_local_dir()
                .join(APP_DIR),
        };
        let config = match std::env::var_os("REPOMAP_CONFIG_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => base
                .as_ref()
                .map_or_else(|| data.clone(), |b| b.config_dir().join(APP_DIR)),
        };
        Ok(Self { data, config })
    }

    /// Uses explicit directories.
    pub fn new(data: impl Into<PathBuf>, config: impl Into<PathBuf>) -> Self {
        Self {
            data: data.into(),
            config: config.into(),
        }
    }

    /// Root of all index data.
    pub fn data_dir(&self) -> &Path {
        &self.data
    }

    /// Directory holding the user configuration file.
    pub fn config_dir(&self) -> &Path {
        &self.config
    }

    /// The user configuration file.
    pub fn user_config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    /// Directory holding one subdirectory per indexed project.
    pub fn projects_dir(&self) -> PathBuf {
        self.data.join("projects")
    }

    /// The registry of known projects (recent projects, root paths).
    pub fn registry_file(&self) -> PathBuf {
        self.data.join("projects.sqlite")
    }
}

/// Canonicalizes a project root and checks that it is a readable directory.
pub fn canonical_root(path: &Path) -> Result<PathBuf> {
    let canonical = dunce_canonicalize(path)?;
    if !canonical.is_dir() {
        return Err(Error::InvalidRoot {
            path: path.to_path_buf(),
            reason: "not a directory".into(),
        });
    }
    Ok(canonical)
}

/// Canonicalizes any existing path, without the Windows verbatim prefix
/// when the plain form is valid.
pub fn canonical_path(path: &Path) -> Result<PathBuf> {
    dunce_canonicalize(path)
}

/// Canonicalizes without the Windows `\\?\` prefix when the plain form is
/// valid, so that paths shown to users and passed to editors look normal.
fn dunce_canonicalize(path: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut components = canonical.components();
        if let Some(Component::Prefix(prefix)) = components.next() {
            if let Prefix::VerbatimDisk(drive) = prefix.kind() {
                let rest: PathBuf = components.collect();
                let plain = PathBuf::from(format!("{}:\\", drive as char)).join(rest);
                // Long paths need the verbatim form.
                if plain.as_os_str().len() < 260 {
                    return Ok(plain);
                }
            }
        }
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_dirs_derive_child_paths() {
        let dirs = AppDirs::new("/data/RepoMap", "/config/RepoMap");
        assert_eq!(dirs.projects_dir(), Path::new("/data/RepoMap/projects"));
        assert_eq!(
            dirs.user_config_file(),
            Path::new("/config/RepoMap/config.toml")
        );
        assert_eq!(
            dirs.registry_file(),
            Path::new("/data/RepoMap/projects.sqlite")
        );
    }

    #[test]
    fn canonical_root_rejects_files_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(canonical_root(dir.path()).is_ok());
        assert!(canonical_root(&file).is_err());
        assert!(canonical_root(&dir.path().join("missing")).is_err());
    }
}
