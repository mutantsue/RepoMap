//! Repository scanner.
//!
//! Discovers the files that RepoMap may analyze, applying, in order:
//!
//! 1. `.gitignore` / `.ignore` / global Git excludes (when enabled) and
//!    `.repomapignore` (always),
//! 2. configured exclude globs (pruning whole directories where possible),
//! 3. built-in secret patterns, which cannot be disabled,
//! 4. the symlink policy: links are not followed by default; followed links
//!    must resolve inside the project root, and loops are detected,
//! 5. the file size limit,
//! 6. binary detection (known extensions, then a NUL byte in the first 8 KiB).
//!
//! The walk runs in parallel and streams entries to the caller through a
//! bounded channel, so memory use does not grow with repository size.
//! Problems such as permission errors become [`Skipped`] records, never
//! failures. Files are only ever opened read-only.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::{WalkBuilder, WalkState};
use serde::Serialize;

use crate::budget::CancellationToken;
use crate::config::Config;
use crate::diagnostic::Diagnostic;
use crate::error::{Error, Result};
use crate::language::Language;
use crate::paths::canonical_root;
use crate::source::looks_binary;

/// Name of the RepoMap-specific ignore file.
pub const REPOMAP_IGNORE_FILE: &str = ".repomapignore";

/// Secret file patterns that are always excluded, whatever the configuration.
pub const SECRET_PATTERNS: &[&str] = &[
    "**/.env",
    "**/.env.*",
    "**/*.pem",
    "**/*.key",
    "**/*.p12",
    "**/*.pfx",
    "**/*.jks",
    "**/*.keystore",
    "**/id_rsa*",
    "**/id_dsa*",
    "**/id_ecdsa*",
    "**/id_ed25519*",
    "**/.netrc",
    "**/.pgpass",
    "**/.npmrc",
    "**/.pypirc",
];

/// Extensions treated as binary without reading the file.
const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "bmp", "ico", "icns", "webp", "tiff", "psd", "pdf", "zip", "gz",
    "tgz", "bz2", "xz", "zst", "7z", "rar", "jar", "war", "class", "exe", "dll", "so", "dylib",
    "a", "lib", "o", "obj", "pdb", "wasm", "bin", "dat", "db", "sqlite", "mp3", "mp4", "mov",
    "avi", "wav", "flac", "ogg", "ttf", "otf", "woff", "woff2", "eot", "pyc", "pyo",
];

const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const CHANNEL_CAPACITY: usize = 1024;

/// A file accepted for analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileEntry {
    /// Path relative to the project root, using OS separators.
    pub path: PathBuf,
    /// Absolute path used for reading.
    #[serde(skip)]
    pub abs_path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// Last modification time, when the file system reports one.
    #[serde(skip)]
    pub modified: Option<SystemTime>,
    /// Detected language, if any.
    pub language: Option<Language>,
}

/// Why a path was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkipReason {
    /// Matched a built-in secret pattern.
    Secret,
    /// Matched a configured exclude pattern.
    Excluded,
    /// Larger than the configured limit.
    TooLarge,
    /// Binary content.
    Binary,
    /// A symbolic link that is not followed by policy.
    Symlink,
    /// A followed link resolved outside the project root.
    SymlinkEscape,
    /// A followed link created a directory loop.
    SymlinkLoop,
    /// Permission denied.
    PermissionDenied,
    /// Any other I/O failure.
    Unreadable,
}

impl SkipReason {
    /// Stable diagnostic code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Secret => "secret-file",
            Self::Excluded => "excluded",
            Self::TooLarge => "file-too-large",
            Self::Binary => "binary-file",
            Self::Symlink => "symlink-not-followed",
            Self::SymlinkEscape => "symlink-escape",
            Self::SymlinkLoop => "symlink-loop",
            Self::PermissionDenied => "permission-denied",
            Self::Unreadable => "unreadable",
        }
    }
}

/// A path that was not accepted, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    /// Path relative to the root when possible.
    pub path: PathBuf,
    /// Reason.
    pub reason: SkipReason,
}

impl Skipped {
    /// Converts to a diagnostic. Messages contain no file content.
    pub fn to_diagnostic(&self) -> Diagnostic {
        let message = match self.reason {
            SkipReason::Secret => "excluded as a likely secret file",
            SkipReason::Excluded => "excluded by configuration",
            SkipReason::TooLarge => "larger than scan.max_file_size_mb",
            SkipReason::Binary => "binary content",
            SkipReason::Symlink => "symbolic link not followed (scan.follow_symlinks = false)",
            SkipReason::SymlinkEscape => "symbolic link resolves outside the project",
            SkipReason::SymlinkLoop => "symbolic link creates a directory loop",
            SkipReason::PermissionDenied => "permission denied",
            SkipReason::Unreadable => "could not be read",
        };
        let diag = match self.reason {
            SkipReason::PermissionDenied | SkipReason::Unreadable | SkipReason::SymlinkLoop => {
                Diagnostic::warning(self.reason.code(), message)
            }
            _ => Diagnostic::info(self.reason.code(), message),
        };
        diag.with_path(&self.path)
    }
}

/// One item produced by the scanner.
#[derive(Debug, Clone)]
pub enum ScanEvent {
    /// A file accepted for analysis.
    File(FileEntry),
    /// A path that was skipped.
    Skipped(Skipped),
}

/// Collected scan results, sorted by path.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanReport {
    /// Canonical project root.
    pub root: PathBuf,
    /// Accepted files.
    pub files: Vec<FileEntry>,
    /// Skipped paths.
    pub skipped: Vec<Skipped>,
    /// True when the scan stopped early because of cancellation.
    pub cancelled: bool,
}

impl ScanReport {
    /// Total size of accepted files.
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Number of accepted files per language (`None` for unrecognized files).
    pub fn files_by_language(&self) -> BTreeMap<Option<Language>, usize> {
        let mut counts = BTreeMap::new();
        for file in &self.files {
            *counts.entry(file.language).or_insert(0) += 1;
        }
        counts
    }

    /// Number of skipped paths per reason.
    pub fn skipped_by_reason(&self) -> BTreeMap<SkipReason, usize> {
        let mut counts = BTreeMap::new();
        for skipped in &self.skipped {
            *counts.entry(skipped.reason).or_insert(0) += 1;
        }
        counts
    }
}

/// Configured repository scanner.
#[derive(Debug, Clone)]
pub struct Scanner {
    root: PathBuf,
    respect_gitignore: bool,
    follow_symlinks: bool,
    max_file_size: u64,
    threads: usize,
    rules: Arc<Rules>,
    cancel: CancellationToken,
}

#[derive(Debug)]
struct Rules {
    exclude_files: GlobSet,
    exclude_dirs: GlobSet,
    secrets: GlobSet,
}

impl Scanner {
    /// Prepares a scanner for `root` with the given configuration.
    pub fn new(root: &Path, config: &Config) -> Result<Self> {
        let root = canonical_root(root)?;
        let rules = Rules::build(&config.scan.exclude)?;
        Ok(Self {
            root,
            respect_gitignore: config.scan.respect_gitignore,
            follow_symlinks: config.scan.follow_symlinks,
            max_file_size: config.max_file_size_bytes(),
            threads: config.analysis.effective_threads(),
            rules: Arc::new(rules),
            cancel: CancellationToken::new(),
        })
    }

    /// Uses the given cancellation token.
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// The canonical root being scanned.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Streams scan events to `sink` on the calling thread. Returning
    /// `ControlFlow::Break` from the sink stops the walk. Returns `false` when
    /// the scan stopped early (cancelled or broken by the sink).
    pub fn stream(&self, mut sink: impl FnMut(ScanEvent) -> ControlFlow<()>) -> bool {
        let (tx, rx) = mpsc::sync_channel::<ScanEvent>(CHANNEL_CAPACITY);
        let stop = CancellationToken::new();
        let mut completed = true;
        let pruned = Arc::new(Mutex::new(Vec::new()));

        std::thread::scope(|scope| {
            let walker = self.walk_builder(Arc::clone(&pruned)).build_parallel();
            let stop_walk = stop.clone();
            scope.spawn(move || {
                walker.run(|| {
                    let tx = tx.clone();
                    let stop = stop_walk.clone();
                    Box::new(move |result| {
                        if stop.is_cancelled() || self.cancel.is_cancelled() {
                            return WalkState::Quit;
                        }
                        match self.classify(result) {
                            Some(event) => {
                                if tx.send(event).is_err() {
                                    return WalkState::Quit;
                                }
                                WalkState::Continue
                            }
                            None => WalkState::Continue,
                        }
                    })
                });
            });

            for event in rx {
                if self.cancel.is_cancelled() {
                    completed = false;
                    stop.cancel();
                    break;
                }
                if sink(event).is_break() {
                    completed = false;
                    stop.cancel();
                    break;
                }
            }
        });
        if completed {
            let pruned = std::mem::take(&mut *pruned.lock().unwrap_or_else(|e| e.into_inner()));
            for skipped in pruned {
                if sink(ScanEvent::Skipped(skipped)).is_break() {
                    completed = false;
                    break;
                }
            }
        }
        completed && !self.cancel.is_cancelled()
    }

    /// Runs the scan and collects a sorted report.
    pub fn scan(&self) -> ScanReport {
        let mut report = ScanReport {
            root: self.root.clone(),
            ..ScanReport::default()
        };
        let completed = self.stream(|event| {
            match event {
                ScanEvent::File(file) => report.files.push(file),
                ScanEvent::Skipped(skipped) => report.skipped.push(skipped),
            }
            ControlFlow::Continue(())
        });
        report.cancelled = !completed;
        report.files.sort_by(|a, b| a.path.cmp(&b.path));
        report
            .skipped
            .sort_by(|a, b| a.path.cmp(&b.path).then(a.reason.cmp(&b.reason)));
        report
    }

    /// Applies the scan rules to a file that is not read from the file
    /// system, such as a blob of a past Git commit. `rel` is relative to the
    /// root. Git ignore files do not apply (committed files are tracked);
    /// `.repomapignore` files of the same tree apply through
    /// [`TreeIgnores`]. Committed files are analyzed unless ignored that way,
    /// excluded, secret, too large, or binary.
    pub fn check_blob(
        &self,
        rel: &Path,
        bytes: &[u8],
    ) -> std::result::Result<FileEntry, SkipReason> {
        let excluded_dir = rel
            .ancestors()
            .skip(1)
            .filter(|a| !a.as_os_str().is_empty())
            .any(|a| self.rules.exclude_dirs.is_match(a));
        if self.rules.secrets.is_match(rel) {
            return Err(SkipReason::Secret);
        }
        if excluded_dir || self.rules.exclude_files.is_match(rel) {
            return Err(SkipReason::Excluded);
        }
        let size = bytes.len() as u64;
        if size > self.max_file_size {
            return Err(SkipReason::TooLarge);
        }
        if has_binary_extension(rel) || looks_binary(&bytes[..bytes.len().min(BINARY_SNIFF_BYTES)])
        {
            return Err(SkipReason::Binary);
        }
        Ok(FileEntry {
            language: Language::from_path(rel),
            path: rel.to_path_buf(),
            abs_path: self.root.join(rel),
            size,
            modified: None,
        })
    }

    fn walk_builder(&self, pruned: Arc<Mutex<Vec<Skipped>>>) -> WalkBuilder {
        let mut builder = WalkBuilder::new(&self.root);
        builder
            .hidden(false)
            .parents(self.respect_gitignore)
            .git_ignore(self.respect_gitignore)
            .git_global(self.respect_gitignore)
            .git_exclude(self.respect_gitignore)
            .ignore(self.respect_gitignore)
            .require_git(false)
            .follow_links(self.follow_symlinks)
            .threads(self.threads)
            .add_custom_ignore_filename(REPOMAP_IGNORE_FILE);

        let root = self.root.clone();
        let rules = Arc::clone(&self.rules);
        let follow = self.follow_symlinks;
        builder.filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            // Prune followed links that resolve outside the root before the
            // walker descends into them.
            if follow && entry.path_is_symlink() && !link_stays_inside(entry.path(), &root) {
                let rel = entry.path().strip_prefix(&root).unwrap_or(entry.path());
                pruned
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(Skipped {
                        path: rel.to_path_buf(),
                        reason: SkipReason::SymlinkEscape,
                    });
                return false;
            }
            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            if !is_dir {
                return true;
            }
            match entry.path().strip_prefix(&root) {
                Ok(rel) => !rules.exclude_dirs.is_match(rel),
                Err(_) => true,
            }
        });
        builder
    }

    fn classify(
        &self,
        result: std::result::Result<ignore::DirEntry, ignore::Error>,
    ) -> Option<ScanEvent> {
        let entry = match result {
            Ok(entry) => entry,
            Err(err) => return Some(ScanEvent::Skipped(self.skip_from_error(&err))),
        };
        if entry.depth() == 0 {
            return None;
        }
        let abs = entry.path();
        let rel = abs.strip_prefix(&self.root).unwrap_or(abs).to_path_buf();
        let skip = |reason| {
            Some(ScanEvent::Skipped(Skipped {
                path: rel.clone(),
                reason,
            }))
        };

        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            // Only reached when links are not followed.
            return skip(SkipReason::Symlink);
        }
        if file_type.is_dir() || !file_type.is_file() {
            return None;
        }
        if self.rules.secrets.is_match(&rel) {
            return skip(SkipReason::Secret);
        }
        if self.rules.exclude_files.is_match(&rel) {
            return skip(SkipReason::Excluded);
        }

        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(err) => return skip(reason_for_io(err.io_error())),
        };
        let size = metadata.len();
        if size > self.max_file_size {
            return skip(SkipReason::TooLarge);
        }
        if has_binary_extension(&rel) {
            return skip(SkipReason::Binary);
        }
        match sniff_binary(abs) {
            Ok(true) => return skip(SkipReason::Binary),
            Ok(false) => {}
            Err(err) => return skip(reason_for_io(Some(&err))),
        }

        Some(ScanEvent::File(FileEntry {
            language: Language::from_path(&rel),
            path: rel,
            abs_path: abs.to_path_buf(),
            size,
            modified: metadata.modified().ok(),
        }))
    }

    fn skip_from_error(&self, err: &ignore::Error) -> Skipped {
        let (path, is_loop) = error_details(err);
        let path = path
            .map(|p| p.strip_prefix(&self.root).unwrap_or(&p).to_path_buf())
            .unwrap_or_default();
        let reason = if is_loop {
            SkipReason::SymlinkLoop
        } else {
            reason_for_io(err.io_error())
        };
        Skipped { path, reason }
    }
}

fn link_stays_inside(path: &Path, root: &Path) -> bool {
    std::fs::canonicalize(path)
        .map(|target| target.starts_with(root) || canonical_eq_prefix(&target, root))
        .unwrap_or(false)
}

/// On Windows `canonicalize` returns verbatim paths while the root may not
/// be; compare without the prefix.
fn canonical_eq_prefix(target: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let strip = |p: &Path| {
            p.to_string_lossy()
                .trim_start_matches(r"\\?\")
                .to_lowercase()
        };
        strip(target).starts_with(&strip(root))
    }
    #[cfg(not(windows))]
    {
        let _ = (target, root);
        false
    }
}

fn error_details(err: &ignore::Error) -> (Option<PathBuf>, bool) {
    match err {
        ignore::Error::WithPath { path, err } => {
            let (inner, is_loop) = error_details(err);
            (inner.or_else(|| Some(path.clone())), is_loop)
        }
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            error_details(err)
        }
        ignore::Error::Loop { child, .. } => (Some(child.clone()), true),
        ignore::Error::Partial(errors) => errors.first().map_or((None, false), error_details),
        _ => (None, false),
    }
}

fn reason_for_io(err: Option<&std::io::Error>) -> SkipReason {
    match err.map(std::io::Error::kind) {
        Some(std::io::ErrorKind::PermissionDenied) => SkipReason::PermissionDenied,
        _ => SkipReason::Unreadable,
    }
}

fn has_binary_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            BINARY_EXTENSIONS
                .iter()
                .any(|b| b.eq_ignore_ascii_case(ext))
        })
}

fn sniff_binary(path: &Path) -> std::io::Result<bool> {
    let mut file = File::open(path)?;
    let mut buffer = [0u8; BINARY_SNIFF_BYTES];
    let mut filled = 0;
    while filled < buffer.len() {
        let read = file.read(&mut buffer[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(looks_binary(&buffer[..filled]))
}

impl Rules {
    fn build(excludes: &[String]) -> Result<Self> {
        let mut files = GlobSetBuilder::new();
        let mut dirs = GlobSetBuilder::new();
        for pattern in excludes {
            for variant in expand_pattern(pattern) {
                files.add(glob(&variant)?);
                if let Some(dir) = variant.strip_suffix("/**") {
                    dirs.add(glob(dir)?);
                }
            }
        }
        let mut secrets = GlobSetBuilder::new();
        for pattern in SECRET_PATTERNS {
            secrets.add(glob(pattern)?);
        }
        let build = |b: GlobSetBuilder| {
            b.build()
                .map_err(|e| Error::ConfigInvalid(vec![format!("scan.exclude: {e}")]))
        };
        Ok(Self {
            exclude_files: build(files)?,
            exclude_dirs: build(dirs)?,
            secrets: build(secrets)?,
        })
    }
}

/// Exclude patterns apply at any depth unless anchored with a leading `/`.
fn expand_pattern(pattern: &str) -> Vec<String> {
    let pattern = pattern.trim().replace('\\', "/");
    if let Some(anchored) = pattern.strip_prefix('/') {
        vec![anchored.to_owned()]
    } else if pattern.starts_with("**/") {
        vec![pattern]
    } else {
        vec![pattern.clone(), format!("**/{pattern}")]
    }
}

fn glob(pattern: &str) -> Result<globset::Glob> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(false)
        .build()
        .map_err(|e| Error::ConfigInvalid(vec![format!("invalid glob `{pattern}`: {e}")]))
}

/// `.repomapignore` rules of a tree that is not on disk, such as a Git
/// commit, so that analyzing a commit skips the same files as scanning its
/// checkout. A deeper ignore file takes precedence over a shallower one, and
/// `!pattern` re-includes, as with Git ignore files.
#[derive(Debug, Default)]
pub struct TreeIgnores {
    /// Matchers with the directory they apply to, deepest first.
    matchers: Vec<(PathBuf, Gitignore)>,
}

impl TreeIgnores {
    /// Builds the rules from `(path, contents)` of every `.repomapignore` in
    /// the tree; paths are relative to the root. Lines that do not parse are
    /// skipped, as the checkout scanner does.
    pub fn new<'a>(files: impl IntoIterator<Item = (&'a Path, &'a [u8])>) -> Self {
        Self::build(
            files
                .into_iter()
                .filter(|(path, _)| path.file_name() == Some(REPOMAP_IGNORE_FILE.as_ref())),
        )
    }

    /// Builds rules from ignore files of any name.
    fn build<'a>(files: impl IntoIterator<Item = (&'a Path, &'a [u8])>) -> Self {
        let mut matchers: Vec<(PathBuf, Gitignore)> = files
            .into_iter()
            .filter_map(|(path, bytes)| {
                let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
                let mut builder = GitignoreBuilder::new(&dir);
                for line in String::from_utf8_lossy(bytes).lines() {
                    let _ = builder.add_line(None, line);
                }
                Some((dir, builder.build().ok()?))
            })
            .collect();
        matchers.sort_by_key(|(dir, _)| std::cmp::Reverse(dir.components().count()));
        Self { matchers }
    }

    /// Returns true when no rules were found.
    pub fn is_empty(&self) -> bool {
        self.matchers.is_empty()
    }

    /// Returns true when `rel` (a file, relative to the root) is ignored.
    pub fn is_ignored(&self, rel: &Path) -> bool {
        for (dir, matcher) in &self.matchers {
            if !rel.starts_with(dir) {
                continue;
            }
            match matcher.matched_path_or_any_parents(rel, false) {
                ignore::Match::Ignore(_) => return true,
                ignore::Match::Whitelist(_) => return false,
                ignore::Match::None => {}
            }
        }
        false
    }
}

/// What a changed path means for the index, as judged by [`ChangeFilter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Cannot affect the analysis: excluded, ignored, a secret, or Git
    /// internals.
    Irrelevant,
    /// A file or directory that the scanner may visit.
    Source,
    /// The project configuration file.
    Config,
    /// An ignore file: the filter itself must be rebuilt.
    IgnoreRules,
    /// Git `HEAD` or refs: the snapshot kind or parent may change.
    GitState,
}

/// Decides cheaply whether a changed path can affect a scan, so that a file
/// watcher does not wake up for build output or dependency folders. It is a
/// conservative pre-filter: anything it lets through is checked again by
/// the scan itself. Only the root's ignore files are read; files ignored by
/// a nested ignore file pass the filter and are dropped by the scan.
#[derive(Debug, Clone)]
pub struct ChangeFilter {
    rules: Arc<Rules>,
    ignores: Arc<TreeIgnores>,
}

impl ChangeFilter {
    /// Classifies `rel`, a path relative to the root.
    pub fn classify(&self, rel: &Path) -> ChangeKind {
        let mut parts = rel.components().map(|c| c.as_os_str());
        let first = parts.next();
        if first == Some(".git".as_ref()) {
            return match parts.next().and_then(|p| p.to_str()) {
                Some("HEAD" | "packed-refs" | "refs") => ChangeKind::GitState,
                _ => ChangeKind::Irrelevant,
            };
        }
        if rel == Path::new(crate::config::PROJECT_CONFIG_FILE) {
            return ChangeKind::Config;
        }
        if let Some(name) = rel.file_name().and_then(|n| n.to_str())
            && IGNORE_FILE_NAMES.contains(&name)
        {
            return ChangeKind::IgnoreRules;
        }
        let excluded = rel
            .ancestors()
            .filter(|a| !a.as_os_str().is_empty())
            .any(|a| self.rules.exclude_dirs.is_match(a));
        if excluded
            || self.rules.exclude_files.is_match(rel)
            || self.rules.secrets.is_match(rel)
            || self.ignores.is_ignored(rel)
        {
            return ChangeKind::Irrelevant;
        }
        ChangeKind::Source
    }
}

/// Ignore files whose change can alter what is scanned.
const IGNORE_FILE_NAMES: [&str; 3] = [".gitignore", ".ignore", REPOMAP_IGNORE_FILE];

impl Scanner {
    /// A [`ChangeFilter`] with this scanner's rules and the root's ignore
    /// files as they are now.
    pub fn change_filter(&self) -> ChangeFilter {
        let names: &[&str] = if self.respect_gitignore {
            &IGNORE_FILE_NAMES
        } else {
            &[REPOMAP_IGNORE_FILE]
        };
        let files: Vec<(PathBuf, Vec<u8>)> = names
            .iter()
            .filter_map(|name| {
                let bytes = std::fs::read(self.root.join(name)).ok()?;
                Some((PathBuf::from(name), bytes))
            })
            .collect();
        ChangeFilter {
            rules: Arc::clone(&self.rules),
            ignores: Arc::new(TreeIgnores::build(
                files.iter().map(|(p, b)| (p.as_path(), b.as_slice())),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn change_filter_skips_build_output_and_git_internals() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".gitignore", b"*.log\n");
        write(root, "src/lib.rs", b"fn main() {}");
        let filter = Scanner::new(root, &Config::default())
            .unwrap()
            .change_filter();
        let kind = |rel: &str| filter.classify(Path::new(rel));
        assert_eq!(kind("src/lib.rs"), ChangeKind::Source);
        assert_eq!(kind("src"), ChangeKind::Source);
        assert_eq!(kind("target/debug/app"), ChangeKind::Irrelevant);
        assert_eq!(kind("node_modules/x/index.js"), ChangeKind::Irrelevant);
        assert_eq!(kind("debug.log"), ChangeKind::Irrelevant);
        assert_eq!(kind(".env"), ChangeKind::Irrelevant);
        assert_eq!(kind(".git/index"), ChangeKind::Irrelevant);
        assert_eq!(kind(".git/objects/ab/cdef"), ChangeKind::Irrelevant);
        assert_eq!(kind(".git/HEAD"), ChangeKind::GitState);
        assert_eq!(kind(".git/refs/heads/main"), ChangeKind::GitState);
        assert_eq!(kind("repomap.toml"), ChangeKind::Config);
        assert_eq!(kind("sub/repomap.toml"), ChangeKind::Source);
        assert_eq!(kind(".gitignore"), ChangeKind::IgnoreRules);
        assert_eq!(kind("pkg/.repomapignore"), ChangeKind::IgnoreRules);

        // Without gitignore support only .repomapignore applies.
        let mut config = Config::default();
        config.scan.respect_gitignore = false;
        let filter = Scanner::new(root, &config).unwrap().change_filter();
        assert_eq!(filter.classify(Path::new("debug.log")), ChangeKind::Source);
    }

    #[test]
    fn tree_ignores_follow_nesting_and_negation() {
        let root_rules: &[u8] = b"*.log\n!keep.log\n";
        let nested_rules: &[u8] = b"internal.md\nbuild/\n";
        let ignores = TreeIgnores::new([
            (Path::new(".repomapignore"), root_rules),
            (Path::new("fixtures/basic/.repomapignore"), nested_rules),
            (Path::new("src/lib.rs"), b"fn main() {}".as_slice()),
        ]);
        assert!(!ignores.is_empty());
        assert!(ignores.is_ignored(Path::new("debug.log")));
        assert!(ignores.is_ignored(Path::new("deep/dir/trace.log")));
        assert!(!ignores.is_ignored(Path::new("keep.log")));
        assert!(ignores.is_ignored(Path::new("fixtures/basic/internal.md")));
        assert!(ignores.is_ignored(Path::new("fixtures/basic/build/out.js")));
        assert!(!ignores.is_ignored(Path::new("internal.md")));
        assert!(!ignores.is_ignored(Path::new("src/lib.rs")));
        assert!(TreeIgnores::new([]).is_empty());
    }

    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, content: &[u8]) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn paths(report: &ScanReport) -> Vec<String> {
        report
            .files
            .iter()
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .collect()
    }

    fn reason_of(report: &ScanReport, rel: &str) -> Option<SkipReason> {
        report
            .skipped
            .iter()
            .find(|s| s.path.to_string_lossy().replace('\\', "/") == rel)
            .map(|s| s.reason)
    }

    #[test]
    fn applies_ignore_files_excludes_and_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "src/main.rs", b"fn main() {}\n");
        write(root, "src/lib.py", b"x = 1\n");
        write(root, ".gitignore", b"generated/\n");
        write(root, "generated/out.rs", b"// generated\n");
        write(root, ".repomapignore", b"docs/private.md\n");
        write(root, "docs/private.md", b"secret plans\n");
        write(root, "docs/public.md", b"hello\n");
        write(root, "target/debug/build.rs", b"fn x() {}\n");
        write(
            root,
            "packages/a/node_modules/dep/index.js",
            b"module.exports = 1\n",
        );
        write(root, "config/.env", b"TOKEN=abc\n");
        write(root, "certs/server.pem", b"-----BEGIN-----\n");

        let report = Scanner::new(root, &Config::default()).unwrap().scan();
        assert_eq!(
            paths(&report),
            vec![
                ".gitignore",
                ".repomapignore",
                "docs/public.md",
                "src/lib.py",
                "src/main.rs"
            ]
        );
        assert_eq!(reason_of(&report, "config/.env"), Some(SkipReason::Secret));
        assert_eq!(
            reason_of(&report, "certs/server.pem"),
            Some(SkipReason::Secret)
        );
        assert_eq!(report.files[4].language, Some(Language::Rust));
        assert!(!report.cancelled);
    }

    #[test]
    fn secrets_are_excluded_even_when_excludes_are_cleared() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".env.production", b"KEY=1\n");
        write(dir.path(), "id_ed25519", b"key\n");
        let mut config = Config::default();
        config.scan.exclude.clear();
        let report = Scanner::new(dir.path(), &config).unwrap().scan();
        assert!(report.files.is_empty());
        assert_eq!(
            report.skipped_by_reason().get(&SkipReason::Secret),
            Some(&2)
        );
    }

    #[test]
    fn gitignore_can_be_disabled() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".gitignore", b"*.log\n");
        write(dir.path(), "app.log", b"line\n");
        let mut config = Config::default();
        assert!(
            !paths(&Scanner::new(dir.path(), &config).unwrap().scan()).contains(&"app.log".into())
        );
        config.scan.respect_gitignore = false;
        assert!(
            paths(&Scanner::new(dir.path(), &config).unwrap().scan()).contains(&"app.log".into())
        );
    }

    #[test]
    fn skips_binary_and_large_files() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "logo.png", b"\x89PNG");
        write(dir.path(), "blob.txt", b"abc\0def");
        write(dir.path(), "big.rs", &vec![b'a'; 2 * 1024 * 1024]);
        write(dir.path(), "ok.rs", b"fn ok() {}\n");
        let mut config = Config::default();
        config.scan.max_file_size_mb = 1;
        let report = Scanner::new(dir.path(), &config).unwrap().scan();
        assert_eq!(paths(&report), vec!["ok.rs"]);
        assert_eq!(reason_of(&report, "logo.png"), Some(SkipReason::Binary));
        assert_eq!(reason_of(&report, "blob.txt"), Some(SkipReason::Binary));
        assert_eq!(reason_of(&report, "big.rs"), Some(SkipReason::TooLarge));
    }

    #[test]
    fn keeps_unicode_paths_and_text_quirks() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "소스/모듈 파일.py", b"\xEF\xBB\xBFx = 1\r\n");
        write(dir.path(), "latin1.c", b"/* caf\xE9 */\n");
        let report = Scanner::new(dir.path(), &Config::default()).unwrap().scan();
        assert_eq!(report.files.len(), 2);
        assert!(paths(&report).contains(&"소스/모듈 파일.py".to_owned()));
    }

    #[test]
    fn cancellation_stops_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..50 {
            write(dir.path(), &format!("f{i}.rs"), b"fn f() {}\n");
        }
        let token = CancellationToken::new();
        token.cancel();
        let report = Scanner::new(dir.path(), &Config::default())
            .unwrap()
            .with_cancel(token)
            .scan();
        assert!(report.cancelled);
    }

    #[test]
    fn sink_can_stop_early() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..50 {
            write(dir.path(), &format!("f{i}.rs"), b"fn f() {}\n");
        }
        let scanner = Scanner::new(dir.path(), &Config::default()).unwrap();
        let mut seen = 0;
        let completed = scanner.stream(|_| {
            seen += 1;
            if seen == 3 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        assert!(!completed);
        assert_eq!(seen, 3);
    }

    #[test]
    fn scanning_never_modifies_sources() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.rs", b"fn a() {}\n");
        let before = fs::metadata(dir.path().join("a.rs"))
            .unwrap()
            .modified()
            .unwrap();
        let _ = Scanner::new(dir.path(), &Config::default()).unwrap().scan();
        let after = fs::metadata(dir.path().join("a.rs"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after);
        assert_eq!(fs::read(dir.path().join("a.rs")).unwrap(), b"fn a() {}\n");
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::symlink;

        #[test]
        fn symlinks_are_not_followed_by_default() {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), "real/a.rs", b"fn a() {}\n");
            symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
            let report = Scanner::new(dir.path(), &Config::default()).unwrap().scan();
            assert_eq!(paths(&report), vec!["real/a.rs"]);
            assert_eq!(reason_of(&report, "link"), Some(SkipReason::Symlink));
        }

        #[test]
        fn followed_links_cannot_escape_the_root() {
            let outside = tempfile::tempdir().unwrap();
            write(outside.path(), "secret.rs", b"fn s() {}\n");
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), "inside.rs", b"fn i() {}\n");
            symlink(
                outside.path().join("secret.rs"),
                dir.path().join("escape.rs"),
            )
            .unwrap();
            symlink(outside.path(), dir.path().join("escape_dir")).unwrap();
            let mut config = Config::default();
            config.scan.follow_symlinks = true;
            let report = Scanner::new(dir.path(), &config).unwrap().scan();
            assert_eq!(paths(&report), vec!["inside.rs"]);
            assert_eq!(
                reason_of(&report, "escape.rs"),
                Some(SkipReason::SymlinkEscape)
            );
            assert_eq!(
                reason_of(&report, "escape_dir"),
                Some(SkipReason::SymlinkEscape)
            );
        }

        #[test]
        fn followed_link_loops_are_detected() {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), "a/x.rs", b"fn x() {}\n");
            symlink(dir.path().join("a"), dir.path().join("a/loop")).unwrap();
            let mut config = Config::default();
            config.scan.follow_symlinks = true;
            let report = Scanner::new(dir.path(), &config).unwrap().scan();
            assert_eq!(paths(&report), vec!["a/x.rs"]);
            assert!(
                report
                    .skipped
                    .iter()
                    .any(|s| s.reason == SkipReason::SymlinkLoop)
            );
        }

        #[test]
        fn permission_errors_become_diagnostics() {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), "locked/a.rs", b"fn a() {}\n");
            write(dir.path(), "open.rs", b"fn o() {}\n");
            let locked = dir.path().join("locked");
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            let report = Scanner::new(dir.path(), &Config::default()).unwrap().scan();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            // Running as root bypasses permission checks; only assert when enforced.
            if report.files.len() == 1 {
                assert_eq!(
                    reason_of(&report, "locked"),
                    Some(SkipReason::PermissionDenied)
                );
            }
            assert!(paths(&report).contains(&"open.rs".to_owned()));
        }
    }
}
