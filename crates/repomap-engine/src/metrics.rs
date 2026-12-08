//! Code health metrics and Git hotspots.
//!
//! Size, complexity, and nesting come from the analyzer and are stored with
//! every symbol version, so any snapshot can be measured without parsing
//! again. Fan-in and fan-out are counted on the snapshot graph. Change
//! frequency reads the Git history (first-parent diffs, merges skipped);
//! a hotspot is a file that is both complex and often changed, scored
//! `changes × complexity`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use repomap_core::config::MetricsConfig;
use repomap_core::{
    AppDirs, CancellationToken, Config, EdgeKind, EntityId, EntityKind, Resolution, SnapshotId,
    SymbolKind,
};
use repomap_history::GitRepo;
use repomap_storage::{SnapshotGraph, StoredEntity, load_graph};
use serde::{Deserialize, Serialize};

use crate::changes::{self, SnapshotRef};
use crate::error::{Error, Result};
use crate::project;

/// What to measure.
#[derive(Debug, Clone, Default)]
pub struct MetricsRequest {
    /// Revision to measure (`HEAD`, a branch, `snap:3`, `WORKTREE`); the
    /// current snapshot when `None`.
    pub revision: Option<String>,
    /// Revision to compare with (a branch, a commit, `snap:2`).
    pub compare: Option<String>,
    /// Only files under this project-relative path.
    pub scope: Option<PathBuf>,
    /// Rows per list.
    pub limit: usize,
    /// Commits to read for change frequency; the configured
    /// `metrics.history_commits` when `None`.
    pub history_commits: Option<usize>,
    /// Count calls that are only candidate resolutions in fan-in and
    /// fan-out.
    pub include_candidates: bool,
}

/// The thresholds a report was computed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Thresholds {
    /// Lines above which a function is large.
    pub large_function_lines: u32,
    /// Complexity at which a function is complex.
    pub complex_function: u32,
    /// Nesting at which a function is deeply nested.
    pub deep_nesting: u32,
}

impl From<&MetricsConfig> for Thresholds {
    fn from(c: &MetricsConfig) -> Self {
        Self {
            large_function_lines: c.large_function_lines,
            complex_function: c.complex_function,
            deep_nesting: c.deep_nesting,
        }
    }
}

/// Why a function stands out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    /// Longer than `large_function_lines`.
    Large,
    /// Complexity of at least `complex_function`.
    Complex,
    /// Nesting of at least `deep_nesting`.
    DeeplyNested,
}

impl Flag {
    /// Short label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Large => "large",
            Self::Complex => "complex",
            Self::DeeplyNested => "deep",
        }
    }
}

/// Metrics of one function or method.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FunctionMetrics {
    /// Entity id, stable across snapshots.
    pub entity: i64,
    /// Qualified name.
    pub qualified_name: String,
    /// `function` or `method`.
    pub kind: SymbolKind,
    /// Project-relative path with `/` separators.
    pub path: String,
    /// First line.
    pub line: u32,
    /// Lines of the declaration.
    pub lines: u32,
    /// Cyclomatic complexity.
    pub complexity: u32,
    /// Deepest nesting of control structures.
    pub nesting: u32,
    /// Distinct callers.
    pub fan_in: u32,
    /// Distinct callees inside the project.
    pub fan_out: u32,
    /// Why it stands out.
    pub flags: Vec<Flag>,
}

/// Metrics of one file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileMetrics {
    /// Project-relative path with `/` separators.
    pub path: String,
    /// Language, when detected.
    pub language: Option<String>,
    /// Lines.
    pub lines: u32,
    /// Measured functions and methods.
    pub functions: u32,
    /// Sum of their complexity.
    pub complexity: u32,
    /// Highest complexity of one of them.
    pub max_complexity: u32,
    /// Distinct files that depend on this one.
    pub fan_in: u32,
    /// Distinct files this one depends on.
    pub fan_out: u32,
    /// Commits in the history window that changed the file.
    pub changes: u32,
    /// Time of the latest of those commits (seconds since the epoch).
    pub last_change: Option<i64>,
    /// `changes × complexity`: 0 without changes, and for files without
    /// measured functions (documents, data, languages without an analyzer).
    pub hotspot: f64,
}

/// Totals over the measured scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Summary {
    /// Files.
    pub files: u32,
    /// Lines in those files.
    pub lines: u64,
    /// Measured functions and methods.
    pub functions: u32,
    /// Mean complexity per function.
    pub average_complexity: f64,
    /// Highest complexity.
    pub max_complexity: u32,
    /// Functions flagged large.
    pub large_functions: u32,
    /// Functions flagged complex.
    pub complex_functions: u32,
    /// Functions flagged deeply nested.
    pub deeply_nested: u32,
    /// Functions without complexity because their snapshot was analyzed by
    /// an older version; they are left out of everything else.
    pub unmeasured: u32,
}

/// The Git history a report counted changes in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistoryWindow {
    /// Commit the walk started from.
    pub head: String,
    /// Commits read, merges included.
    pub commits: usize,
    /// Of those, merges (skipped when counting changes).
    pub merges: usize,
    /// Oldest and newest commit times in the window.
    pub oldest: Option<i64>,
    /// Newest commit time.
    pub newest: Option<i64>,
    /// More history exists beyond the window.
    pub truncated: bool,
}

/// How a function differs between the base and the measured revision.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FunctionDelta {
    /// Entity id.
    pub entity: i64,
    /// Qualified name (in the measured revision, else in the base).
    pub qualified_name: String,
    /// Path (in the measured revision, else in the base).
    pub path: String,
    /// Complexity in the base; `None` when added.
    pub before: Option<u32>,
    /// Complexity in the measured revision; `None` when removed.
    pub after: Option<u32>,
    /// Lines in the base.
    pub lines_before: Option<u32>,
    /// Lines in the measured revision.
    pub lines_after: Option<u32>,
}

impl FunctionDelta {
    /// Change in complexity (added functions count from 0, removed ones to 0).
    pub fn complexity_change(&self) -> i64 {
        i64::from(self.after.unwrap_or(0)) - i64::from(self.before.unwrap_or(0))
    }
}

/// The measured revision against a base.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    /// Base revision.
    pub base: SnapshotRef,
    /// Totals of the base, over the same scope.
    pub summary: Summary,
    /// Functions whose complexity changed, largest change first.
    pub functions: Vec<FunctionDelta>,
    /// Total functions whose complexity changed (before the limit).
    pub changed: usize,
}

/// Result of `metrics`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetricsReport {
    /// Revision measured.
    pub target: SnapshotRef,
    /// Scope, when limited.
    pub scope: Option<String>,
    /// Thresholds used for flags.
    pub thresholds: Thresholds,
    /// Totals.
    pub summary: Summary,
    /// Functions, most complex first.
    pub functions: Vec<FunctionMetrics>,
    /// Functions, longest first.
    pub largest: Vec<FunctionMetrics>,
    /// Files, highest total complexity first.
    pub files: Vec<FileMetrics>,
    /// Files, highest hotspot score first (only files with a score).
    pub hotspots: Vec<FileMetrics>,
    /// History used for change frequency, when Git was available.
    pub history: Option<HistoryWindow>,
    /// Why change frequency is missing or limited, when it is.
    pub history_note: Option<String>,
    /// Comparison with a base, when requested.
    pub comparison: Option<Comparison>,
}

/// The metrics JSON stored with a symbol version.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
struct Stored {
    #[serde(default)]
    lines: u32,
    /// `Some(None)` for a function without a body; `None` when the version
    /// was analyzed before complexity was recorded.
    #[serde(default, deserialize_with = "present")]
    complexity: Option<Option<u32>>,
    #[serde(default)]
    nesting: u32,
}

/// Tells a `null` value apart from a missing key.
fn present<'de, D>(deserializer: D) -> std::result::Result<Option<Option<u32>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<u32>::deserialize(deserializer).map(Some)
}

fn stored(entity: &StoredEntity) -> Stored {
    entity
        .metrics
        .as_deref()
        .and_then(|m| serde_json::from_str(m).ok())
        .unwrap_or_default()
}

fn display(path: &Path) -> String {
    repomap_storage::paths::display_path(path)
}

fn counted(resolution: Resolution, include_candidates: bool) -> bool {
    match resolution {
        Resolution::Resolved => true,
        Resolution::Candidates => include_candidates,
        _ => false,
    }
}

/// Per-snapshot measurements before Git data is attached.
struct Measured {
    functions: Vec<FunctionMetrics>,
    files: Vec<FileMetrics>,
    /// Functions analyzed before complexity was recorded.
    unmeasured: HashSet<i64>,
}

fn in_scope(path: Option<&PathBuf>, scope: Option<&Path>) -> bool {
    match (path, scope) {
        (Some(path), Some(scope)) => path.starts_with(scope),
        (Some(_), None) => true,
        (None, _) => false,
    }
}

fn measure(
    graph: &SnapshotGraph,
    scope: Option<&Path>,
    thresholds: Thresholds,
    include_candidates: bool,
) -> Measured {
    let by_id: HashMap<EntityId, &StoredEntity> =
        graph.entities.iter().map(|e| (e.id, e)).collect();
    let mut callers: HashMap<EntityId, HashSet<EntityId>> = HashMap::new();
    let mut callees: HashMap<EntityId, HashSet<EntityId>> = HashMap::new();
    let mut dependents: HashMap<&Path, HashSet<&Path>> = HashMap::new();
    let mut dependencies: HashMap<&Path, HashSet<&Path>> = HashMap::new();
    for edge in &graph.edges {
        if edge.kind == EdgeKind::Contains || !counted(edge.resolution, include_candidates) {
            continue;
        }
        let Some(target) = edge.target else {
            continue;
        };
        if edge.kind == EdgeKind::Calls && edge.source != target {
            callers.entry(target).or_default().insert(edge.source);
            callees.entry(edge.source).or_default().insert(target);
        }
        let (Some(from), Some(to)) = (
            by_id.get(&edge.source).and_then(|e| e.path.as_deref()),
            by_id.get(&target).and_then(|e| e.path.as_deref()),
        ) else {
            continue;
        };
        if from != to {
            dependencies.entry(from).or_default().insert(to);
            dependents.entry(to).or_default().insert(from);
        }
    }
    let size = |set: Option<&HashSet<EntityId>>| set.map_or(0, |s| s.len() as u32);
    let mut files: BTreeMap<&Path, FileMetrics> = BTreeMap::new();
    for entity in &graph.entities {
        if entity.kind != EntityKind::File || !in_scope(entity.path.as_ref(), scope) {
            continue;
        }
        let path = entity.path.as_deref().unwrap_or(Path::new(""));
        files.insert(
            path,
            FileMetrics {
                path: display(path),
                language: entity.language.map(|l| l.as_str().to_owned()),
                lines: stored(entity).lines,
                functions: 0,
                complexity: 0,
                max_complexity: 0,
                fan_in: dependents.get(path).map_or(0, |s| s.len() as u32),
                fan_out: dependencies.get(path).map_or(0, |s| s.len() as u32),
                changes: 0,
                last_change: None,
                hotspot: 0.0,
            },
        );
    }
    let mut functions = Vec::new();
    let mut unmeasured = HashSet::new();
    for entity in &graph.entities {
        let Some(kind) = entity.symbol_kind else {
            continue;
        };
        if !repomap_analysis::metrics::measured(kind) || !in_scope(entity.path.as_ref(), scope) {
            continue;
        }
        let metrics = stored(entity);
        let complexity = match metrics.complexity {
            Some(Some(complexity)) => complexity,
            Some(None) => continue,
            None => {
                unmeasured.insert(entity.id.get());
                continue;
            }
        };
        let lines = if metrics.lines > 0 {
            metrics.lines
        } else {
            entity.span.map_or(0, |s| s.line_count())
        };
        let mut flags = Vec::new();
        if lines > thresholds.large_function_lines {
            flags.push(Flag::Large);
        }
        if complexity >= thresholds.complex_function {
            flags.push(Flag::Complex);
        }
        if metrics.nesting >= thresholds.deep_nesting {
            flags.push(Flag::DeeplyNested);
        }
        let path = entity.path.as_deref().unwrap_or(Path::new(""));
        if let Some(file) = files.get_mut(path) {
            file.functions += 1;
            file.complexity += complexity;
            file.max_complexity = file.max_complexity.max(complexity);
        }
        functions.push(FunctionMetrics {
            entity: entity.id.get(),
            qualified_name: entity.qualified_name.clone(),
            kind,
            path: display(path),
            line: entity.span.map_or(0, |s| s.start_line),
            lines,
            complexity,
            nesting: metrics.nesting,
            fan_in: size(callers.get(&entity.id)),
            fan_out: size(callees.get(&entity.id)),
            flags,
        });
    }
    Measured {
        functions,
        files: files.into_values().collect(),
        unmeasured,
    }
}

fn summarize(measured: &Measured) -> Summary {
    let functions = &measured.functions;
    let total: u64 = functions.iter().map(|f| u64::from(f.complexity)).sum();
    let flagged = |flag| functions.iter().filter(|f| f.flags.contains(&flag)).count() as u32;
    Summary {
        files: measured.files.len() as u32,
        lines: measured.files.iter().map(|f| u64::from(f.lines)).sum(),
        functions: functions.len() as u32,
        average_complexity: if functions.is_empty() {
            0.0
        } else {
            total as f64 / functions.len() as f64
        },
        max_complexity: functions.iter().map(|f| f.complexity).max().unwrap_or(0),
        large_functions: flagged(Flag::Large),
        complex_functions: flagged(Flag::Complex),
        deeply_nested: flagged(Flag::DeeplyNested),
        unmeasured: measured.unmeasured.len() as u32,
    }
}

/// Change counts per project-relative path.
struct Churn {
    window: HistoryWindow,
    files: HashMap<PathBuf, (u32, i64)>,
    /// The walk reached the boundary of a shallow clone.
    shallow: bool,
}

fn churn(git: &GitRepo, start: &str, commits: usize, cancel: &CancellationToken) -> Result<Churn> {
    let log = git
        .log(start, commits.saturating_add(1))
        .map_err(|e| Error::Usage(e.to_string()))?;
    let mut truncated = log.len() > commits;
    let mut log = &log[..log.len().min(commits)];
    // A shallow clone's boundary commit cannot be compared with its
    // missing parent; the window ends just before it.
    let boundary = log.iter().position(|c| c.shallow);
    if let Some(boundary) = boundary {
        log = &log[..boundary];
        truncated = true;
    }
    let mut files: HashMap<PathBuf, (u32, i64)> = HashMap::new();
    let mut merges = 0;
    for commit in log {
        cancel.check()?;
        if commit.parents.len() > 1 {
            merges += 1;
            continue;
        }
        for path in git.changed_files(&commit.oid)? {
            let entry = files.entry(path).or_insert((0, commit.time));
            entry.0 += 1;
            entry.1 = entry.1.max(commit.time);
        }
    }
    Ok(Churn {
        window: HistoryWindow {
            head: start.to_owned(),
            commits: log.len(),
            merges,
            oldest: log.iter().map(|c| c.time).min(),
            newest: log.iter().map(|c| c.time).max(),
            truncated,
        },
        files,
        shallow: boundary.is_some(),
    })
}

fn compare(base: &Measured, target: &Measured, limit: usize) -> (Vec<FunctionDelta>, usize) {
    let before: HashMap<i64, &FunctionMetrics> =
        base.functions.iter().map(|f| (f.entity, f)).collect();
    let after: HashMap<i64, &FunctionMetrics> =
        target.functions.iter().map(|f| (f.entity, f)).collect();
    let mut deltas: Vec<FunctionDelta> = Vec::new();
    for f in &target.functions {
        let old = before.get(&f.entity);
        if old.is_some_and(|o| o.complexity == f.complexity) || base.unmeasured.contains(&f.entity)
        {
            continue;
        }
        deltas.push(FunctionDelta {
            entity: f.entity,
            qualified_name: f.qualified_name.clone(),
            path: f.path.clone(),
            before: old.map(|o| o.complexity),
            after: Some(f.complexity),
            lines_before: old.map(|o| o.lines),
            lines_after: Some(f.lines),
        });
    }
    for f in &base.functions {
        if !after.contains_key(&f.entity) {
            deltas.push(FunctionDelta {
                entity: f.entity,
                qualified_name: f.qualified_name.clone(),
                path: f.path.clone(),
                before: Some(f.complexity),
                after: None,
                lines_before: Some(f.lines),
                lines_after: None,
            });
        }
    }
    deltas.sort_by(|a, b| {
        b.complexity_change()
            .abs()
            .cmp(&a.complexity_change().abs())
            .then_with(|| b.complexity_change().cmp(&a.complexity_change()))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });
    let changed = deltas.len();
    deltas.truncate(limit);
    (deltas, changed)
}

fn top<T: Clone>(
    items: &[T],
    limit: usize,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
) -> Vec<T> {
    let mut sorted: Vec<T> = items.to_vec();
    sorted.sort_by(order);
    sorted.truncate(limit);
    sorted
}

/// Resolves the measured revision: the given one, else the current
/// snapshot.
fn target(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    revision: Option<&str>,
    cancel: &CancellationToken,
) -> Result<SnapshotRef> {
    if let Some(revision) = revision {
        return changes::resolve(dirs, root, config, revision, cancel);
    }
    let conn = changes::reader(dirs, root)?;
    let Some(current) = repomap_storage::current_snapshot(&conn)? else {
        return Err(repomap_storage::Error::NotIndexed(root.to_path_buf()).into());
    };
    changes::resolve(
        dirs,
        root,
        config,
        &format!("snap:{}", current.get()),
        cancel,
    )
    .map(|mut r| {
        r.revision = "current".to_owned();
        r
    })
}

/// Measures a revision of a project.
pub fn run(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    request: &MetricsRequest,
    cancel: &CancellationToken,
) -> Result<MetricsReport> {
    let root = project::resolve_root(root)?;
    let thresholds = Thresholds::from(&config.metrics);
    let limit = if request.limit == 0 {
        20
    } else {
        request.limit
    };
    let scope = request
        .scope
        .as_deref()
        .filter(|s| !s.as_os_str().is_empty());
    let target_ref = target(dirs, &root, config, request.revision.as_deref(), cancel)?;
    let base_ref = match &request.compare {
        Some(rev) => Some(changes::resolve(dirs, &root, config, rev, cancel)?),
        None => None,
    };
    // Resolving may have analyzed something; read the latest state.
    let conn = changes::reader(dirs, &root)?;
    let graph = load_graph(&conn, SnapshotId::new(target_ref.snapshot))?;
    let mut measured = measure(&graph, scope, thresholds, request.include_candidates);
    cancel.check()?;

    let commits = request
        .history_commits
        .unwrap_or(config.metrics.history_commits);
    let git = GitRepo::discover(&root).ok().flatten();
    let (history, history_note) = match (&git, commits) {
        (_, 0) => (None, Some("change frequency is turned off".to_owned())),
        (None, _) => (
            None,
            Some("not inside a Git work tree: no change frequency".to_owned()),
        ),
        (Some(git), _) => {
            let start = target_ref
                .git_commit
                .clone()
                .or_else(|| git.head().ok().flatten().map(|c| c.oid));
            match start {
                None => (None, Some("no commits yet: no change frequency".to_owned())),
                Some(start) => {
                    let churn = churn(git, &start, commits, cancel)?;
                    for file in &mut measured.files {
                        let key: PathBuf = file.path.split('/').collect();
                        if let Some(&(changes, last)) = churn.files.get(&key) {
                            file.changes = changes;
                            file.last_change = Some(last);
                            file.hotspot = f64::from(changes) * f64::from(file.complexity);
                        }
                    }
                    let note = churn.shallow.then(|| {
                        "shallow clone: change frequency covers only the commits present \
                         (`git fetch --unshallow` fetches the rest)"
                            .to_owned()
                    });
                    (Some(churn.window), note)
                }
            }
        }
    };

    let comparison = match base_ref {
        Some(base) => {
            let base_graph = load_graph(&conn, SnapshotId::new(base.snapshot))?;
            let base_measured = measure(&base_graph, scope, thresholds, request.include_candidates);
            let (functions, changed) = compare(&base_measured, &measured, limit);
            Some(Comparison {
                base,
                summary: summarize(&base_measured),
                functions,
                changed,
            })
        }
        None => None,
    };

    let by_name = |a: &FunctionMetrics, b: &FunctionMetrics| {
        a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line))
    };
    let functions = top(&measured.functions, limit, |a, b| {
        b.complexity
            .cmp(&a.complexity)
            .then_with(|| b.nesting.cmp(&a.nesting))
            .then_with(|| b.lines.cmp(&a.lines))
            .then_with(|| by_name(a, b))
    });
    let largest = top(&measured.functions, limit, |a, b| {
        b.lines
            .cmp(&a.lines)
            .then_with(|| b.complexity.cmp(&a.complexity))
            .then_with(|| by_name(a, b))
    });
    let files = top(&measured.files, limit, |a, b| {
        b.complexity
            .cmp(&a.complexity)
            .then_with(|| b.lines.cmp(&a.lines))
            .then_with(|| a.path.cmp(&b.path))
    });
    let changed: Vec<FileMetrics> = measured
        .files
        .iter()
        .filter(|f| f.hotspot > 0.0)
        .cloned()
        .collect();
    let hotspots = top(&changed, limit, |a, b| {
        b.hotspot
            .total_cmp(&a.hotspot)
            .then_with(|| b.changes.cmp(&a.changes))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(MetricsReport {
        target: target_ref,
        scope: scope.map(display),
        thresholds,
        summary: summarize(&measured),
        functions,
        largest,
        files,
        hotspots,
        history,
        history_note,
        comparison,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use repomap_core::{EntityId, EntityKind, Span, SymbolKind, VersionId};
    use repomap_storage::{SnapshotGraph, StoredEntity};

    use super::{Thresholds, compare, measure, summarize};

    fn function(id: i64, metrics: Option<&str>) -> StoredEntity {
        StoredEntity {
            id: EntityId::new(id),
            version: VersionId::new(id),
            key: format!("sym:{id}"),
            kind: EntityKind::Symbol,
            language: None,
            name: format!("f{id}"),
            qualified_name: format!("f{id}"),
            symbol_kind: Some(SymbolKind::Function),
            path: Some(PathBuf::from("a.py")),
            parent: None,
            span: Some(Span::new(0, 0, 1, 3)),
            content_hash: None,
            decl_fingerprint: None,
            body_fingerprint: None,
            metrics: metrics.map(str::to_owned),
        }
    }

    const T: Thresholds = Thresholds {
        large_function_lines: 60,
        complex_function: 10,
        deep_nesting: 4,
    };

    #[test]
    fn versions_from_before_complexity_are_unmeasured_not_simple() {
        let old = SnapshotGraph {
            entities: vec![
                function(1, Some(r#"{"lines":3}"#)),
                function(2, Some(r#"{"lines":3,"complexity":2,"nesting":1}"#)),
            ],
            edges: Vec::new(),
        };
        let new = SnapshotGraph {
            entities: vec![
                function(1, Some(r#"{"lines":3,"complexity":5,"nesting":2}"#)),
                function(2, Some(r#"{"lines":3,"complexity":3,"nesting":1}"#)),
                function(3, Some(r#"{"lines":1,"complexity":null}"#)),
            ],
            edges: Vec::new(),
        };
        let base = measure(&old, None, T, false);
        let target = measure(&new, None, T, false);
        assert_eq!(summarize(&base).unmeasured, 1);
        assert_eq!(summarize(&base).functions, 1);
        // A body-less function is neither measured nor unmeasured.
        assert_eq!(summarize(&target).unmeasured, 0);
        assert_eq!(summarize(&target).functions, 2);
        // f1 has no known base complexity, so it is not reported as +5.
        let (deltas, changed) = compare(&base, &target, 10);
        assert_eq!(changed, 1);
        assert_eq!(deltas[0].entity, 2);
        assert_eq!(deltas[0].complexity_change(), 1);
    }
}
