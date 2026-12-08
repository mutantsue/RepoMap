//! Environment checks reported by `repomap doctor`.
//!
//! Doctor only inspects; it never changes files and never runs external
//! programs.

use std::path::Path;

use repomap_core::{AppDirs, ConfigLoader, Language};
use serde::Serialize;

/// Result of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    /// Everything is fine.
    Ok,
    /// Works, but something deserves attention.
    Warn,
    /// RepoMap cannot work correctly.
    Fail,
}

/// One environment check.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// Short name.
    pub name: String,
    /// Outcome.
    pub status: CheckStatus,
    /// Details for the user.
    pub detail: String,
}

/// Support status of one language in this build.
#[derive(Debug, Clone, Serialize)]
pub struct LanguageStatus {
    /// Language identifier.
    pub language: &'static str,
    /// Support priority.
    pub priority: String,
    /// Analysis level available in this build (`L1` when only files are identified).
    pub available_level: String,
    /// Target level from the roadmap.
    pub target_level: String,
}

/// Full doctor report.
#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    /// RepoMap version.
    pub version: &'static str,
    /// Operating system and architecture.
    pub platform: String,
    /// Individual checks.
    pub checks: Vec<Check>,
    /// Language support in this build.
    pub languages: Vec<LanguageStatus>,
}

impl DoctorReport {
    /// True when no check failed.
    pub fn healthy(&self) -> bool {
        self.checks.iter().all(|c| c.status != CheckStatus::Fail)
    }
}

/// Runs all checks.
pub fn run(
    dirs: &AppDirs,
    available_level: impl Fn(Language) -> repomap_core::AnalysisLevel,
) -> DoctorReport {
    let mut checks = Vec::new();

    checks.push(dir_check("data directory", dirs.data_dir()));
    checks.push(
        match ConfigLoader::new()
            .user_file(dirs.user_config_file())
            .load()
        {
            Ok((_, sources)) if sources.is_empty() => Check {
                name: "user configuration".into(),
                status: CheckStatus::Ok,
                detail: format!(
                    "not present (defaults apply): {}",
                    dirs.user_config_file().display()
                ),
            },
            Ok(_) => Check {
                name: "user configuration".into(),
                status: CheckStatus::Ok,
                detail: format!("valid: {}", dirs.user_config_file().display()),
            },
            Err(err) => Check {
                name: "user configuration".into(),
                status: CheckStatus::Fail,
                detail: err.to_string(),
            },
        },
    );

    let fts5 = rusqlite::Connection::open_in_memory()
        .and_then(|c| c.execute_batch("CREATE VIRTUAL TABLE t USING fts5(x)"));
    checks.push(Check {
        name: "sqlite".into(),
        status: if fts5.is_ok() {
            CheckStatus::Ok
        } else {
            CheckStatus::Fail
        },
        detail: match fts5 {
            Ok(()) => format!("SQLite {} with FTS5", rusqlite::version()),
            Err(err) => format!("SQLite {} without FTS5: {err}", rusqlite::version()),
        },
    });

    checks.push(Check {
        name: "parallelism".into(),
        status: CheckStatus::Ok,
        detail: format!(
            "{} worker threads available",
            std::thread::available_parallelism().map_or(1, |n| n.get())
        ),
    });

    checks.push(Check {
        name: "network".into(),
        status: CheckStatus::Ok,
        detail: "disabled by design: this build contains no network client".into(),
    });

    let languages = Language::ALL
        .iter()
        .map(|lang| LanguageStatus {
            language: lang.as_str(),
            priority: format!("{:?}", lang.priority()),
            available_level: available_level(*lang).to_string(),
            target_level: lang.target_level().to_string(),
        })
        .collect();

    DoctorReport {
        version: repomap_core::VERSION,
        platform: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        checks,
        languages,
    }
}

fn dir_check(name: &str, dir: &Path) -> Check {
    if !dir.exists() {
        // Probe the nearest existing ancestor without creating anything.
        let writable = dir
            .ancestors()
            .find(|a| a.exists())
            .and_then(|a| std::fs::metadata(a).ok())
            .is_some_and(|m| !m.permissions().readonly());
        return Check {
            name: name.into(),
            status: if writable {
                CheckStatus::Ok
            } else {
                CheckStatus::Fail
            },
            detail: format!("{} (will be created on first index)", dir.display()),
        };
    }
    let readonly = std::fs::metadata(dir)
        .map(|m| m.permissions().readonly())
        .unwrap_or(true);
    Check {
        name: name.into(),
        status: if readonly {
            CheckStatus::Fail
        } else {
            CheckStatus::Ok
        },
        detail: if readonly {
            format!("{} is not writable", dir.display())
        } else {
            dir.display().to_string()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn healthy_environment_passes() {
        let data = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(data.path(), data.path());
        let report = run(&dirs, |_| repomap_core::AnalysisLevel::File);
        assert!(report.healthy(), "{:?}", report.checks);
        assert_eq!(report.languages.len(), Language::ALL.len());
    }

    #[test]
    fn invalid_user_config_fails() {
        let data = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(data.path(), data.path());
        std::fs::write(dirs.user_config_file(), "[privacy]\ntelemetry = true\n").unwrap();
        let report = run(&dirs, |_| repomap_core::AnalysisLevel::File);
        assert!(!report.healthy());
    }
}
