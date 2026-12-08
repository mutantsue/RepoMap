//! Configuration: defaults, TOML files, layering, and validation.
//!
//! Layers, from lowest to highest precedence:
//!
//! 1. built-in defaults ([`Config::default`]),
//! 2. the user configuration file (`<config dir>/RepoMap/config.toml`),
//! 3. the project file `repomap.toml`, only if the user created it,
//! 4. an explicit `--config` file,
//! 5. command-line overrides applied by the front end.
//!
//! RepoMap never writes a configuration file into a project on its own.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Name of the optional project configuration file.
pub const PROJECT_CONFIG_FILE: &str = "repomap.toml";

/// Complete configuration. Every section has defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// File discovery.
    pub scan: ScanConfig,
    /// Analysis execution.
    pub analysis: AnalysisConfig,
    /// Index storage.
    pub storage: StorageConfig,
    /// Snapshot history.
    pub history: HistoryConfig,
    /// Graph presentation.
    pub graph: GraphConfig,
    /// AI context builder.
    pub context: ContextConfig,
    /// File watching.
    pub watch: WatchConfig,
    /// Code health thresholds.
    pub metrics: MetricsConfig,
    /// External editor.
    pub editor: EditorConfig,
    /// Privacy guarantees.
    pub privacy: PrivacyConfig,
}

/// `[scan]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScanConfig {
    /// Honour `.gitignore`, `.ignore`, and global Git excludes.
    pub respect_gitignore: bool,
    /// Follow symbolic links. Followed links must stay inside the project.
    pub follow_symlinks: bool,
    /// Files larger than this are skipped with a diagnostic.
    pub max_file_size_mb: u64,
    /// Glob patterns (relative to the project root) that are never scanned.
    pub exclude: Vec<String>,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            follow_symlinks: false,
            max_file_size_mb: 10,
            exclude: DEFAULT_EXCLUDES.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

/// Default exclude patterns: build output, dependencies, and secret files.
pub const DEFAULT_EXCLUDES: &[&str] = &[
    ".git/**",
    "node_modules/**",
    "target/**",
    "dist/**",
    "build/**",
    "vendor/**",
    ".venv/**",
    "**/.env*",
    "**/*.pem",
    "**/*.key",
];

/// `[analysis]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnalysisConfig {
    /// Worker threads; 0 picks a value from the available parallelism.
    pub threads: usize,
    /// Use incremental analysis when a previous snapshot exists.
    pub incremental: bool,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            threads: 0,
            incremental: true,
        }
    }
}

impl AnalysisConfig {
    /// The number of worker threads to use.
    pub fn effective_threads(&self) -> usize {
        if self.threads > 0 {
            self.threads
        } else {
            std::thread::available_parallelism().map_or(1, |n| n.get())
        }
    }
}

/// `[storage]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// Cache size budget in megabytes.
    pub max_cache_size_mb: u64,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            max_cache_size_mb: 4096,
        }
    }
}

/// `[history]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryConfig {
    /// Keep snapshots after each analysis.
    pub enabled: bool,
    /// Local snapshots older than this are eligible for removal.
    pub retention_days: u32,
    /// Maximum number of local snapshots kept.
    pub max_local_snapshots: u32,
    /// Materialize a checkpoint every N snapshots.
    pub checkpoint_interval: u32,
    /// Keep past source text that is not available from Git objects (opt-in).
    pub retain_source: bool,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            retention_days: 30,
            max_local_snapshots: 100,
            checkpoint_interval: 20,
            retain_source: false,
        }
    }
}

/// `[graph]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GraphConfig {
    /// Maximum nodes rendered at once.
    pub max_visible_nodes: usize,
    /// Default traversal depth.
    pub default_depth: u32,
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self {
            max_visible_nodes: 500,
            default_depth: 2,
        }
    }
}

/// `[context]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContextConfig {
    /// Token budget for context bundles (estimated when no tokenizer is used).
    pub max_tokens: usize,
    /// Include related tests.
    pub include_tests: bool,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            max_tokens: 32_000,
            include_tests: true,
        }
    }
}

/// `[watch]` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WatchConfig {
    /// Quiet period after the last file event before an update starts.
    pub debounce_ms: u64,
    /// Longest wait after the first event of a batch, even while events
    /// keep arriving (a long build or checkout still updates eventually).
    pub max_wait_ms: u64,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            debounce_ms: 400,
            max_wait_ms: 5_000,
        }
    }
}

/// `[metrics]` section: when a function is flagged, and how much Git
/// history feeds change frequency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetricsConfig {
    /// A function longer than this many lines is flagged as large.
    pub large_function_lines: u32,
    /// A function with at least this cyclomatic complexity is flagged as
    /// complex.
    pub complex_function: u32,
    /// A function nesting control structures at least this deep is flagged
    /// as deeply nested.
    pub deep_nesting: u32,
    /// Commits read (newest first) to count how often files change; 0
    /// turns change frequency and hotspots off.
    pub history_commits: usize,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            large_function_lines: 60,
            complex_function: 10,
            deep_nesting: 4,
            history_commits: 500,
        }
    }
}

/// `[editor]` section: how "open in editor" starts the user's editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct EditorConfig {
    /// Command line, run without a shell. `{file}`, `{line}`, and
    /// `{column}` are replaced in each argument; without `{file}`, a known
    /// editor (`code`, `subl`, `idea`, `vim`, ...) gets its own line syntax
    /// and any other program gets the file as its last argument. Empty: the
    /// `VISUAL` or `EDITOR` environment variable, else the system's default
    /// application (without a line).
    pub command: String,
}

/// `[privacy]` section. Both values must stay `false`; they exist so that a
/// configuration file can state the guarantee explicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacyConfig {
    /// Telemetry. RepoMap has none; `true` is rejected.
    pub telemetry: bool,
    /// Network access. RepoMap has none; `true` is rejected.
    pub network_access: bool,
}

impl Config {
    /// Parses a configuration document. Missing values take their defaults.
    pub fn from_toml_str(text: &str) -> Result<Self> {
        toml::from_str(text).map_err(|e| Error::ConfigParse {
            path: None,
            message: e.to_string(),
        })
    }

    /// Loads a single configuration file.
    pub fn from_file(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        toml::from_str(&text).map_err(|e| Error::ConfigParse {
            path: Some(path.to_path_buf()),
            message: e.to_string(),
        })
    }

    /// Checks invariants that the type system cannot express.
    pub fn validate(&self) -> Result<()> {
        let mut problems = Vec::new();
        if self.scan.max_file_size_mb == 0 {
            problems.push("scan.max_file_size_mb must be at least 1".to_owned());
        }
        if self.history.checkpoint_interval == 0 {
            problems.push("history.checkpoint_interval must be at least 1".to_owned());
        }
        if self.history.max_local_snapshots == 0 {
            problems.push("history.max_local_snapshots must be at least 1".to_owned());
        }
        if self.graph.max_visible_nodes == 0 {
            problems.push("graph.max_visible_nodes must be at least 1".to_owned());
        }
        if self.context.max_tokens < 256 {
            problems.push("context.max_tokens must be at least 256".to_owned());
        }
        if self.watch.debounce_ms == 0 {
            problems.push("watch.debounce_ms must be at least 1".to_owned());
        }
        if self.watch.max_wait_ms < self.watch.debounce_ms {
            problems.push("watch.max_wait_ms must not be less than watch.debounce_ms".to_owned());
        }
        if self.metrics.large_function_lines == 0
            || self.metrics.complex_function == 0
            || self.metrics.deep_nesting == 0
        {
            problems.push(
                "metrics thresholds (large_function_lines, complex_function, deep_nesting) must be at least 1"
                    .to_owned(),
            );
        }
        if self.privacy.telemetry {
            problems
                .push("privacy.telemetry cannot be enabled: RepoMap has no telemetry".to_owned());
        }
        if self.privacy.network_access {
            problems.push(
                "privacy.network_access cannot be enabled: RepoMap never uses the network"
                    .to_owned(),
            );
        }
        for pattern in &self.scan.exclude {
            if pattern.trim().is_empty() {
                problems.push("scan.exclude contains an empty pattern".to_owned());
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Error::ConfigInvalid(problems))
        }
    }

    /// Maximum file size in bytes.
    pub fn max_file_size_bytes(&self) -> u64 {
        self.scan.max_file_size_mb.saturating_mul(1024 * 1024)
    }

    /// A stable hash of the configuration, recorded with each snapshot so that
    /// results produced under different settings are never mixed silently.
    pub fn fingerprint(&self) -> String {
        // TOML serialization of this struct is deterministic (fields in
        // declaration order), which makes it suitable as hash input.
        let text = toml::to_string(self).unwrap_or_default();
        format!("{:016x}", fnv1a(text.as_bytes()))
    }
}

/// Builds a configuration from layered sources.
#[derive(Debug, Default)]
pub struct ConfigLoader {
    user_file: Option<PathBuf>,
    project_root: Option<PathBuf>,
    explicit_file: Option<PathBuf>,
}

impl ConfigLoader {
    /// Starts with built-in defaults only.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the user configuration file. A missing file is not an error.
    pub fn user_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.user_file = Some(path.into());
        self
    }

    /// Adds `<root>/repomap.toml` if it exists.
    pub fn project_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.project_root = Some(root.into());
        self
    }

    /// Adds an explicitly requested file. A missing file is an error.
    pub fn explicit_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.explicit_file = Some(path.into());
        self
    }

    /// Merges the layers and validates the result. Returns the configuration
    /// and the files that were actually read.
    pub fn load(self) -> Result<(Config, Vec<PathBuf>)> {
        let mut merged = toml::Table::new();
        let mut sources = Vec::new();

        let optional = [
            self.user_file,
            self.project_root.map(|root| root.join(PROJECT_CONFIG_FILE)),
        ];
        for path in optional.into_iter().flatten() {
            if path.is_file() {
                merge_tables(&mut merged, read_table(&path)?);
                sources.push(path);
            }
        }
        if let Some(path) = self.explicit_file {
            merge_tables(&mut merged, read_table(&path)?);
            sources.push(path);
        }

        let config: Config =
            toml::Value::Table(merged)
                .try_into()
                .map_err(|e: toml::de::Error| Error::ConfigParse {
                    path: None,
                    message: e.to_string(),
                })?;
        config.validate()?;
        Ok((config, sources))
    }
}

fn read_table(path: &Path) -> Result<toml::Table> {
    let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    text.parse::<toml::Table>().map_err(|e| Error::ConfigParse {
        path: Some(path.to_path_buf()),
        message: e.to_string(),
    })
}

/// Deep-merges `overlay` into `base`: tables merge key by key, any other
/// value (including arrays) replaces the lower layer.
fn merge_tables(base: &mut toml::Table, overlay: toml::Table) {
    for (key, value) in overlay {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(existing)), toml::Value::Table(incoming)) => {
                merge_tables(existing, incoming);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// 64-bit FNV-1a, used only for short non-cryptographic fingerprints.
pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_documented_example() {
        let example = include_str!("../../../repomap.example.toml");
        let parsed = Config::from_toml_str(example).expect("example parses");
        assert_eq!(parsed, Config::default());
        Config::default().validate().expect("defaults are valid");
    }

    #[test]
    fn partial_files_keep_other_defaults() {
        let config = Config::from_toml_str("[graph]\ndefault_depth = 5\n").unwrap();
        assert_eq!(config.graph.default_depth, 5);
        assert_eq!(config.graph.max_visible_nodes, 500);
        assert_eq!(config.scan, ScanConfig::default());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let err = Config::from_toml_str("[scan]\nfollow_links = true\n").unwrap_err();
        assert!(err.to_string().contains("follow_links"), "{err}");
    }

    #[test]
    fn privacy_cannot_be_weakened() {
        let config = Config::from_toml_str("[privacy]\nnetwork_access = true\n").unwrap();
        let err = config.validate().unwrap_err();
        assert!(err.to_string().contains("network_access"));
    }

    #[test]
    fn layers_merge_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user.toml");
        std::fs::write(
            &user,
            "[graph]\ndefault_depth = 3\nmax_visible_nodes = 100\n",
        )
        .unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            project.join(PROJECT_CONFIG_FILE),
            "[graph]\ndefault_depth = 6\n",
        )
        .unwrap();

        let (config, sources) = ConfigLoader::new()
            .user_file(&user)
            .project_root(&project)
            .load()
            .unwrap();
        assert_eq!(config.graph.default_depth, 6);
        assert_eq!(config.graph.max_visible_nodes, 100);
        assert_eq!(sources.len(), 2);
    }

    #[test]
    fn missing_optional_layers_are_ignored_but_explicit_ones_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let (config, sources) = ConfigLoader::new()
            .user_file(dir.path().join("absent.toml"))
            .project_root(dir.path())
            .load()
            .unwrap();
        assert_eq!(config, Config::default());
        assert!(sources.is_empty());

        let err = ConfigLoader::new()
            .explicit_file(dir.path().join("absent.toml"))
            .load();
        assert!(err.is_err());
    }

    #[test]
    fn fingerprint_changes_with_settings() {
        let a = Config::default();
        let mut b = Config::default();
        b.scan.follow_symlinks = true;
        assert_eq!(a.fingerprint(), Config::default().fingerprint());
        assert_ne!(a.fingerprint(), b.fingerprint());
    }
}
