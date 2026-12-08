//! Full indexing: scan → parse → resolve → write.
//!
//! Parsing runs on a Rayon pool sized from `analysis.threads`; parsed files
//! flow to the coordinating thread through a bounded channel, which reports
//! progress and checks cancellation. Resolution is project-wide and runs
//! once all files are parsed. A single writer (holding the project lock)
//! publishes the snapshot atomically.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Instant, UNIX_EPOCH};

use rayon::prelude::*;
use repomap_analysis::resolve::{self, Dependency, NodeKey, ResolvedGraph, Target};
use repomap_analysis::{Layout, ParsedFile, extractor, parse_file};
use repomap_core::hash::Hasher;
use repomap_core::scan::{FileEntry, REPOMAP_IGNORE_FILE, Scanner, TreeIgnores};
use repomap_core::source::SourceText;
use repomap_core::{
    AnalysisLevel, AppDirs, CancellationToken, Config, ContentHash, Diagnostic, EntityKind,
    Language, Resolution, SnapshotId, SnapshotKind,
};
use repomap_history::{CommitInfo, GitRepo, Item, LINEAGE_ALGORITHM_VERSION};
use repomap_storage::{
    DeltaCounts, DependencyRecord, EdgeRecord, EdgeTarget, EntityRecord, FileStateRecord,
    InputKind, NewSnapshot, ProjectStore, Registry, RunKind, RunRecord, SnapshotContent,
    WorktreeState, WriteOptions, commit_snapshot, current_snapshot,
};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::project::resolve_root;

/// Version of the resolution rules; stored with each snapshot.
pub const RESOLVER_VERSION: u32 = 2;

/// Pipeline stage, reported through the progress callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Progress {
    /// Walking the project.
    Scanning,
    /// Parsing files.
    Parsing {
        /// Files finished.
        done: usize,
        /// Files to parse.
        total: usize,
    },
    /// Resolving imports and references.
    Resolving,
    /// Writing the snapshot.
    Writing,
}

/// Resolution totals for a snapshot (containment excluded).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ResolutionCounts {
    /// Bound to one declaration.
    pub resolved: usize,
    /// Bound to several possible declarations.
    pub candidates: usize,
    /// Not bound.
    pub unresolved: usize,
    /// Outside the project.
    pub external: usize,
}

/// Change counts against the parent snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Changes {
    /// Versions added.
    pub added: u64,
    /// Versions removed.
    pub removed: u64,
    /// Versions carried over.
    pub unchanged: u64,
}

impl From<DeltaCounts> for Changes {
    fn from(d: DeltaCounts) -> Self {
        Self {
            added: d.added,
            removed: d.removed,
            unchanged: d.unchanged,
        }
    }
}

/// Outcome of an indexing run.
#[derive(Debug, Clone, Serialize)]
pub struct IndexReport {
    /// Canonical project root.
    pub root: PathBuf,
    /// Project id.
    pub project_id: String,
    /// How the snapshot was computed.
    pub mode: IndexMode,
    /// Published snapshot id.
    pub snapshot: i64,
    /// Snapshot kind: `git_commit`, `worktree`, or `local`.
    pub kind: SnapshotKind,
    /// Commit of a `git_commit` or `worktree` snapshot.
    pub git_commit: Option<String>,
    /// Paths that differ from the commit in a `worktree` snapshot.
    pub worktree_changes: usize,
    /// Whether the snapshot became the current one (commits analyzed on
    /// demand do not).
    pub current: bool,
    /// Parent snapshots, first parent first.
    pub parents: Vec<i64>,
    /// Publication generation.
    pub generation: i64,
    /// Files accepted by the scanner.
    pub files: usize,
    /// Files parsed with a language extractor.
    pub parsed: usize,
    /// Files per language.
    pub languages: BTreeMap<String, usize>,
    /// Entity changes against the parent.
    pub entities: Changes,
    /// Edge changes against the parent.
    pub edges: Changes,
    /// Resolution totals.
    pub resolution: ResolutionCounts,
    /// Snapshots removed by retention after publishing.
    pub retention_removed: Vec<i64>,
    /// Lineage links against the parent, by relation (`SAME` omitted).
    pub lineage: BTreeMap<String, usize>,
    /// Reuse details for `update` runs.
    pub incremental: Option<IncrementalStats>,
    /// Elapsed wall-clock time in milliseconds.
    pub elapsed_ms: u64,
}

/// How a run treats the previous snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexMode {
    /// Re-read, re-parse, and re-resolve every file.
    Full,
    /// Reuse unchanged files and re-resolve only affected references.
    Incremental,
}

/// What an incremental run reused and redid.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IncrementalStats {
    /// Files added since the parent snapshot.
    pub added: usize,
    /// Files whose content changed.
    pub modified: usize,
    /// Files deleted.
    pub deleted: usize,
    /// Files parsed in this run.
    pub reparsed: usize,
    /// Files whose extraction came from the parse cache.
    pub cached: usize,
    /// Files whose references were re-resolved.
    pub reresolved: usize,
    /// Why every file was re-resolved, if it was.
    pub escalation: Option<String>,
}

/// One scanned file after reading and (optionally) parsing.
struct FileResult {
    entry: FileEntry,
    hash: Option<ContentHash>,
    lines: u32,
    parsed: Option<ParsedFile>,
    /// Parsed in this run (and therefore worth caching).
    fresh: bool,
    diagnostics: Vec<Diagnostic>,
}

impl FileResult {
    fn lines(&self) -> u32 {
        self.parsed.as_ref().map_or(self.lines, |p| p.line_count)
    }
}

fn syntax_diagnostic(parsed: &ParsedFile) -> Option<Diagnostic> {
    (!parsed.errors.is_empty()).then(|| {
        Diagnostic::warning(
            "syntax-error",
            format!(
                "{} syntax error(s); analysis continues around them",
                parsed.errors.len()
            ),
        )
        .with_path(parsed.path.clone())
    })
}

fn read_and_parse(entry: FileEntry) -> FileResult {
    let source = match SourceText::read(&entry.abs_path) {
        Ok(source) => source,
        Err(err) => {
            let diagnostic =
                Diagnostic::warning("read-failed", err.to_string()).with_path(entry.path.clone());
            return FileResult {
                entry,
                hash: None,
                lines: 0,
                parsed: None,
                fresh: false,
                diagnostics: vec![diagnostic],
            };
        }
    };
    parse_source(entry, &source)
}

fn parse_source(entry: FileEntry, source: &SourceText) -> FileResult {
    let mut diagnostics = Vec::new();
    if source.lossy {
        diagnostics.push(
            Diagnostic::info("invalid-utf8", "invalid UTF-8 replaced for analysis")
                .with_path(entry.path.clone()),
        );
    }
    let parsed = entry
        .language
        .and_then(|language| parse_file(&entry.path, language, source));
    diagnostics.extend(parsed.as_ref().and_then(syntax_diagnostic));
    FileResult {
        hash: Some(source.hash),
        lines: u32::try_from(source.line_count()).unwrap_or(u32::MAX),
        fresh: parsed.is_some(),
        entry,
        parsed,
        diagnostics,
    }
}

/// Files whose content shapes module resolution for everyone.
fn is_manifest(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    matches!(
        name,
        "Cargo.toml"
            | "Cargo.lock"
            | "tsconfig.json"
            | "jsconfig.json"
            | "package.json"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "pyproject.toml"
            | "setup.py"
            | "setup.cfg"
            | "go.mod"
            | "go.work"
            | "repomap.toml"
    )
}

/// The parts of a file other files can depend on: declaration names and
/// kinds, export flags, and imports.
fn surface(parsed: &ParsedFile) -> ContentHash {
    let mut hasher = Hasher::new();
    for decl in &parsed.declarations {
        hasher
            .part(decl.qualified_name.as_bytes())
            .part(decl.kind.as_str().as_bytes())
            .part(&[u8::from(decl.exported)]);
    }
    hasher.part(parsed.interface_fingerprint.as_bytes());
    hasher.finish()
}

fn decl_names(parsed: &ParsedFile) -> HashSet<String> {
    parsed.declarations.iter().map(|d| d.name.clone()).collect()
}

fn load_cached(
    conn: &rusqlite::Connection,
    path: &Path,
    language: Language,
    hash: &ContentHash,
) -> Option<ParsedFile> {
    let version = extractor(language)?.version();
    let data = repomap_storage::cache::get_parsed(conn, hash, language, version).ok()??;
    let mut parsed: ParsedFile = serde_json::from_slice(&data).ok()?;
    parsed.path = path.to_path_buf();
    Some(parsed)
}

/// What to analyze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The files on disk: a `git_commit` snapshot when the work tree is
    /// clean, a `worktree` snapshot when it is not, `local` without Git.
    Checkout(IndexMode),
    /// A commit, read from Git objects. The snapshot does not become the
    /// current one.
    Commit(String),
}

/// Runs an index of `root` and publishes a snapshot.
pub fn run(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    mode: IndexMode,
    cancel: &CancellationToken,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<IndexReport> {
    run_source(
        dirs,
        root,
        config,
        &Source::Checkout(mode),
        cancel,
        progress,
    )
}

/// The commit a snapshot describes.
struct GitTarget {
    commit: CommitInfo,
    worktree: Vec<(PathBuf, WorktreeState)>,
}

/// Runs an analysis of `source` and publishes a snapshot.
#[allow(clippy::too_many_lines)]
pub fn run_source(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    source: &Source,
    cancel: &CancellationToken,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<IndexReport> {
    let mode = match source {
        Source::Checkout(mode) => *mode,
        Source::Commit(_) => IndexMode::Full,
    };
    let started = Instant::now();
    let started_at = repomap_storage::db::now_millis();
    let root = resolve_root(root)?;

    let registry = Registry::open(dirs)?;
    let project = match registry.find_by_root(&root)? {
        Some(record) => record,
        None => registry.register(&root)?,
    };
    let store = ProjectStore::new(dirs, project.id);
    let mut writer = store.open_writer()?;
    writer.cleanup_incomplete()?;
    let parent = current_snapshot(&writer.conn)?;

    // Git state. A repository that cannot be read degrades to a `local`
    // snapshot with a warning; only an explicit commit request needs Git.
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let git = match GitRepo::discover(&root) {
        Ok(git) => git,
        Err(e) if matches!(source, Source::Checkout(_)) => {
            diagnostics.push(Diagnostic::warning("git-unavailable", e.to_string()));
            None
        }
        Err(e) => return Err(e.into()),
    };
    let target = match (source, &git) {
        (Source::Commit(rev), Some(git)) => Some(GitTarget {
            commit: git.commit(rev).map_err(|e| Error::Usage(e.to_string()))?,
            worktree: Vec::new(),
        }),
        (Source::Commit(_), None) => {
            return Err(Error::Usage(format!(
                "{} is not inside a Git work tree",
                root.display()
            )));
        }
        (Source::Checkout(_), Some(git)) => match git.head().and_then(|head| {
            head.map(|commit| git.status().map(|worktree| GitTarget { commit, worktree }))
                .transpose()
        }) {
            Ok(target) => target,
            Err(e) => {
                diagnostics.push(Diagnostic::warning("git-unavailable", e.to_string()));
                None
            }
        },
        (Source::Checkout(_), None) => None,
    };
    let kind = match &target {
        Some(t) if t.worktree.is_empty() => SnapshotKind::GitCommit,
        Some(_) => SnapshotKind::Worktree,
        None => SnapshotKind::Local,
    };
    // Parents in the snapshot DAG: the analyzed parent commits of a commit,
    // the analyzed `HEAD` of a work tree, or else the current snapshot.
    let mut parents: Vec<SnapshotId> = Vec::new();
    if let Some(t) = &target {
        let commits: Vec<&str> = if kind == SnapshotKind::Worktree {
            vec![t.commit.oid.as_str()]
        } else {
            t.commit.parents.iter().map(String::as_str).collect()
        };
        for oid in commits {
            if let Some(id) = commit_snapshot(&writer.conn, oid)?
                && !parents.contains(&id)
            {
                parents.push(id);
            }
        }
        // The same commit analyzed before: follow the current snapshot if
        // it is that commit, else the newest snapshot of it.
        if matches!(source, Source::Checkout(_)) {
            let current_commit = parent
                .map(|p| snapshot_commit(&writer.conn, p))
                .transpose()?
                .flatten();
            if current_commit.as_deref() == Some(t.commit.oid.as_str()) {
                parents = parent.into_iter().collect();
            } else if kind == SnapshotKind::GitCommit
                && let Some(same) = commit_snapshot(&writer.conn, &t.commit.oid)?
            {
                parents = vec![same];
            }
        }
    }
    if parents.is_empty() && matches!(source, Source::Checkout(_)) {
        parents.extend(parent);
    }

    // Previous state for incremental runs.
    let mut stats = IncrementalStats::default();
    let previous = match (mode, parent) {
        (IndexMode::Incremental, Some(parent)) => {
            let created_at: i64 = writer
                .conn
                .query_row(
                    "SELECT created_at FROM snapshots WHERE id = ?1",
                    [parent.get()],
                    |r| r.get(0),
                )
                .map_err(repomap_storage::Error::from)?;
            Some((
                parent,
                created_at,
                repomap_storage::cache::file_states(&writer.conn, parent)?,
                repomap_storage::cache::snapshot_inputs(&writer.conn, parent)?,
            ))
        }
        (IndexMode::Incremental, None) => {
            stats.escalation = Some("no previous snapshot".to_owned());
            None
        }
        (IndexMode::Full, _) => None,
    };

    // Scan.
    progress(Progress::Scanning);
    let scanner = Scanner::new(&root, config)?.with_cancel(cancel.clone());
    let mut configs: HashMap<PathBuf, String> = HashMap::new();
    let mut blobs: Option<HashMap<PathBuf, Vec<u8>>> = None;
    let scan = match (source, &git, &target) {
        (Source::Commit(_), Some(git), Some(target)) => {
            let mut report = repomap_core::scan::ScanReport {
                root: root.clone(),
                ..Default::default()
            };
            let files = git.files(&target.commit.oid)?;
            // `.repomapignore` files of the commit itself, so a commit and
            // its checkout skip the same files.
            let mut rules = Vec::new();
            for (path, id) in &files {
                if path.file_name() == Some(REPOMAP_IGNORE_FILE.as_ref()) {
                    rules.push((path.clone(), git.blob(*id)?));
                }
            }
            let ignores = TreeIgnores::new(rules.iter().map(|(p, b)| (p.as_path(), b.as_slice())));
            for (path, id) in files {
                cancel.check()?;
                if ignores.is_ignored(&path) {
                    continue;
                }
                let bytes = git.blob(id)?;
                match scanner.check_blob(&path, &bytes) {
                    Ok(entry) => {
                        if is_manifest(&path) {
                            configs
                                .insert(path.clone(), String::from_utf8_lossy(&bytes).into_owned());
                        }
                        blobs.get_or_insert_default().insert(path, bytes);
                        report.files.push(entry);
                    }
                    Err(reason) => report
                        .skipped
                        .push(repomap_core::scan::Skipped { path, reason }),
                }
            }
            report
        }
        _ => scanner.scan(),
    };
    if scan.cancelled {
        return Err(Error::Cancelled);
    }
    diagnostics.extend(
        scan.skipped
            .iter()
            .map(repomap_core::scan::Skipped::to_diagnostic),
    );

    // Files whose metadata matches the parent reuse cached extractions.
    // Files modified close to the parent's creation are re-read, because
    // coarse timestamps cannot rule out a change in the same tick.
    let mut results: Vec<FileResult> = Vec::with_capacity(scan.files.len());
    let mut to_read: Vec<FileEntry> = Vec::new();
    for entry in &scan.files {
        let reusable = previous.as_ref().and_then(|(_, created_at, states, _)| {
            let state = states.get(&entry.path)?;
            let mtime = mtime_ns(entry)?;
            let racy = mtime >= created_at.saturating_sub(2_000).saturating_mul(1_000_000);
            (state.size == entry.size && state.mtime_ns == Some(mtime) && !racy)
                .then_some(state.content_hash)
        });
        let cached = reusable.and_then(|hash| {
            let language = entry.language?;
            load_cached(&writer.conn, &entry.path, language, &hash).map(|p| (hash, p))
        });
        match cached {
            Some((hash, parsed)) => {
                stats.cached += 1;
                results.push(FileResult {
                    entry: entry.clone(),
                    hash: Some(hash),
                    lines: parsed.line_count,
                    diagnostics: syntax_diagnostic(&parsed).into_iter().collect(),
                    parsed: Some(parsed),
                    fresh: false,
                });
            }
            None => to_read.push(entry.clone()),
        }
    }

    // Read and parse the rest on a bounded pool through a bounded channel.
    let total = to_read.len();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.analysis.effective_threads())
        .thread_name(|i| format!("repomap-parse-{i}"))
        .build()
        .map_err(|e| Error::Usage(format!("cannot start worker threads: {e}")))?;
    let mut read: Vec<FileResult> = Vec::with_capacity(total);
    let blob_ref = blobs.as_ref();
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel::<FileResult>(256);
        let worker_cancel = cancel.clone();
        scope.spawn(move || {
            pool.install(|| {
                to_read.into_par_iter().for_each_with(tx, |tx, entry| {
                    if worker_cancel.is_cancelled() {
                        return;
                    }
                    // A closed channel means the coordinator gave up.
                    let result = match blob_ref.and_then(|b| b.get(&entry.path)) {
                        Some(bytes) => parse_source(entry, &SourceText::from_bytes(bytes)),
                        None => read_and_parse(entry),
                    };
                    let _ = tx.send(result);
                });
            });
        });
        for result in rx {
            read.push(result);
            if read.len().is_multiple_of(64) || read.len() == total {
                progress(Progress::Parsing {
                    done: read.len(),
                    total,
                });
            }
            if cancel.is_cancelled() {
                break;
            }
        }
    });
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    stats.reparsed = read.iter().filter(|r| r.fresh).count();
    results.extend(read);
    results.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));

    // Change detection and the re-resolution set.
    let mut affected: Option<HashSet<PathBuf>> = None;
    if let Some((previous_id, _, states, inputs)) = &previous {
        let current: HashSet<&Path> = results.iter().map(|r| r.entry.path.as_path()).collect();
        stats.deleted = states
            .keys()
            .filter(|p| !current.contains(p.as_path()))
            .count();
        let mut changed: Vec<(&FileResult, Option<ContentHash>)> = Vec::new();
        for result in &results {
            match states.get(&result.entry.path) {
                None => stats.added += 1,
                Some(state) if Some(state.content_hash) != result.hash => {
                    stats.modified += 1;
                    changed.push((result, Some(state.content_hash)));
                }
                Some(_) => {}
            }
        }
        let escalation = if stats.added + stats.deleted > 0 {
            Some("files were added or deleted".to_owned())
        } else if inputs.config_hash != config.fingerprint() {
            Some("configuration changed".to_owned())
        } else if inputs.resolver_versions != resolver_versions()
            || inputs.parser_versions != parser_versions(&results)
        {
            Some("analysis rules changed".to_owned())
        } else if let Some((r, _)) = changed.iter().find(|(r, _)| is_manifest(&r.entry.path)) {
            Some(format!(
                "{} changed",
                repomap_storage::paths::display_path(&r.entry.path)
            ))
        } else {
            None
        };
        match escalation {
            Some(reason) => stats.escalation = Some(reason),
            None => {
                let mut set: HashSet<PathBuf> = HashSet::new();
                let mut surface_changed: HashSet<String> = HashSet::new();
                let mut names: HashSet<String> = HashSet::new();
                let mut unknown_old = false;
                for (result, old_hash) in &changed {
                    set.insert(result.entry.path.clone());
                    let old = match (result.entry.language, old_hash) {
                        (Some(language), Some(hash)) => {
                            load_cached(&writer.conn, &result.entry.path, language, hash)
                        }
                        _ => None,
                    };
                    match (&old, &result.parsed) {
                        (Some(old), Some(new)) if surface(old) == surface(new) => {}
                        (Some(old), Some(new)) => {
                            surface_changed
                                .insert(repomap_storage::paths::display_path(&result.entry.path));
                            names.extend(
                                decl_names(old)
                                    .symmetric_difference(&decl_names(new))
                                    .cloned(),
                            );
                        }
                        (None, None) => {}
                        _ => unknown_old = true,
                    }
                }
                if unknown_old {
                    stats.escalation = Some("previous extraction unavailable".to_owned());
                } else {
                    for (dependency, consumer) in
                        repomap_storage::cache::dependencies(&writer.conn, *previous_id)?
                    {
                        let Some(consumer) = consumer else { continue };
                        let hit = match dependency.kind {
                            InputKind::File => surface_changed.contains(&dependency.key),
                            InputKind::Name => match dependency.key.split_once('#') {
                                Some(("*", name)) => names.contains(name),
                                Some((path, _)) => surface_changed.contains(path),
                                None => false,
                            },
                            InputKind::Module | InputKind::Config => false,
                        };
                        if hit {
                            set.insert(consumer);
                        }
                    }
                    affected = Some(set);
                }
            }
        }
    }

    // Resolve.
    progress(Progress::Resolving);
    for result in &mut results {
        diagnostics.append(&mut result.diagnostics);
    }
    let parsed: Vec<ParsedFile> = results.iter().filter_map(|r| r.parsed.clone()).collect();
    let layout = Layout::discover(results.iter().map(|r| r.entry.path.as_path()), |p| {
        if blobs.is_some() {
            configs.get(p).cloned()
        } else {
            std::fs::read_to_string(root.join(p)).ok()
        }
    });
    let carried = match (&affected, &previous) {
        (Some(_), Some((parent, ..))) => Some((
            repomap_storage::cache::edge_records(&writer.conn, *parent)?,
            repomap_storage::cache::dependencies(&writer.conn, *parent)?,
        )),
        _ => None,
    };
    let content = loop {
        let graph = match &affected {
            Some(set) => resolve::resolve_subset(&parsed, &layout, set),
            None => resolve::resolve(&parsed, &layout),
        };
        cancel.check()?;
        let mut content = records(&results, &graph);
        let (Some(set), Some((edges, deps))) = (&affected, &carried) else {
            stats.reresolved = parsed.len();
            break content;
        };
        // Carry over edges and dependencies of files outside the set. An
        // edge whose target disappeared means its file is affected too.
        let keys: HashSet<&str> = content.entities.iter().map(|e| e.key.as_str()).collect();
        let mut missed: HashSet<PathBuf> = HashSet::new();
        let mut extra_edges = Vec::new();
        for (edge, path) in edges {
            let Some(path) = path else { continue };
            if set.contains(path) || !keys.contains(edge.source.as_str()) {
                continue;
            }
            match &edge.target {
                EdgeTarget::Entity(target) if !keys.contains(target.as_str()) => {
                    missed.insert(path.clone());
                }
                _ => extra_edges.push(edge.clone()),
            }
        }
        if !missed.is_empty() {
            let mut grown = set.clone();
            grown.extend(missed);
            affected = Some(grown);
            continue;
        }
        content.edges.extend(extra_edges);
        for (dependency, path) in deps {
            if let Some(path) = path
                && !set.contains(path)
                && keys.contains(dependency.consumer.as_str())
            {
                content.dependencies.push(dependency.clone());
            }
        }
        content.dependencies.sort();
        content.dependencies.dedup();
        stats.reresolved = set.len();
        break content;
    };
    let mut content = content;
    let mut lineage = BTreeMap::new();
    // Lineage against the first parent, or the current snapshot for a
    // commit whose ancestors were never analyzed.
    let lineage_base = parents.first().copied().or(parent);
    if let Some(base) = lineage_base {
        let old = repomap_storage::load_graph(&writer.conn, base)?;
        let old: Vec<Item> = old.entities.iter().map(Item::from).collect();
        let new: Vec<Item> = content.entities.iter().map(Item::from).collect();
        // Git's rename detection applies between two commits.
        let base_commit = snapshot_commit(&writer.conn, base)?;
        let hints = match (&git, &target, base_commit) {
            (Some(git), Some(t), Some(from)) if kind == SnapshotKind::GitCommit => {
                git.renames(&from, &t.commit.oid).unwrap_or_else(|e| {
                    diagnostics.push(Diagnostic::warning("git-unavailable", e.to_string()));
                    Vec::new()
                })
            }
            _ => Vec::new(),
        };
        let mapped = repomap_history::lineage::map_with_hints(&old, &new, &hints);
        for link in &mapped.links {
            *lineage
                .entry(link.relation.as_str().to_owned())
                .or_insert(0) += 1;
        }
        content.lineage = mapped.links;
        content.aliases = mapped.aliases;
    }
    cancel.check()?;
    let resolution = resolution_counts(&content);

    let git_commit = target.as_ref().map(|t| t.commit.oid.clone());
    let worktree_changes = target.as_ref().map_or(0, |t| t.worktree.len());
    let parent_ids: Vec<i64> = parents.iter().map(|p| p.get()).collect();
    let snapshot = NewSnapshot {
        kind,
        git_commit_oid: target.as_ref().map(|t| t.commit.oid.clone()),
        input_hash: input_hash(&results, target.as_ref()),
        config_hash: config.fingerprint(),
        parser_versions: parser_versions(&results),
        resolver_versions: resolver_versions(),
        has_source: true,
        label: None,
        checkout: matches!(source, Source::Checkout(_)),
        lineage_base: lineage_base.filter(|b| parents.first() != Some(b)),
        parents,
        worktree: target.map(|t| t.worktree).unwrap_or_default(),
    };
    let run = RunRecord {
        kind: if affected.is_some() {
            RunKind::Incremental
        } else {
            RunKind::Full
        },
        started_at,
        files_scanned: results.len() as u64,
        files_parsed: stats.reparsed as u64,
        diagnostics,
    };
    progress(Progress::Writing);
    let outcome = writer.write_snapshot(
        &snapshot,
        &content,
        &run,
        WriteOptions {
            checkpoint_interval: config.history.checkpoint_interval,
            lineage_algorithm: LINEAGE_ALGORITHM_VERSION,
        },
        cancel,
    )?;
    let fresh: Vec<_> = results
        .iter()
        .filter(|r| r.fresh)
        .filter_map(|r| {
            let parsed = r.parsed.as_ref()?;
            let version = extractor(parsed.language)?.version();
            let data = serde_json::to_vec(parsed).ok()?;
            Some((r.hash?, parsed.language, version, data))
        })
        .collect();
    repomap_storage::cache::put_parsed(&mut writer.conn, &fresh)?;
    // Retention runs after every published snapshot; it is quick when there
    // is nothing to remove and is not interrupted by cancellation, because
    // the snapshot is already published.
    let retention = writer.collect_garbage(
        crate::retention::policy(config),
        false,
        &CancellationToken::new(),
    )?;

    let mut languages = BTreeMap::new();
    for result in &results {
        if let Some(language) = result.entry.language {
            *languages.entry(language.as_str().to_owned()).or_insert(0) += 1;
        }
    }
    Ok(IndexReport {
        root,
        project_id: project.id.to_string(),
        mode: if affected.is_some() {
            IndexMode::Incremental
        } else {
            IndexMode::Full
        },
        snapshot: outcome.snapshot.get(),
        kind,
        git_commit,
        worktree_changes,
        current: matches!(source, Source::Checkout(_)),
        parents: parent_ids,
        generation: outcome.generation,
        files: results.len(),
        parsed: parsed.len(),
        languages,
        entities: outcome.entities.into(),
        edges: outcome.edges.into(),
        resolution,
        lineage,
        retention_removed: retention.removed,
        incremental: (mode == IndexMode::Incremental).then_some(stats),
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

fn resolver_versions() -> String {
    format!("{{\"resolver\":{RESOLVER_VERSION}}}")
}

fn resolution_counts(content: &SnapshotContent) -> ResolutionCounts {
    let mut counts = ResolutionCounts::default();
    for edge in &content.edges {
        if edge.kind == repomap_core::EdgeKind::Contains {
            continue;
        }
        match edge.resolution {
            Resolution::Resolved => counts.resolved += 1,
            Resolution::Candidates => counts.candidates += 1,
            Resolution::Unresolved => counts.unresolved += 1,
            Resolution::External => counts.external += 1,
        }
    }
    counts
}

fn input_hash(results: &[FileResult], target: Option<&GitTarget>) -> ContentHash {
    let mut hasher = Hasher::new();
    if let Some(t) = target {
        hasher.part(t.commit.oid.as_bytes());
        for (path, state) in &t.worktree {
            hasher
                .part(repomap_storage::paths::display_path(path).as_bytes())
                .part(state.as_str().as_bytes());
        }
    }
    for result in results {
        hasher.part(repomap_storage::paths::display_path(&result.entry.path).as_bytes());
        hasher.part(result.hash.map_or([0; 32], |h| *h.as_bytes()).as_slice());
    }
    hasher.finish()
}

fn parser_versions(results: &[FileResult]) -> String {
    let languages: HashSet<Language> = results.iter().filter_map(|r| r.entry.language).collect();
    let mut versions: Vec<(String, u32)> = languages
        .into_iter()
        .filter_map(|l| extractor(l).map(|e| (l.as_str().to_owned(), e.version())))
        .collect();
    versions.sort();
    let body: Vec<String> = versions
        .iter()
        .map(|(l, v)| format!("\"{l}\":{v}"))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn mtime_ns(entry: &FileEntry) -> Option<i64> {
    entry
        .modified
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_nanos()).ok())
}

/// Converts scan, parse, and resolution output into storage records.
fn records(results: &[FileResult], graph: &ResolvedGraph) -> SnapshotContent {
    let mut content = SnapshotContent::default();
    // NodeKey (path, qualified name) → entity key; the first declaration of
    // a name wins when a file redefines it.
    let mut keys: HashMap<NodeKey, String> = HashMap::new();
    for result in results {
        let entry = &result.entry;
        let file_key = EntityRecord::file_key(&entry.path);
        keys.insert(
            NodeKey::File {
                path: entry.path.clone(),
            },
            file_key.clone(),
        );
        let display = repomap_storage::paths::display_path(&entry.path);
        content.entities.push(EntityRecord {
            key: file_key.clone(),
            kind: EntityKind::File,
            language: entry.language,
            name: entry
                .path
                .file_name()
                .map_or_else(|| display.clone(), |n| n.to_string_lossy().into_owned()),
            qualified_name: display,
            symbol_kind: None,
            path: Some(entry.path.clone()),
            parent: None,
            span: None,
            content_hash: result.hash,
            decl_fingerprint: None,
            body_fingerprint: None,
            interface_fingerprint: result.parsed.as_ref().map(|p| p.interface_fingerprint),
            level: result
                .parsed
                .as_ref()
                .map_or(AnalysisLevel::File, |p| p.level),
            metrics: Some(format!("{{\"lines\":{}}}", result.lines())),
        });
        if let Some(hash) = result.hash {
            content.files.push(FileStateRecord {
                path: entry.path.clone(),
                size: entry.size,
                mtime_ns: mtime_ns(entry),
                content_hash: hash,
            });
        }
        let Some(parsed) = &result.parsed else {
            continue;
        };
        let mut seen: HashMap<&str, usize> = HashMap::new();
        let mut decl_keys: Vec<String> = Vec::with_capacity(parsed.declarations.len());
        for decl in &parsed.declarations {
            let ordinal = seen.entry(decl.qualified_name.as_str()).or_insert(0);
            let key = EntityRecord::symbol_key(&entry.path, &decl.qualified_name, *ordinal);
            if *ordinal == 0 {
                keys.insert(
                    NodeKey::Symbol {
                        path: entry.path.clone(),
                        qualified_name: decl.qualified_name.clone(),
                    },
                    key.clone(),
                );
            }
            *ordinal += 1;
            content.entities.push(EntityRecord {
                key: key.clone(),
                kind: EntityKind::Symbol,
                language: entry.language,
                name: decl.name.clone(),
                qualified_name: decl.qualified_name.clone(),
                symbol_kind: Some(decl.kind),
                path: Some(entry.path.clone()),
                parent: Some(
                    decl.parent
                        .map_or_else(|| file_key.clone(), |p| decl_keys[p as usize].clone()),
                ),
                span: Some(decl.span),
                content_hash: None,
                decl_fingerprint: Some(decl.decl_fingerprint),
                body_fingerprint: Some(decl.body_fingerprint),
                interface_fingerprint: None,
                level: parsed.level,
                metrics: Some(symbol_metrics(decl)),
            });
            decl_keys.push(key);
        }
    }

    let mut identities = HashSet::new();
    for edge in &graph.edges {
        let Some(source) = keys.get(&edge.source) else {
            continue;
        };
        let target = match &edge.target {
            Target::Node(node) => match keys.get(node) {
                Some(key) => EdgeTarget::Entity(key.clone()),
                None => EdgeTarget::Key(format!(
                    "unresolved:{}",
                    repomap_storage::paths::display_path(node.path())
                )),
            },
            other => EdgeTarget::Key(other.key().unwrap_or_default()),
        };
        if !identities.insert((edge.kind, source.clone(), target.clone())) {
            continue;
        }
        content.edges.push(EdgeRecord {
            kind: edge.kind,
            source: source.clone(),
            target,
            resolution: edge.resolution,
            confidence: edge.confidence,
            evidence: edge.evidence.clone(),
            candidate_count: edge.candidate_count,
            site: edge.site.as_ref().map(|s| (s.path.clone(), s.span)),
        });
    }
    for Dependency {
        consumer,
        kind,
        key,
    } in &graph.dependencies
    {
        if let Some(consumer) = keys.get(consumer) {
            content.dependencies.push(DependencyRecord {
                consumer: consumer.clone(),
                kind: match kind {
                    resolve::InputKind::Name => InputKind::Name,
                    resolve::InputKind::Module => InputKind::Module,
                    resolve::InputKind::File => InputKind::File,
                    resolve::InputKind::Config => InputKind::Config,
                },
                key: key.clone(),
            });
        }
    }
    content.dependencies.sort();
    content.dependencies.dedup();
    content
}

/// The commit a snapshot was taken from, if any.
fn snapshot_commit(conn: &rusqlite::Connection, snapshot: SnapshotId) -> Result<Option<String>> {
    conn.query_row(
        "SELECT git_commit_oid FROM snapshots WHERE id = ?1",
        [snapshot.get()],
        |r| r.get(0),
    )
    .map_err(|e| repomap_storage::Error::from(e).into())
}

/// Metrics JSON stored with a symbol version.
fn symbol_metrics(decl: &repomap_analysis::Declaration) -> String {
    match decl.complexity {
        Some(c) => format!(
            "{{\"lines\":{},\"complexity\":{},\"nesting\":{}}}",
            decl.span.line_count(),
            c.cyclomatic,
            c.nesting
        ),
        // A function without a body: measured, but nothing to measure.
        None if repomap_analysis::metrics::measured(decl.kind) => format!(
            "{{\"lines\":{},\"complexity\":null}}",
            decl.span.line_count()
        ),
        None => format!("{{\"lines\":{}}}", decl.span.line_count()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::Engine;

    fn project() -> (tempfile::TempDir, tempfile::TempDir, Engine) {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(
            src.path().join("a.py"),
            "from b import g\n\ndef f():\n    g()\n",
        )
        .unwrap();
        std::fs::write(src.path().join("b.py"), "def g():\n    pass\n").unwrap();
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
        (src, data, engine)
    }

    #[test]
    fn cancelled_index_publishes_nothing() {
        let (src, _data, engine) = project();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = engine
            .index(src.path(), &Config::default(), &cancel, &|_| {})
            .unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Cancelled);
        let info = engine.info(src.path()).unwrap();
        assert_eq!(info.snapshots, 0);
    }

    #[test]
    fn edits_produce_small_deltas() {
        let (src, _data, engine) = project();
        let cancel = CancellationToken::new();
        let stages = std::sync::Mutex::new(Vec::new());
        let first = engine
            .index(src.path(), &Config::default(), &cancel, &|p| {
                stages.lock().unwrap().push(p)
            })
            .unwrap();
        assert_eq!(first.resolution.resolved, 2, "import + call");
        assert!(stages.lock().unwrap().contains(&Progress::Writing));
        std::fs::write(src.path().join("b.py"), "def g():\n    return 1\n").unwrap();
        let second = engine
            .index(src.path(), &Config::default(), &cancel, &|_| {})
            .unwrap();
        // b.py and g changed; a.py, f, and the call edge are reused.
        assert_eq!(second.entities.added, 2);
        assert_eq!(second.entities.removed, 2);
        assert_eq!(second.parents, [first.snapshot]);
        let view = engine
            .graph(
                src.path(),
                &crate::GraphRequest {
                    level: crate::GraphLevel::File,
                    focus: None,
                    depth: 2,
                    max_nodes: 10,
                    include_external: false,
                    kinds: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].source, "a.py");
        assert_eq!(view.edges[0].target, "b.py");
    }
}
