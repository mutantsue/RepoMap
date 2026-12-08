//! Application services shared by every RepoMap front end.
//!
//! The CLI, the desktop app, and any future integration (such as an MCP
//! server over stdio) call this crate instead of the lower layers directly.
//! It owns project lifecycle, background tasks with progress and
//! cancellation, the query API, the AI context builder, exporters, and file
//! watching. See ADR-0002 for why this crate exists.

pub mod browse;
pub mod changes;
pub mod context;
pub mod cycles;
pub mod doctor;
pub mod editor;
pub mod error;
pub mod export;
pub mod flow;
pub mod graph;
pub mod impact;
pub mod index;
pub mod metrics;
pub mod project;
pub mod retention;
pub mod search;
pub mod target;
pub mod watch;

use std::path::{Path, PathBuf};

use repomap_core::scan::{ScanReport, Scanner};
use repomap_core::{
    AnalysisLevel, AppDirs, Budget, CancellationToken, Config, ConfigLoader, Direction, EdgeKind,
    Language, SnapshotId,
};
use repomap_storage::ProjectStore;
use rusqlite::Connection;
use serde::Serialize;

pub use browse::{FileOutline, OutlineEntry, OutlineReport, SourceFile, SourceStatus};
pub use changes::{CommitEntry, DiffReport, DiffRequest, HistoryReport, SnapshotRef};
pub use context::{ContextBundle, ContextRequest};
pub use cycles::{CyclesReport, CyclesRequest};
pub use editor::{Launch, OpenOutcome};
pub use error::{Error, ErrorKind, Result};
pub use export::{ExportDocument, ExportFormat, ExportSubject};
pub use flow::{FlowDiffReport, FlowDiffRequest, FlowReport, PathsReport};
pub use graph::{GraphLevel, GraphRequest, GraphView};
pub use impact::{ImpactReport, ImpactRequest};
pub use index::{IncrementalStats, IndexMode, IndexReport, Progress};
pub use metrics::{MetricsReport, MetricsRequest};
pub use repomap_history::diff::{
    Change, Counts, EdgeChange, FileChange, SnapshotDiff, SourceState, SymbolChange,
};
pub use retention::{GcOutcome, PinOutcome};
pub use search::{CodeSearchReport, SearchReport, SearchRequest};
pub use target::{EntityRef, Target};
pub use watch::{WatchEvent, WatchOptions};

/// One snapshot in a listing.
#[derive(Debug, Clone, Serialize)]
pub struct SnapshotEntry {
    /// Snapshot id.
    pub id: i64,
    /// Snapshot kind.
    pub kind: String,
    /// Completion status.
    pub status: String,
    /// Publication generation.
    pub generation: i64,
    /// Parent snapshot ids, first parent first.
    pub parents: Vec<i64>,
    /// Protected from retention.
    pub pinned: bool,
    /// Has a checkpoint.
    pub checkpoint: bool,
    /// Analyzed on demand from Git objects rather than from the checkout.
    pub on_demand: bool,
    /// Git commit, if any.
    pub git_commit: Option<String>,
    /// Creation time, milliseconds since the Unix epoch.
    pub created_at: i64,
    /// User label.
    pub label: Option<String>,
}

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

    /// Runs a full analysis and publishes a snapshot.
    pub fn index(
        &self,
        root: &Path,
        config: &Config,
        cancel: &CancellationToken,
        progress: &(dyn Fn(Progress) + Sync),
    ) -> Result<IndexReport> {
        index::run(&self.dirs, root, config, IndexMode::Full, cancel, progress)
    }

    /// Analyzes a past commit from Git objects and publishes it as a
    /// snapshot that does not become the current one. The working tree is
    /// not touched.
    pub fn index_commit(
        &self,
        root: &Path,
        revision: &str,
        config: &Config,
        cancel: &CancellationToken,
        progress: &(dyn Fn(Progress) + Sync),
    ) -> Result<IndexReport> {
        index::run_source(
            &self.dirs,
            root,
            config,
            &index::Source::Commit(revision.to_owned()),
            cancel,
            progress,
        )
    }

    /// Re-analyzes what changed since the current snapshot and publishes a
    /// new one. Falls back to re-resolving everything when changes can
    /// affect module resolution globally; never re-parses unchanged files.
    pub fn update(
        &self,
        root: &Path,
        config: &Config,
        cancel: &CancellationToken,
        progress: &(dyn Fn(Progress) + Sync),
    ) -> Result<IndexReport> {
        index::run(
            &self.dirs,
            root,
            config,
            IndexMode::Incremental,
            cancel,
            progress,
        )
    }

    /// Compares two revisions, analyzing either one first if needed.
    pub fn diff(
        &self,
        root: &Path,
        config: &Config,
        request: &DiffRequest,
        cancel: &CancellationToken,
    ) -> Result<DiffReport> {
        changes::diff(&self.dirs, root, config, request, cancel)
    }

    /// Code health metrics, change frequency, and hotspots of a revision,
    /// optionally compared with a base revision.
    pub fn metrics(
        &self,
        root: &Path,
        config: &Config,
        request: &MetricsRequest,
        cancel: &CancellationToken,
    ) -> Result<MetricsReport> {
        metrics::run(&self.dirs, root, config, request, cancel)
    }

    /// Writes a graph or a code health table as a document.
    pub fn export(
        &self,
        root: &Path,
        config: &Config,
        subject: &ExportSubject,
        format: ExportFormat,
        cancel: &CancellationToken,
    ) -> Result<ExportDocument> {
        export::run(self, root, config, subject, format, cancel)
    }

    /// Opens a file or the declaration of a symbol in the external editor
    /// (see [`editor`]). `command` overrides `editor.command`; with
    /// `dry_run` the command is only planned.
    pub fn open_in_editor(
        &self,
        root: &Path,
        config: &Config,
        target: &Target,
        command: Option<&str>,
        dry_run: bool,
    ) -> Result<OpenOutcome> {
        let (entity, path, line) = match target {
            Target::File(path) => (None, target::relative(root, path), None),
            Target::Symbol(_) => {
                let (root, conn, snapshot) = self.current(root)?;
                let stored = repomap_storage::load_graph(&conn, snapshot)?;
                editor::locate(&stored, &root, target)?
            }
        };
        self.open_file_in_editor(root, config, &path, line, command, dry_run)
            .map(|mut outcome| {
                outcome.entity = entity;
                outcome
            })
    }

    /// Opens a project file at a line in the external editor.
    pub fn open_file_in_editor(
        &self,
        root: &Path,
        config: &Config,
        path: &str,
        line: Option<u32>,
        command: Option<&str>,
        dry_run: bool,
    ) -> Result<OpenOutcome> {
        let file = editor::project_file(root, path)?;
        let launch = editor::choose(command, config, |k| std::env::var(k).ok(), &file, line)?;
        if !dry_run {
            editor::start(&launch)?;
        }
        Ok(OpenOutcome {
            entity: None,
            path: path.replace('\\', "/"),
            line,
            launch,
            started: !dry_run,
        })
    }

    /// Git commits reachable from `HEAD`, newest first, with the snapshot
    /// that analyzed each one.
    pub fn commits(&self, root: &Path, limit: usize) -> Result<Vec<CommitEntry>> {
        changes::commits(&self.dirs, root, limit)
    }

    /// The history of a symbol: its states, names, files, and lineage.
    pub fn history(&self, root: &Path, symbol: &str) -> Result<HistoryReport> {
        changes::history(&self.dirs, root, symbol)
    }

    /// Pins (protects from retention) or unpins a snapshot.
    pub fn set_pinned(&self, root: &Path, snapshot: i64, pinned: bool) -> Result<PinOutcome> {
        retention::set_pinned(&self.dirs, root, snapshot, pinned)
    }

    /// Applies the configured retention policy (`history.retention_days`,
    /// `history.max_local_snapshots`, `storage.max_cache_size_mb`). Pinned
    /// snapshots and the current snapshot are never removed.
    pub fn collect_garbage(
        &self,
        root: &Path,
        config: &Config,
        dry_run: bool,
        cancel: &CancellationToken,
    ) -> Result<GcOutcome> {
        retention::collect(&self.dirs, root, config, dry_run, cancel)
    }

    /// Opens a read connection to an indexed project.
    fn reader(&self, root: &Path) -> Result<(PathBuf, Connection)> {
        let root = project::resolve_root(root)?;
        let Some(id) = project::find_project(&self.dirs, &root)? else {
            return Err(repomap_storage::Error::NotIndexed(root).into());
        };
        let conn = ProjectStore::new(&self.dirs, id).open_reader()?;
        Ok((root, conn))
    }

    /// Lists snapshots, newest first.
    pub fn snapshots(&self, root: &Path, include_incomplete: bool) -> Result<Vec<SnapshotEntry>> {
        let (_, conn) = self.reader(root)?;
        let rows = repomap_storage::list_snapshots(&conn, !include_incomplete)?;
        Ok(rows
            .into_iter()
            .map(|row| SnapshotEntry {
                id: row.id.get(),
                kind: row.kind.as_str().to_owned(),
                status: row.status.as_str().to_owned(),
                generation: row.generation,
                parents: row.parents.iter().map(|p| p.get()).collect(),
                pinned: row.pinned,
                checkpoint: row.checkpoint,
                on_demand: !row.checkout,
                git_commit: row.git_commit_oid,
                created_at: row.created_at,
                label: row.label,
            })
            .collect())
    }

    /// Builds an aggregated dependency graph from the current snapshot.
    pub fn graph(&self, root: &Path, request: &GraphRequest) -> Result<GraphView> {
        let (_, conn, snapshot) = self.current(root)?;
        let stored = repomap_storage::load_graph(&conn, snapshot)?;
        Ok(graph::build(snapshot, &stored, request))
    }

    /// Finds what depends, directly or indirectly, on a file or symbol of
    /// the current snapshot.
    pub fn impact(
        &self,
        root: &Path,
        request: &ImpactRequest,
        budget: &Budget,
    ) -> Result<ImpactReport> {
        let (root, conn, snapshot) = self.current(root)?;
        impact::run(&conn, &root, snapshot, request, budget)
    }

    /// Traces callees (`Outgoing`) or callers (`Incoming`) of a symbol in
    /// the current snapshot.
    pub fn flow(
        &self,
        root: &Path,
        symbol: &str,
        direction: Direction,
        kinds: &[EdgeKind],
        budget: &Budget,
    ) -> Result<FlowReport> {
        let (_, conn, snapshot) = self.current(root)?;
        flow::trace(&conn, snapshot, symbol, direction, kinds, budget)
    }

    /// Finds call paths between two symbols of the current snapshot.
    pub fn flow_paths(
        &self,
        root: &Path,
        from: &str,
        to: &str,
        kinds: &[EdgeKind],
        budget: &Budget,
    ) -> Result<PathsReport> {
        let (_, conn, snapshot) = self.current(root)?;
        flow::paths(&conn, snapshot, from, to, kinds, budget)
    }

    /// Compares the flow of a symbol between two revisions.
    pub fn flow_diff(
        &self,
        root: &Path,
        config: &Config,
        request: &FlowDiffRequest,
        budget: &Budget,
    ) -> Result<FlowDiffReport> {
        flow::diff(&self.dirs, root, config, request, budget, &budget.cancel)
    }

    /// Searches files and symbols of the current snapshot by name and path.
    pub fn search(&self, root: &Path, request: &SearchRequest) -> Result<SearchReport> {
        let (root, conn, snapshot) = self.current(root)?;
        drop(conn);
        let Some(id) = project::find_project(&self.dirs, &root)? else {
            return Err(repomap_storage::Error::NotIndexed(root).into());
        };
        search::names(&ProjectStore::new(&self.dirs, id), snapshot, request)
    }

    /// Searches the text of the current snapshot's files.
    pub fn search_code(
        &self,
        root: &Path,
        text: &str,
        budget: &Budget,
    ) -> Result<CodeSearchReport> {
        let (root, conn, snapshot) = self.current(root)?;
        search::code(&conn, &root, snapshot, text, budget)
    }

    /// Builds an AI context bundle for a symbol or file of the current
    /// snapshot.
    pub fn context(&self, root: &Path, request: &ContextRequest) -> Result<ContextBundle> {
        let (root, conn, snapshot) = self.current(root)?;
        context::build(&self.dirs, &conn, &root, snapshot, request)
    }

    /// Watches a project and updates its index after changes until `cancel`
    /// is set. See [`watch`] for the guarantees.
    pub fn watch(
        &self,
        root: &Path,
        options: &WatchOptions,
        cancel: &CancellationToken,
        on_event: &mut dyn FnMut(WatchEvent),
    ) -> Result<()> {
        watch::run(self, root, options, cancel, on_event)
    }

    /// Lists the declarations of every file in the current snapshot.
    pub fn outline(&self, root: &Path) -> Result<OutlineReport> {
        let (_, conn, snapshot) = self.current(root)?;
        let stored = repomap_storage::load_graph(&conn, snapshot)?;
        Ok(browse::outline(snapshot, &stored))
    }

    /// Reads a file of the current snapshot when it still matches the
    /// analyzed content.
    pub fn source(&self, root: &Path, path: &str) -> Result<SourceFile> {
        let (root, conn, snapshot) = self.current(root)?;
        browse::source(&conn, &root, snapshot, path)
    }

    /// Finds dependency cycles in the current snapshot.
    pub fn cycles(&self, root: &Path, request: &CyclesRequest) -> Result<CyclesReport> {
        let (_, conn, snapshot) = self.current(root)?;
        let stored = repomap_storage::load_graph(&conn, snapshot)?;
        Ok(cycles::run(snapshot, &stored, request))
    }

    fn current(&self, root: &Path) -> Result<(PathBuf, Connection, SnapshotId)> {
        let (root, conn) = self.reader(root)?;
        let Some(snapshot) = repomap_storage::current_snapshot(&conn)? else {
            return Err(repomap_storage::Error::NotIndexed(root).into());
        };
        Ok((root, conn, snapshot))
    }

    /// The analysis level this build provides for a language.
    pub fn available_level(language: Language) -> AnalysisLevel {
        repomap_analysis::available_level(language)
    }
}
