//! Browsing the current snapshot: the symbol outline of every file and the
//! source text of one file.
//!
//! Source is read from disk only when its content still matches the
//! snapshot, so line numbers shown next to it are always the analyzed ones.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use repomap_core::{ContentHash, EntityKind, SnapshotId, SourceText};
use repomap_storage::paths::display_path;
use repomap_storage::{SnapshotGraph, StoredEntity};
use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};

/// Largest file returned by [`source`], in bytes.
pub const MAX_SOURCE_BYTES: u64 = 4 * 1024 * 1024;

/// One declaration in a file outline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutlineEntry {
    /// Entity id.
    pub entity: i64,
    /// Declaration kind (`function`, `struct`, ...).
    pub symbol_kind: String,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// First line (1-based).
    pub line: Option<u32>,
    /// Last line (1-based, inclusive).
    pub end_line: Option<u32>,
    /// Nesting depth inside the file (0 for top-level declarations).
    pub depth: usize,
}

/// The outline of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileOutline {
    /// Entity id of the file.
    pub entity: i64,
    /// Project-relative path with `/` separators.
    pub path: String,
    /// Language name, when recognized.
    pub language: Option<String>,
    /// Declarations in source order, parents before children.
    pub symbols: Vec<OutlineEntry>,
}

/// Outlines of all files of a snapshot.
#[derive(Debug, Clone, Serialize)]
pub struct OutlineReport {
    /// Snapshot the outline was read from.
    pub snapshot: i64,
    /// Files ordered by path.
    pub files: Vec<FileOutline>,
}

/// Builds the outline of every file in `graph`.
pub fn outline(snapshot: SnapshotId, graph: &SnapshotGraph) -> OutlineReport {
    let by_id: HashMap<_, &StoredEntity> = graph
        .entities
        .iter()
        .map(|entity| (entity.id, entity))
        .collect();
    let mut files: BTreeMap<String, FileOutline> = BTreeMap::new();
    let mut file_of: HashMap<PathBuf, String> = HashMap::new();
    for entity in graph
        .entities
        .iter()
        .filter(|entity| entity.kind == EntityKind::File)
    {
        let Some(path) = &entity.path else { continue };
        let display = display_path(path);
        file_of.insert(path.clone(), display.clone());
        files.insert(
            display.clone(),
            FileOutline {
                entity: entity.id.get(),
                path: display,
                language: entity.language.map(|language| language.as_str().to_owned()),
                symbols: Vec::new(),
            },
        );
    }
    let depth_of = |entity: &StoredEntity| {
        let mut depth = 0;
        let mut parent = entity.parent;
        while let Some(id) = parent {
            match by_id.get(&id) {
                Some(up) if up.kind == EntityKind::Symbol => {
                    depth += 1;
                    parent = up.parent;
                }
                _ => break,
            }
            if depth > 64 {
                break;
            }
        }
        depth
    };
    for entity in graph
        .entities
        .iter()
        .filter(|entity| entity.kind == EntityKind::Symbol)
    {
        let Some(file) = entity.path.as_ref().and_then(|path| file_of.get(path)) else {
            continue;
        };
        let Some(outline) = files.get_mut(file) else {
            continue;
        };
        outline.symbols.push(OutlineEntry {
            entity: entity.id.get(),
            symbol_kind: entity
                .symbol_kind
                .map_or("symbol", |kind| kind.as_str())
                .to_owned(),
            name: entity.name.clone(),
            qualified_name: entity.qualified_name.clone(),
            line: entity.span.map(|span| span.start_line),
            end_line: entity.span.map(|span| span.end_line),
            depth: depth_of(entity),
        });
    }
    for outline in files.values_mut() {
        // Source order keeps parents (which start first) before children.
        outline.symbols.sort_by(|a, b| {
            (
                a.line,
                std::cmp::Reverse(a.end_line),
                a.depth,
                &a.qualified_name,
            )
                .cmp(&(
                    b.line,
                    std::cmp::Reverse(b.end_line),
                    b.depth,
                    &b.qualified_name,
                ))
        });
    }
    OutlineReport {
        snapshot: snapshot.get(),
        files: files.into_values().collect(),
    }
}

/// Whether a file's text could be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    /// The file on disk matches the snapshot.
    Current,
    /// The file changed on disk since the snapshot.
    Changed,
    /// The file is missing or unreadable.
    Missing,
    /// The file is larger than [`MAX_SOURCE_BYTES`].
    TooLarge,
}

/// The text of one file of the snapshot.
#[derive(Debug, Clone, Serialize)]
pub struct SourceFile {
    /// Snapshot the file belongs to.
    pub snapshot: i64,
    /// Project-relative path with `/` separators.
    pub path: String,
    /// Whether the text is available.
    pub status: SourceStatus,
    /// The text, when `status` is `current`.
    pub text: Option<String>,
}

/// Reads `path` (project-relative) when it belongs to the snapshot and its
/// content still matches it.
pub fn source(
    conn: &Connection,
    root: &Path,
    snapshot: SnapshotId,
    path: &str,
) -> Result<SourceFile> {
    let relative = Path::new(path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(Error::Usage(format!(
            "{path:?} is not a project-relative path"
        )));
    }
    let states = repomap_storage::cache::file_states(conn, snapshot)?;
    let Some(state) = states
        .into_values()
        .find(|state| display_path(&state.path) == path)
    else {
        return Err(Error::Usage(format!(
            "{path} is not part of snapshot {}",
            snapshot.get()
        )));
    };
    let mut file = SourceFile {
        snapshot: snapshot.get(),
        path: path.to_owned(),
        status: SourceStatus::Missing,
        text: None,
    };
    let full = root.join(&state.path);
    let Ok(metadata) = std::fs::metadata(&full) else {
        return Ok(file);
    };
    if metadata.len() > MAX_SOURCE_BYTES {
        file.status = SourceStatus::TooLarge;
        return Ok(file);
    }
    let Ok(bytes) = std::fs::read(&full) else {
        return Ok(file);
    };
    if ContentHash::of(&bytes) != state.content_hash {
        file.status = SourceStatus::Changed;
        return Ok(file);
    }
    file.status = SourceStatus::Current;
    file.text = Some(SourceText::from_bytes(&bytes).text);
    Ok(file)
}
