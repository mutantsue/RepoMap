//! Differences between two snapshots.
//!
//! Entities are compared by `entity_id`, which lineage keeps across
//! confident renames and moves; edges by kind, source, and target. Line
//! hunks are computed separately, only where the source text of both sides
//! is available.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use repomap_core::{EdgeKind, EntityId, EntityKind, SymbolKind};
use repomap_storage::{SnapshotGraph, StoredEdge, StoredEntity};
use serde::Serialize;

/// How an entity changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Exists only in the target.
    Added,
    /// Exists only in the base.
    Removed,
    /// Same name and place, different content.
    Modified,
    /// New name in the same directory (files) or file (symbols).
    Renamed,
    /// New location.
    Moved,
}

/// Whether the source text of a file could be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    /// Both sides were read; `hunks` lists the changed lines.
    Compared,
    /// The text of at least one side is no longer available (it was not
    /// committed and has changed on disk since). Metadata is still diffed.
    NotAvailable,
    /// Not needed (added or removed files).
    NotNeeded,
}

/// A range of changed lines (1-based; a count of 0 marks an insertion or
/// deletion point).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Hunk {
    /// First line in the base.
    pub old_start: u32,
    /// Lines in the base.
    pub old_lines: u32,
    /// First line in the target.
    pub new_start: u32,
    /// Lines in the target.
    pub new_lines: u32,
}

/// A changed file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileChange {
    /// Path in the target (in the base for removed files).
    pub path: PathBuf,
    /// Path in the base, when it differs.
    pub old_path: Option<PathBuf>,
    /// The change.
    pub change: Change,
    /// Whether the content differs (renamed and moved files may also be
    /// modified).
    pub content_changed: bool,
    /// Entity id.
    pub entity: EntityId,
    /// Whether line hunks are available.
    pub source: SourceState,
    /// Changed lines, when the source of both sides was compared.
    pub hunks: Vec<Hunk>,
}

/// A changed symbol.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SymbolChange {
    /// Entity id.
    pub entity: EntityId,
    /// Symbol kind.
    pub kind: Option<SymbolKind>,
    /// Qualified name in the target (in the base for removed symbols).
    pub qualified_name: String,
    /// Qualified name in the base, when it differs.
    pub old_qualified_name: Option<String>,
    /// File in the target (in the base for removed symbols).
    pub path: Option<PathBuf>,
    /// File in the base, when it differs.
    pub old_path: Option<PathBuf>,
    /// The change.
    pub change: Change,
    /// The declaration (signature) changed.
    pub signature_changed: bool,
    /// The body changed.
    pub body_changed: bool,
    /// Line range in the target (in the base for removed symbols).
    pub lines: Option<(u32, u32)>,
    /// Changed target lines inside the symbol, from the file's hunks.
    pub changed_lines: Vec<(u32, u32)>,
}

/// An added or removed relationship.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct EdgeChange {
    /// `added` or `removed`.
    pub change: Change,
    /// Relationship kind.
    pub kind: EdgeKind,
    /// Source entity, as its qualified name or path.
    pub source: String,
    /// Target entity, or the unresolved/external target key.
    pub target: String,
    /// File of the source entity.
    pub path: Option<PathBuf>,
}

/// Counts per category.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    /// Added.
    pub added: usize,
    /// Removed.
    pub removed: usize,
    /// Modified, renamed, or moved.
    pub changed: usize,
}

/// The difference between two snapshots.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SnapshotDiff {
    /// File totals.
    pub file_counts: Counts,
    /// Symbol totals.
    pub symbol_counts: Counts,
    /// Relationship totals (no `changed`).
    pub edge_counts: Counts,
    /// Changed files, by path.
    pub files: Vec<FileChange>,
    /// Changed symbols, by path and name.
    pub symbols: Vec<SymbolChange>,
    /// Added and removed relationships (`CONTAINS` omitted).
    pub edges: Vec<EdgeChange>,
}

fn label(e: &StoredEntity) -> String {
    if e.kind == EntityKind::File {
        e.path
            .as_deref()
            .map(repomap_storage::paths::display_path)
            .unwrap_or_else(|| e.qualified_name.clone())
    } else {
        e.qualified_name.clone()
    }
}

fn place_change(old: &StoredEntity, new: &StoredEntity) -> Option<Change> {
    if old.path != new.path {
        let same_dir = old.path.as_deref().and_then(std::path::Path::parent)
            == new.path.as_deref().and_then(std::path::Path::parent);
        if new.kind == EntityKind::File && same_dir {
            Some(Change::Renamed)
        } else {
            Some(Change::Moved)
        }
    } else if old.qualified_name != new.qualified_name {
        Some(Change::Renamed)
    } else {
        None
    }
}

type EdgeIdentity = (EdgeKind, EntityId, Option<EntityId>, Option<String>);

fn edge_identity(e: &StoredEdge) -> EdgeIdentity {
    (
        e.kind,
        e.source,
        e.target,
        e.target.is_none().then(|| e.target_key.clone()).flatten(),
    )
}

/// Compares two snapshot graphs. Line hunks are left empty; fill them with
/// [`SnapshotDiff::attach_hunks`].
pub fn diff(old: &SnapshotGraph, new: &SnapshotGraph) -> SnapshotDiff {
    let old_by_id: HashMap<EntityId, &StoredEntity> =
        old.entities.iter().map(|e| (e.id, e)).collect();
    let new_by_id: HashMap<EntityId, &StoredEntity> =
        new.entities.iter().map(|e| (e.id, e)).collect();
    let mut out = SnapshotDiff::default();

    let mut ids: Vec<EntityId> = old_by_id.keys().chain(new_by_id.keys()).copied().collect();
    ids.sort();
    ids.dedup();
    for id in ids {
        let (o, n) = (old_by_id.get(&id).copied(), new_by_id.get(&id).copied());
        let (change, content_changed) = match (o, n) {
            (None, Some(_)) => (Change::Added, false),
            (Some(_), None) => (Change::Removed, false),
            (Some(o), Some(n)) => {
                let content = o.content_hash != n.content_hash
                    || o.decl_fingerprint != n.decl_fingerprint
                    || o.body_fingerprint != n.body_fingerprint
                    || o.symbol_kind != n.symbol_kind;
                match (place_change(o, n), content) {
                    (Some(place), content) => (place, content),
                    (None, true) => (Change::Modified, true),
                    (None, false) => continue,
                }
            }
            (None, None) => continue,
        };
        let entity = n.or(o).expect("present on one side");
        let other = o.filter(|_| n.is_some());
        if entity.kind == EntityKind::File {
            out.files.push(FileChange {
                path: entity.path.clone().unwrap_or_default(),
                old_path: other
                    .and_then(|o| (o.path != entity.path).then(|| o.path.clone()).flatten()),
                change,
                content_changed,
                entity: id,
                source: SourceState::NotNeeded,
                hunks: Vec::new(),
            });
        } else if entity.kind == EntityKind::Symbol {
            out.symbols.push(SymbolChange {
                entity: id,
                kind: entity.symbol_kind,
                qualified_name: entity.qualified_name.clone(),
                old_qualified_name: other
                    .filter(|o| o.qualified_name != entity.qualified_name)
                    .map(|o| o.qualified_name.clone()),
                path: entity.path.clone(),
                old_path: other
                    .and_then(|o| (o.path != entity.path).then(|| o.path.clone()).flatten()),
                change,
                signature_changed: other
                    .is_some_and(|o| o.decl_fingerprint != entity.decl_fingerprint),
                body_changed: other.is_some_and(|o| o.body_fingerprint != entity.body_fingerprint),
                lines: entity.span.map(|s| (s.start_line, s.end_line)),
                changed_lines: Vec::new(),
            });
        }
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    out.symbols.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then_with(|| a.lines.cmp(&b.lines))
            .then_with(|| a.qualified_name.cmp(&b.qualified_name))
    });

    // Relationships.
    let index = |g: &SnapshotGraph| -> BTreeMap<EdgeIdentity, StoredEdge> {
        g.edges
            .iter()
            .filter(|e| e.kind != EdgeKind::Contains)
            .map(|e| (edge_identity(e), e.clone()))
            .collect()
    };
    let (old_edges, new_edges) = (index(old), index(new));
    let describe = |e: &StoredEdge, change: Change, entities: &HashMap<EntityId, &StoredEntity>| {
        let source = entities.get(&e.source).copied();
        EdgeChange {
            change,
            kind: e.kind,
            source: source.map_or_else(|| e.source.to_string(), label),
            target: e
                .target
                .and_then(|t| entities.get(&t).copied())
                .map(label)
                .or_else(|| e.target_key.clone())
                .unwrap_or_default(),
            path: source.and_then(|s| s.path.clone()),
        }
    };
    for (key, edge) in &new_edges {
        if !old_edges.contains_key(key) {
            out.edges.push(describe(edge, Change::Added, &new_by_id));
        }
    }
    for (key, edge) in &old_edges {
        if !new_edges.contains_key(key) {
            out.edges.push(describe(edge, Change::Removed, &old_by_id));
        }
    }
    out.edges.sort();

    let count = |changes: &mut dyn Iterator<Item = Change>| {
        let mut c = Counts::default();
        for change in changes {
            match change {
                Change::Added => c.added += 1,
                Change::Removed => c.removed += 1,
                _ => c.changed += 1,
            }
        }
        c
    };
    out.file_counts = count(&mut out.files.iter().map(|f| f.change));
    out.symbol_counts = count(&mut out.symbols.iter().map(|s| s.change));
    out.edge_counts = count(&mut out.edges.iter().map(|e| e.change));
    out
}

impl SnapshotDiff {
    /// Records line hunks for files whose content changed. `read` returns
    /// the base and target text of a file change, or `None` when either is
    /// unavailable. Changed lines are attributed to the symbols they fall in.
    pub fn attach_hunks(&mut self, mut read: impl FnMut(&FileChange) -> Option<(String, String)>) {
        let mut by_path: HashMap<PathBuf, Vec<Hunk>> = HashMap::new();
        for file in &mut self.files {
            if !file.content_changed && file.change != Change::Modified {
                continue;
            }
            match read(file) {
                Some((old, new)) => {
                    file.hunks = line_hunks(&old, &new);
                    file.source = SourceState::Compared;
                    by_path.insert(file.path.clone(), file.hunks.clone());
                }
                None => file.source = SourceState::NotAvailable,
            }
        }
        for symbol in &mut self.symbols {
            let (Some(path), Some((start, end))) = (&symbol.path, symbol.lines) else {
                continue;
            };
            if symbol.change == Change::Removed {
                continue;
            }
            for hunk in by_path.get(path).into_iter().flatten() {
                let (from, to) = if hunk.new_lines == 0 {
                    (hunk.new_start, hunk.new_start)
                } else {
                    (hunk.new_start, hunk.new_start + hunk.new_lines - 1)
                };
                let (from, to) = (from.max(start), to.min(end));
                if from <= to {
                    symbol.changed_lines.push((from, to));
                }
            }
        }
    }
}

/// Line-level differences between two texts.
pub fn line_hunks(old: &str, new: &str) -> Vec<Hunk> {
    let diff = similar::TextDiff::configure()
        .algorithm(similar::Algorithm::Myers)
        .diff_lines(old, new);
    let to_u32 = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    diff.grouped_ops(0)
        .into_iter()
        .flatten()
        .filter(|op| op.tag() != similar::DiffTag::Equal)
        .map(|op| {
            let (o, n) = (op.old_range(), op.new_range());
            Hunk {
                old_start: to_u32(o.start + 1),
                old_lines: to_u32(o.len()),
                new_start: to_u32(n.start + 1),
                new_lines: to_u32(n.len()),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
