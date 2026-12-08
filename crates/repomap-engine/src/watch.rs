//! File watching: debounced, coalesced incremental updates.
//!
//! Operating systems report file changes differently (inotify, FSEvents,
//! ReadDirectoryChangesW), with different paths, event kinds, and burst
//! behaviour. The watcher only uses what they agree on: "something happened
//! at these paths". Paths are normalized to the project root and filtered
//! with the scanner's rules ([`ChangeFilter`]), so build output and Git
//! internals never wake it up. Relevant events are coalesced until the tree
//! has been quiet for `watch.debounce_ms` (or `watch.max_wait_ms` has passed
//! since the first event), then one incremental update runs.
//!
//! An update always rescans the tree and compares it with the previous
//! snapshot, so the event paths only decide *whether* to update, never
//! *what* to analyze: a dropped or overflowed event stream cannot leave the
//! index wrong, it only triggers a rescan. A change to `repomap.toml` reloads
//! the configuration; an invalid file is reported and the previous
//! configuration is kept, so the index is never built from half-edited
//! settings.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::event::{MetadataKind, ModifyKind};
use notify::{EventKind, RecursiveMode, Watcher as _};
use repomap_core::scan::{ChangeFilter, ChangeKind, Scanner};
use repomap_core::{CancellationToken, Config};
use serde::Serialize;

use crate::error::{Error, ErrorKind, Result};
use crate::{Engine, IndexReport, project};

/// How long the loop waits for events before checking for cancellation.
const POLL: Duration = Duration::from_millis(200);
/// Delay before retrying an update that failed (for example because another
/// process holds the project lock).
const RETRY: Duration = Duration::from_secs(2);
/// Changed paths listed per batch in events.
const LISTED_PATHS: usize = 20;

/// Options of a watch session.
#[derive(Debug, Clone, Default)]
pub struct WatchOptions {
    /// Additional configuration file, as with `--config`.
    pub explicit_config: Option<PathBuf>,
    /// Bring the index up to date before waiting for changes (indexes the
    /// project when it has no index yet).
    pub initial_update: bool,
}

/// Something the watcher did or noticed.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WatchEvent {
    /// Watching started.
    Started {
        /// Canonical project root.
        root: PathBuf,
        /// Quiet period before an update.
        debounce_ms: u64,
        /// Longest wait while events keep arriving.
        max_wait_ms: u64,
    },
    /// A batch of changes is about to be analyzed.
    Changed {
        /// Some of the changed paths, relative to the root.
        paths: Vec<String>,
        /// Changed paths not listed.
        more: usize,
        /// Why the whole tree is rescanned regardless of paths, if it is.
        #[serde(skip_serializing_if = "Option::is_none")]
        rescan: Option<String>,
    },
    /// An update published a snapshot.
    Updated {
        /// The update's report.
        report: Box<IndexReport>,
    },
    /// `repomap.toml` changed and the new configuration is in use.
    ConfigReloaded {
        /// Configuration files read, lowest precedence first.
        files: Vec<PathBuf>,
    },
    /// `repomap.toml` changed but is invalid; the previous configuration is
    /// kept.
    ConfigRejected {
        /// What is wrong with it.
        message: String,
    },
    /// An update failed; it is retried after the next change (or shortly,
    /// when the project was locked by another writer).
    Failed {
        /// Error message.
        message: String,
        /// Error category.
        kind: &'static str,
    },
}

/// The changes collected since the last update.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    /// Changed paths, relative to the root, sorted.
    pub paths: Vec<PathBuf>,
    /// Why the whole tree must be rescanned, if events were lost.
    pub rescan: Option<String>,
}

/// Coalesces bursts of events into batches: a batch is due once no event has
/// arrived for `debounce`, or `max_wait` after its first event.
#[derive(Debug, Clone)]
pub struct Debouncer {
    debounce: Duration,
    max_wait: Duration,
    first: Option<Instant>,
    last: Option<Instant>,
    not_before: Option<Instant>,
    batch: Batch,
    paths: BTreeSet<PathBuf>,
}

impl Debouncer {
    /// Creates an empty debouncer.
    pub fn new(debounce: Duration, max_wait: Duration) -> Self {
        Self {
            debounce,
            max_wait: max_wait.max(debounce),
            first: None,
            last: None,
            not_before: None,
            batch: Batch::default(),
            paths: BTreeSet::new(),
        }
    }

    fn touch(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    /// Adds changed paths.
    pub fn push(&mut self, paths: impl IntoIterator<Item = PathBuf>, now: Instant) {
        self.paths.extend(paths);
        self.touch(now);
    }

    /// Requests a rescan of the whole tree (events were lost).
    pub fn rescan(&mut self, reason: impl Into<String>, now: Instant) {
        self.batch.rescan.get_or_insert_with(|| reason.into());
        self.touch(now);
    }

    /// Holds the current batch back until `until`.
    pub fn defer(&mut self, until: Instant) {
        self.not_before = Some(until);
    }

    /// Returns true when nothing is pending.
    pub fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    /// When the pending batch becomes due, if there is one.
    pub fn due_at(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        let due = (last + self.debounce).min(first + self.max_wait);
        Some(self.not_before.map_or(due, |hold| due.max(hold)))
    }

    /// Returns true when the pending batch should be processed now.
    pub fn due(&self, now: Instant) -> bool {
        self.due_at().is_some_and(|at| now >= at)
    }

    /// Takes the pending batch and starts a new one.
    pub fn take(&mut self) -> Batch {
        self.first = None;
        self.last = None;
        self.not_before = None;
        let mut batch = std::mem::take(&mut self.batch);
        batch.paths = std::mem::take(&mut self.paths).into_iter().collect();
        batch
    }
}

/// Maps paths reported by the operating system to paths relative to the
/// project root. Roots are tried in their canonical and verbatim forms
/// because platforms disagree on which one they report (`/private/var` on
/// macOS, `\\?\C:\` on Windows).
#[derive(Debug, Clone)]
pub struct PathMapper {
    roots: Vec<PathBuf>,
    skip: Vec<PathBuf>,
}

impl PathMapper {
    /// Creates a mapper for `root`, ignoring everything under `skip` (the
    /// RepoMap data directory, when it lives inside the project).
    pub fn new(root: &Path, skip: &[&Path]) -> Self {
        let mut roots = vec![root.to_path_buf()];
        if let Ok(canonical) = std::fs::canonicalize(root)
            && !roots.contains(&canonical)
        {
            roots.push(canonical);
        }
        let skip = skip
            .iter()
            .flat_map(|dir| {
                let mut forms = vec![dir.to_path_buf()];
                if let Ok(canonical) = std::fs::canonicalize(dir) {
                    forms.push(canonical);
                }
                forms
            })
            .collect();
        Self { roots, skip }
    }

    /// The path relative to the root, or `None` when it is outside it.
    pub fn relative(&self, path: &Path) -> Option<PathBuf> {
        if self.skip.iter().any(|dir| path.starts_with(dir)) {
            return None;
        }
        self.roots
            .iter()
            .find_map(|root| path.strip_prefix(root).ok())
            .filter(|rel| !rel.as_os_str().is_empty())
            .map(Path::to_path_buf)
    }
}

/// Returns true for events that can change what a scan sees. Reads (the
/// update itself opens every changed file) and access-time updates are
/// ignored, or every update would trigger the next one.
pub fn is_change(kind: &EventKind) -> bool {
    !matches!(
        kind,
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime))
    )
}

/// State of one watch session.
struct Session<'a> {
    engine: &'a Engine,
    root: PathBuf,
    options: &'a WatchOptions,
    config: Config,
    filter: ChangeFilter,
    explicit: Option<PathBuf>,
    reload_config: bool,
    rebuild_filter: bool,
}

impl Session<'_> {
    fn filter(root: &Path, config: &Config) -> Result<ChangeFilter> {
        Ok(Scanner::new(root, config)?.change_filter())
    }

    /// Records what a changed path means; returns whether it matters.
    fn note(&mut self, rel: &Path) -> bool {
        match self.filter.classify(rel) {
            ChangeKind::Irrelevant => false,
            ChangeKind::Source | ChangeKind::GitState => true,
            ChangeKind::Config => {
                self.reload_config = true;
                true
            }
            ChangeKind::IgnoreRules => {
                self.rebuild_filter = true;
                true
            }
        }
    }

    fn apply_config_changes(&mut self, on_event: &mut dyn FnMut(WatchEvent)) {
        if std::mem::take(&mut self.reload_config) {
            match self
                .engine
                .load_config(Some(&self.root), self.options.explicit_config.as_deref())
            {
                Ok((config, files)) => {
                    if config != self.config {
                        self.config = config;
                        self.rebuild_filter = true;
                        on_event(WatchEvent::ConfigReloaded { files });
                    }
                }
                Err(err) => on_event(WatchEvent::ConfigRejected {
                    message: format!("{err}; keeping the previous configuration"),
                }),
            }
        }
        if std::mem::take(&mut self.rebuild_filter) {
            match Self::filter(&self.root, &self.config) {
                Ok(filter) => self.filter = filter,
                Err(err) => tracing::warn!(%err, "could not rebuild the change filter"),
            }
        }
    }

    fn update(&self, cancel: &CancellationToken) -> Result<IndexReport> {
        let progress = |_| {};
        let indexed = project::find_project(self.engine.dirs(), &self.root)?.is_some();
        if indexed {
            self.engine
                .update(&self.root, &self.config, cancel, &progress)
        } else {
            self.engine
                .index(&self.root, &self.config, cancel, &progress)
        }
    }
}

/// Watches `root` until `cancel` is set, updating the index after changes
/// and reporting what happens through `on_event`.
pub fn run(
    engine: &Engine,
    root: &Path,
    options: &WatchOptions,
    cancel: &CancellationToken,
    on_event: &mut dyn FnMut(WatchEvent),
) -> Result<()> {
    let root = project::resolve_root(root)?;
    let (config, _) = engine.load_config(Some(&root), options.explicit_config.as_deref())?;
    let mut session = Session {
        engine,
        filter: Session::filter(&root, &config)?,
        explicit: options
            .explicit_config
            .as_deref()
            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())),
        root: root.clone(),
        options,
        config,
        reload_config: false,
        rebuild_filter: false,
    };
    let mapper = PathMapper::new(&root, &[engine.dirs().data_dir()]);

    // Subscribe before the initial update so that nothing edited during it
    // is missed.
    let (sender, events) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(sender)
        .map_err(|e| Error::Usage(format!("cannot watch {}: {e}", root.display())))?;
    watcher
        .watch(&root, RecursiveMode::Recursive)
        .map_err(|e| Error::Usage(format!("cannot watch {}: {e}", root.display())))?;
    if let Some(explicit) = &session.explicit
        && !explicit.starts_with(&root)
    {
        // Best effort: an explicit configuration file outside the project.
        let _ = watcher.watch(explicit, RecursiveMode::NonRecursive);
    }

    let watch = &session.config.watch;
    let mut debouncer = Debouncer::new(
        Duration::from_millis(watch.debounce_ms),
        Duration::from_millis(watch.max_wait_ms),
    );
    on_event(WatchEvent::Started {
        root: root.clone(),
        debounce_ms: watch.debounce_ms,
        max_wait_ms: watch.max_wait_ms,
    });
    if options.initial_update {
        debouncer.rescan("initial update", Instant::now());
        debouncer.defer(Instant::now());
    }

    while !cancel.is_cancelled() {
        let now = Instant::now();
        let wait = debouncer
            .due_at()
            .map_or(POLL, |at| at.saturating_duration_since(now).min(POLL));
        match events.recv_timeout(wait) {
            Ok(Ok(event)) => {
                if event.need_rescan() {
                    debouncer.rescan("the system dropped file events", Instant::now());
                }
                if !is_change(&event.kind) {
                    continue;
                }
                let mut relevant = Vec::new();
                for path in &event.paths {
                    if session.explicit.as_deref() == Some(path.as_path()) {
                        session.reload_config = true;
                        debouncer.rescan("configuration changed", Instant::now());
                        continue;
                    }
                    if let Some(rel) = mapper.relative(path)
                        && session.note(&rel)
                    {
                        relevant.push(rel);
                    }
                }
                if !relevant.is_empty() {
                    debouncer.push(relevant, Instant::now());
                }
            }
            Ok(Err(err)) => debouncer.rescan(format!("watcher error: {err}"), Instant::now()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::Usage("the file watcher stopped".to_owned()));
            }
        }
        if !debouncer.due(Instant::now()) || cancel.is_cancelled() {
            continue;
        }
        let batch = debouncer.take();
        let more = batch.paths.len().saturating_sub(LISTED_PATHS);
        on_event(WatchEvent::Changed {
            paths: batch
                .paths
                .iter()
                .take(LISTED_PATHS)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect(),
            more,
            rescan: batch.rescan.clone(),
        });
        session.apply_config_changes(on_event);
        match session.update(cancel) {
            Ok(report) => on_event(WatchEvent::Updated {
                report: Box::new(report),
            }),
            Err(err) if err.kind() == ErrorKind::Cancelled => break,
            Err(err) => {
                let kind = err.kind();
                on_event(WatchEvent::Failed {
                    message: err.to_string(),
                    kind: match kind {
                        ErrorKind::Locked => "locked",
                        ErrorKind::Usage => "usage",
                        ErrorKind::NotIndexed => "not_indexed",
                        ErrorKind::Cancelled => "cancelled",
                        ErrorKind::Runtime => "runtime",
                    },
                });
                if kind == ErrorKind::Locked {
                    // Another writer is busy; try again shortly.
                    debouncer.rescan("retrying after the project was busy", Instant::now());
                    debouncer.defer(Instant::now() + RETRY);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn bursts_coalesce_until_quiet() {
        let start = Instant::now();
        let mut debouncer = Debouncer::new(100 * MS, 1000 * MS);
        assert!(debouncer.is_empty());
        assert!(!debouncer.due(start));
        debouncer.push([PathBuf::from("a.rs")], start);
        debouncer.push([PathBuf::from("b.rs")], start + 50 * MS);
        debouncer.push([PathBuf::from("a.rs")], start + 90 * MS);
        assert!(!debouncer.due(start + 150 * MS), "quiet for 60 ms only");
        assert!(debouncer.due(start + 190 * MS));
        let batch = debouncer.take();
        assert_eq!(batch.paths, [PathBuf::from("a.rs"), PathBuf::from("b.rs")]);
        assert_eq!(batch.rescan, None);
        assert!(debouncer.is_empty());
    }

    #[test]
    fn a_steady_stream_still_flushes_after_max_wait() {
        let start = Instant::now();
        let mut debouncer = Debouncer::new(100 * MS, 500 * MS);
        for step in 0..20 {
            let now = start + step * 50 * MS;
            if debouncer.due(now) {
                assert!(now >= start + 500 * MS);
                assert!(now < start + 600 * MS);
                return;
            }
            debouncer.push([PathBuf::from(format!("f{step}.rs"))], now);
        }
        panic!("never flushed");
    }

    #[test]
    fn rescans_and_deferral() {
        let start = Instant::now();
        let mut debouncer = Debouncer::new(100 * MS, 1000 * MS);
        debouncer.rescan("overflow", start);
        debouncer.rescan("second reason is dropped", start);
        debouncer.defer(start + 2000 * MS);
        assert!(!debouncer.due(start + 1500 * MS));
        assert!(debouncer.due(start + 2000 * MS));
        let batch = debouncer.take();
        assert_eq!(batch.rescan.as_deref(), Some("overflow"));
        assert!(batch.paths.is_empty());
        // Deferral ends with the batch.
        debouncer.push([PathBuf::from("x")], start + 2100 * MS);
        assert!(debouncer.due(start + 2200 * MS));
    }

    #[test]
    fn reads_are_not_changes() {
        use notify::event::{AccessKind, AccessMode, CreateKind, DataChange, RemoveKind};
        assert!(!is_change(&EventKind::Access(AccessKind::Open(
            AccessMode::Read
        ))));
        assert!(!is_change(&EventKind::Access(AccessKind::Close(
            AccessMode::Write
        ))));
        assert!(!is_change(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::AccessTime
        ))));
        assert!(is_change(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::WriteTime
        ))));
        assert!(is_change(&EventKind::Modify(ModifyKind::Data(
            DataChange::Any
        ))));
        assert!(is_change(&EventKind::Create(CreateKind::File)));
        assert!(is_change(&EventKind::Remove(RemoveKind::Any)));
        assert!(is_change(&EventKind::Any));
    }

    #[test]
    fn paths_map_to_the_root_and_skip_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join(".repomap-data");
        let mapper = PathMapper::new(&root, &[&data]);
        assert_eq!(
            mapper.relative(&root.join("src").join("a.rs")),
            Some(PathBuf::from("src").join("a.rs"))
        );
        assert_eq!(mapper.relative(&root), None);
        assert_eq!(mapper.relative(&data.join("db.sqlite")), None);
        assert_eq!(mapper.relative(Path::new("/elsewhere/a.rs")), None);
    }
}
