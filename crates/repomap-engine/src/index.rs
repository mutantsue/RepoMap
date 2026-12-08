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
use repomap_core::scan::{FileEntry, Scanner};
use repomap_core::source::SourceText;
use repomap_core::{
    AnalysisLevel, AppDirs, CancellationToken, Config, ContentHash, Diagnostic, EntityKind,
    Language, Resolution, SnapshotKind,
};
use repomap_storage::{
    DeltaCounts, DependencyRecord, EdgeRecord, EdgeTarget, EntityRecord, FileStateRecord,
    InputKind, NewSnapshot, ProjectStore, Registry, RunKind, RunRecord, SnapshotContent,
    WriteOptions, current_snapshot,
};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::project::resolve_root;

/// Version of the resolution rules; stored with each snapshot.
pub const RESOLVER_VERSION: u32 = 1;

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
    /// Published snapshot id.
    pub snapshot: i64,
    /// Parent snapshot, if any.
    pub parent: Option<i64>,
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
    /// Elapsed wall-clock time in milliseconds.
    pub elapsed_ms: u64,
}

/// One scanned file after reading and (optionally) parsing.
struct FileResult {
    entry: FileEntry,
    hash: Option<ContentHash>,
    lines: u32,
    parsed: Option<ParsedFile>,
    diagnostics: Vec<Diagnostic>,
}

fn read_and_parse(entry: FileEntry) -> FileResult {
    let mut diagnostics = Vec::new();
    let source = match SourceText::read(&entry.abs_path) {
        Ok(source) => source,
        Err(err) => {
            diagnostics.push(
                Diagnostic::warning("read-failed", err.to_string()).with_path(entry.path.clone()),
            );
            return FileResult {
                entry,
                hash: None,
                lines: 0,
                parsed: None,
                diagnostics,
            };
        }
    };
    if source.lossy {
        diagnostics.push(
            Diagnostic::info("invalid-utf8", "invalid UTF-8 replaced for analysis")
                .with_path(entry.path.clone()),
        );
    }
    let parsed = entry
        .language
        .and_then(|language| parse_file(&entry.path, language, &source));
    if let Some(file) = &parsed
        && !file.errors.is_empty()
    {
        diagnostics.push(
            Diagnostic::warning(
                "syntax-error",
                format!(
                    "{} syntax error(s); analysis continues around them",
                    file.errors.len()
                ),
            )
            .with_path(entry.path.clone()),
        );
    }
    FileResult {
        hash: Some(source.hash),
        lines: u32::try_from(source.line_count()).unwrap_or(u32::MAX),
        entry,
        parsed,
        diagnostics,
    }
}

/// Runs a full index of `root` and publishes a snapshot.
pub fn run(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    cancel: &CancellationToken,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<IndexReport> {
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

    // Scan.
    progress(Progress::Scanning);
    let scan = Scanner::new(&root, config)?
        .with_cancel(cancel.clone())
        .scan();
    if scan.cancelled {
        return Err(Error::Cancelled);
    }
    let mut diagnostics: Vec<Diagnostic> = scan.skipped.iter().map(|s| s.to_diagnostic()).collect();

    // Parse on a bounded pool, collecting through a bounded channel.
    let total = scan.files.len();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.analysis.effective_threads())
        .thread_name(|i| format!("repomap-parse-{i}"))
        .build()
        .map_err(|e| Error::Usage(format!("cannot start worker threads: {e}")))?;
    let mut results: Vec<FileResult> = Vec::with_capacity(total);
    std::thread::scope(|scope| -> Result<()> {
        let (tx, rx) = mpsc::sync_channel::<FileResult>(256);
        let files = scan.files.clone();
        let worker_cancel = cancel.clone();
        scope.spawn(move || {
            pool.install(|| {
                files.into_par_iter().for_each_with(tx, |tx, entry| {
                    if worker_cancel.is_cancelled() {
                        return;
                    }
                    // A closed channel means the coordinator gave up.
                    let _ = tx.send(read_and_parse(entry));
                });
            });
        });
        for result in rx {
            results.push(result);
            if results.len().is_multiple_of(64) || results.len() == total {
                progress(Progress::Parsing {
                    done: results.len(),
                    total,
                });
            }
            if cancel.is_cancelled() {
                break;
            }
        }
        Ok(())
    })?;
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    results.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));

    // Resolve.
    progress(Progress::Resolving);
    let parsed: Vec<ParsedFile> = results.iter().filter_map(|r| r.parsed.clone()).collect();
    let layout = Layout::discover(results.iter().map(|r| r.entry.path.as_path()), |p| {
        std::fs::read_to_string(root.join(p)).ok()
    });
    let graph = resolve::resolve(&parsed, &layout);
    cancel.check()?;

    // Convert to storage records.
    for result in &mut results {
        diagnostics.append(&mut result.diagnostics);
    }
    let content = records(&results, &graph);
    let resolution = ResolutionCounts {
        resolved: graph.count(Resolution::Resolved),
        candidates: graph.count(Resolution::Candidates),
        unresolved: graph.count(Resolution::Unresolved),
        external: graph.count(Resolution::External),
    };

    let parent = current_snapshot(&writer.conn)?;
    let snapshot = NewSnapshot {
        kind: SnapshotKind::Local,
        git_commit_oid: None,
        input_hash: input_hash(&results),
        config_hash: config.fingerprint(),
        parser_versions: parser_versions(&results),
        resolver_versions: format!("{{\"resolver\":{RESOLVER_VERSION}}}"),
        has_source: true,
        label: None,
        parents: parent.into_iter().collect(),
        worktree: Vec::new(),
    };
    let run = RunRecord {
        kind: RunKind::Full,
        started_at,
        files_scanned: total as u64,
        files_parsed: parsed.len() as u64,
        diagnostics,
    };
    progress(Progress::Writing);
    let outcome = writer.write_snapshot(
        &snapshot,
        &content,
        &run,
        WriteOptions {
            checkpoint_interval: config.history.checkpoint_interval,
        },
        cancel,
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
        snapshot: outcome.snapshot.get(),
        parent: parent.map(|p| p.get()),
        generation: outcome.generation,
        files: total,
        parsed: parsed.len(),
        languages,
        entities: outcome.entities.into(),
        edges: outcome.edges.into(),
        resolution,
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

fn input_hash(results: &[FileResult]) -> ContentHash {
    let mut hasher = Hasher::new();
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
            metrics: Some(format!("{{\"lines\":{}}}", result.lines)),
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
                metrics: Some(format!("{{\"lines\":{}}}", decl.span.line_count())),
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
        assert_eq!(second.parent, Some(first.snapshot));
        let view = engine
            .graph(
                src.path(),
                &crate::GraphRequest {
                    level: crate::GraphLevel::File,
                    focus: None,
                    depth: 2,
                    max_nodes: 10,
                    include_external: false,
                },
            )
            .unwrap();
        assert_eq!(view.edges.len(), 1);
        assert_eq!(view.edges[0].source, "a.py");
        assert_eq!(view.edges[0].target, "b.py");
    }
}
