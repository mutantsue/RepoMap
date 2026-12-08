//! Persistent desktop preferences: theme, interface scale, and recent
//! projects.
//!
//! Settings live in `desktop.json` in the RepoMap configuration directory.
//! A missing or unreadable file yields the defaults; writes go through a
//! temporary file and a rename so that a crash never leaves a torn file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use eframe::egui;
use serde::{Deserialize, Serialize};

/// Name of the settings file inside the configuration directory.
pub const FILE_NAME: &str = "desktop.json";

/// Most recent projects remembered.
pub const MAX_RECENT: usize = 10;

/// Smallest and largest interface scale accepted.
pub const SCALE_RANGE: (f32, f32) = (0.5, 3.0);

/// Colour scheme preference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow the operating system.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl Theme {
    /// Every choice, in menu order.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// Menu label.
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The matching egui preference.
    pub fn preference(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        }
    }
}

/// User preferences for the desktop application.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Colour scheme.
    pub theme: Theme,
    /// Interface scale on top of the display's own scale factor.
    pub scale: f32,
    /// Recently opened project roots, most recent first.
    pub recent: Vec<PathBuf>,
    /// Width of the navigator panel in points.
    pub navigator_width: f32,
    /// Show the inspector panel.
    pub show_inspector: bool,
    /// Watch the open project and update its index after changes.
    pub watch: bool,
    /// External editor command; empty uses the configuration and
    /// environment.
    pub editor: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            scale: 1.0,
            recent: Vec::new(),
            navigator_width: 220.0,
            show_inspector: true,
            watch: false,
            editor: String::new(),
        }
    }
}

impl Settings {
    /// Loads settings from `path`, falling back to the defaults when the
    /// file is missing or cannot be parsed.
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    /// Writes settings to `path` atomically, creating the directory.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, json)?;
        fs::rename(&temporary, path)
    }

    /// Moves `root` to the front of the recent list.
    pub fn remember(&mut self, root: &Path) {
        self.recent.retain(|known| known != root);
        self.recent.insert(0, root.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }

    /// Drops `root` from the recent list.
    pub fn forget(&mut self, root: &Path) {
        self.recent.retain(|known| known != root);
    }

    /// Clamps values that a hand-edited file may have put out of range.
    fn sanitized(mut self) -> Self {
        self.scale = if self.scale.is_finite() {
            self.scale.clamp(SCALE_RANGE.0, SCALE_RANGE.1)
        } else {
            1.0
        };
        self.navigator_width = if self.navigator_width.is_finite() {
            self.navigator_width.clamp(120.0, 600.0)
        } else {
            220.0
        };
        let mut seen = Vec::with_capacity(self.recent.len());
        for root in self.recent {
            if !seen.contains(&root) {
                seen.push(root);
            }
        }
        seen.truncate(MAX_RECENT);
        self.recent = seen;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_corrupt_files_give_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(Settings::load(&path), Settings::default());
        fs::write(&path, b"{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
    }

    #[test]
    fn round_trips_and_sanitizes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join(FILE_NAME);
        let mut settings = Settings {
            theme: Theme::Dark,
            scale: 1.25,
            ..Settings::default()
        };
        settings.remember(Path::new("/a"));
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        assert!(!path.with_extension("json.tmp").exists());

        fs::write(
            &path,
            br#"{"scale": 40.0, "recent": ["/a", "/a", "/b"], "unknown": 1}"#,
        )
        .unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.scale, SCALE_RANGE.1);
        assert_eq!(loaded.recent, [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(loaded.theme, Theme::System);
    }

    #[test]
    fn recent_projects_are_ordered_and_bounded() {
        let mut settings = Settings::default();
        for index in 0..15 {
            settings.remember(&PathBuf::from(format!("/p{index}")));
        }
        assert_eq!(settings.recent.len(), MAX_RECENT);
        assert_eq!(settings.recent[0], PathBuf::from("/p14"));
        settings.remember(Path::new("/p10"));
        assert_eq!(settings.recent[0], PathBuf::from("/p10"));
        assert_eq!(settings.recent.len(), MAX_RECENT);
        settings.forget(Path::new("/p10"));
        assert_eq!(settings.recent[0], PathBuf::from("/p14"));
    }
}
