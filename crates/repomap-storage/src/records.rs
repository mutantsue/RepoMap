//! Input records for writing a snapshot.
//!
//! Storage does not depend on the analysis crate: the engine converts
//! analysis output into these records. Entities are identified by a string
//! key that is unique within a snapshot (`file:<path>`,
//! `sym:<path>#<qualified name>`); a key that already existed in a parent
//! snapshot keeps its entity id.

use std::collections::HashMap;
use std::path::PathBuf;

use repomap_core::{
    AnalysisLevel, Confidence, ContentHash, Diagnostic, EdgeKind, EntityKind, Language,
    LineageRelation, Resolution, SnapshotKind, Span, SymbolKind,
};

/// One entity in the snapshot being written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRecord {
    /// Identity key, unique within the snapshot.
    pub key: String,
    /// Entity kind.
    pub kind: EntityKind,
    /// Source language, if any.
    pub language: Option<Language>,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// Symbol kind for symbols.
    pub symbol_kind: Option<SymbolKind>,
    /// Project-relative path of the declaring file.
    pub path: Option<PathBuf>,
    /// Key of the containing entity.
    pub parent: Option<String>,
    /// Source range.
    pub span: Option<Span>,
    /// Raw content hash (files).
    pub content_hash: Option<ContentHash>,
    /// Declaration fingerprint.
    pub decl_fingerprint: Option<ContentHash>,
    /// Body fingerprint.
    pub body_fingerprint: Option<ContentHash>,
    /// Interface fingerprint (files).
    pub interface_fingerprint: Option<ContentHash>,
    /// Analysis level reached.
    pub level: AnalysisLevel,
    /// Metrics as compact JSON.
    pub metrics: Option<String>,
}

impl EntityRecord {
    /// Identity key for a file.
    pub fn file_key(path: &std::path::Path) -> String {
        format!("file:{}", crate::paths::display_path(path))
    }

    /// Identity key for a symbol; `ordinal` separates same-named
    /// redefinitions in one file.
    pub fn symbol_key(path: &std::path::Path, qualified_name: &str, ordinal: usize) -> String {
        let path = crate::paths::display_path(path);
        if ordinal == 0 {
            format!("sym:{path}#{qualified_name}")
        } else {
            format!("sym:{path}#{qualified_name}~{ordinal}")
        }
    }
}

/// Destination of an edge record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EdgeTarget {
    /// An entity in the same snapshot, by key.
    Entity(String),
    /// A destination without an entity (`external:...`, `unresolved:...`).
    Key(String),
}

/// One relationship in the snapshot being written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeRecord {
    /// Relationship kind.
    pub kind: EdgeKind,
    /// Source entity key.
    pub source: String,
    /// Destination.
    pub target: EdgeTarget,
    /// Resolution state.
    pub resolution: Resolution,
    /// Confidence grade.
    pub confidence: Confidence,
    /// Evidence text.
    pub evidence: String,
    /// Alternatives when `resolution` is `candidates`.
    pub candidate_count: u32,
    /// Observation site: path and range.
    pub site: Option<(PathBuf, Span)>,
}

/// Kind of input a resolution result depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InputKind {
    /// A declaration name.
    Name,
    /// A module specifier.
    Module,
    /// A file.
    File,
    /// A configuration file.
    Config,
}

impl InputKind {
    /// Stable string form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Module => "module",
            Self::File => "file",
            Self::Config => "config",
        }
    }
}

/// "Entity `consumer` was resolved using input `key`."
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DependencyRecord {
    /// Consumer entity key.
    pub consumer: String,
    /// Input kind.
    pub kind: InputKind,
    /// Input key.
    pub key: String,
}

/// Metadata and content hash of one file in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStateRecord {
    /// Project-relative path.
    pub path: PathBuf,
    /// Size in bytes.
    pub size: u64,
    /// Modification time in nanoseconds since the epoch, if known.
    pub mtime_ns: Option<i64>,
    /// Content hash.
    pub content_hash: ContentHash,
}

/// Working-tree state of a path in a `worktree` snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorktreeState {
    /// Changes staged in the index.
    Staged,
    /// Changes not staged.
    Unstaged,
    /// Not tracked by Git.
    Untracked,
    /// Deleted from the working tree.
    Deleted,
}

impl WorktreeState {
    /// Stable string form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Unstaged => "unstaged",
            Self::Untracked => "untracked",
            Self::Deleted => "deleted",
        }
    }
}

/// Kind of analysis run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunKind {
    /// Every file analyzed.
    Full,
    /// Only changed files and their dependents analyzed.
    Incremental,
    /// A past commit analyzed from Git objects.
    Historical,
}

impl RunKind {
    /// Stable string form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Incremental => "incremental",
            Self::Historical => "historical",
        }
    }
}

/// Describes the snapshot being written.
#[derive(Debug, Clone)]
pub struct NewSnapshot {
    /// Snapshot kind.
    pub kind: SnapshotKind,
    /// Commit for `git_commit` and `worktree` snapshots.
    pub git_commit_oid: Option<String>,
    /// Identity of the analyzed input.
    pub input_hash: ContentHash,
    /// Configuration fingerprint.
    pub config_hash: String,
    /// Extractor versions as compact JSON.
    pub parser_versions: String,
    /// Resolver versions as compact JSON.
    pub resolver_versions: String,
    /// Whether source text for this snapshot can be recovered.
    pub has_source: bool,
    /// Optional user label.
    pub label: Option<String>,
    /// Whether the snapshot describes the project's checkout. Commits
    /// analyzed on demand do not; they never become the current snapshot
    /// or replace the search index.
    pub checkout: bool,
    /// Parent snapshots, first parent first.
    pub parents: Vec<repomap_core::SnapshotId>,
    /// Snapshot that entity identities and lineage are taken from when it
    /// is not the first parent, such as the current snapshot for a commit
    /// analyzed on demand whose ancestors were never analyzed. `None` uses
    /// the first parent.
    pub lineage_base: Option<repomap_core::SnapshotId>,
    /// Working-tree states for `worktree` snapshots.
    pub worktree: Vec<(PathBuf, WorktreeState)>,
}

/// The analysis run that produced the snapshot.
#[derive(Debug, Clone)]
pub struct RunRecord {
    /// Run kind.
    pub kind: RunKind,
    /// Start time in milliseconds since the epoch.
    pub started_at: i64,
    /// Files accepted by the scanner.
    pub files_scanned: u64,
    /// Files parsed.
    pub files_parsed: u64,
    /// Diagnostics; never contain source text.
    pub diagnostics: Vec<Diagnostic>,
}

/// How an entity of the first parent relates to one in the new snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct LineageRecord {
    /// Key in the parent snapshot (`None` for `ADDED`).
    pub from: Option<String>,
    /// Key in the new snapshot (`None` for `DELETED` and `AMBIGUOUS`).
    pub to: Option<String>,
    /// Relation.
    pub relation: LineageRelation,
    /// Confidence grade.
    pub confidence: Confidence,
    /// Why the mapping was made.
    pub evidence: String,
    /// Scored alternatives in the new snapshot (for `AMBIGUOUS`, `SPLIT`).
    pub candidates: Vec<(String, f64)>,
}

/// Everything in the snapshot being written.
#[derive(Debug, Clone, Default)]
pub struct SnapshotContent {
    /// Entities; keys must be unique.
    pub entities: Vec<EntityRecord>,
    /// Edges; (kind, source, target) must be unique.
    pub edges: Vec<EdgeRecord>,
    /// Resolution dependencies.
    pub dependencies: Vec<DependencyRecord>,
    /// File states.
    pub files: Vec<FileStateRecord>,
    /// Lineage against the first parent (`SAME` links are implied).
    pub lineage: Vec<LineageRecord>,
    /// New key → parent key for renamed or moved entities that keep their
    /// entity id.
    pub aliases: HashMap<String, String>,
}
