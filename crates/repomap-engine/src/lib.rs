//! Application services shared by every RepoMap front end.
//!
//! The CLI, the desktop app, and any future integration (such as an MCP
//! server over stdio) call this crate instead of the lower layers directly.
//! It owns project lifecycle, background tasks with progress and
//! cancellation, the query API, the AI context builder, exporters, and file
//! watching. See ADR-0002 for why this crate exists.

pub mod doctor;
pub mod error;
pub mod project;

use std::path::{Path, PathBuf};

use repomap_core::scan::{ScanReport, Scanner};
use repomap_core::{AnalysisLevel, AppDirs, CancellationToken, Config, ConfigLoader, Language};

pub use error::{Error, ErrorKind, Result};

/// Entry point for all application services.
#[derive(Debug, Clone)]
pub struct Engine {
    dirs: AppDirs,
}

impl Engine {
    /// Uses the platform data and configuration directories.
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            dirs: AppDirs::from_env()?,
        })
    }

    /// Uses explicit directories.
    pub fn with_dirs(dirs: AppDirs) -> Self {
        Self { dirs }
    }

    /// Application directories in use.
    pub fn dirs(&self) -> &AppDirs {
        &self.dirs
    }

    /// Loads the layered configuration for an optional project root.
    pub fn load_config(
        &self,
        root: Option<&Path>,
        explicit: Option<&Path>,
    ) -> Result<(Config, Vec<PathBuf>)> {
        let mut loader = ConfigLoader::new().user_file(self.dirs.user_config_file());
        if let Some(root) = root {
            loader = loader.project_root(root);
        }
        if let Some(file) = explicit {
            loader = loader.explicit_file(file);
        }
        Ok(loader.load()?)
    }

    /// Scans a project without writing an index.
    pub fn scan(
        &self,
        root: &Path,
        config: &Config,
        cancel: &CancellationToken,
    ) -> Result<ScanReport> {
        let root = project::resolve_root(root)?;
        let report = Scanner::new(&root, config)?
            .with_cancel(cancel.clone())
            .scan();
        if report.cancelled {
            return Err(Error::Cancelled);
        }
        Ok(report)
    }

    /// Reports the index status of a project.
    pub fn info(&self, root: &Path) -> Result<project::ProjectInfo> {
        project::info(&self.dirs, root)
    }

    /// Deletes a project's index data.
    pub fn clear_cache(&self, root: &Path) -> Result<project::ClearOutcome> {
        project::clear_cache(&self.dirs, root)
    }

    /// Checks the environment.
    pub fn doctor(&self) -> doctor::DoctorReport {
        doctor::run(&self.dirs, Self::available_level)
    }

    /// The analysis level this build provides for a language.
    pub fn available_level(language: Language) -> AnalysisLevel {
        repomap_analysis::available_level(language)
    }
}
