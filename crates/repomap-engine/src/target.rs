//! Resolving user-given files and symbols inside one snapshot.

use std::path::{Component, Path};

use repomap_core::{EntityId, EntityKind, GraphRead};
use repomap_storage::paths::display_path;
use repomap_storage::{GraphIndex, SnapshotGraph};
use serde::Serialize;

use crate::error::{Error, Result};

/// A file or symbol as shown in query results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntityRef {
    /// Entity id (stable across snapshots).
    pub entity: i64,
    /// `file`, `module`, `package`, or `symbol`.
    pub kind: &'static str,
    /// Symbol kind, for symbols.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol_kind: Option<&'static str>,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// Project-relative path, `/`-separated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// First line of the declaration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

impl EntityRef {
    /// Describes `id` in `graph`.
    pub(crate) fn of<G: GraphRead + ?Sized>(graph: &G, id: EntityId) -> Option<Self> {
        let node = graph.node(id)?;
        Some(Self {
            entity: id.get(),
            kind: node.kind.as_str(),
            symbol_kind: node.symbol_kind.map(|k| k.as_str()),
            name: node.name.to_owned(),
            qualified_name: node.qualified_name.to_owned(),
            path: node.path.map(display_path),
            line: node.line,
        })
    }

    /// `name (path:line)` for text output.
    pub fn label(&self) -> String {
        let name = if self.kind == "file" {
            self.path.clone().unwrap_or_else(|| self.name.clone())
        } else {
            self.qualified_name.clone()
        };
        match (&self.path, self.line, self.kind) {
            (_, _, "file") | (None, _, _) => name,
            (Some(path), Some(line), _) => format!("{name} ({path}:{line})"),
            (Some(path), None, _) => format!("{name} ({path})"),
        }
    }
}

/// Normalizes a user-given path to the `/`-separated project-relative form.
pub(crate) fn relative(root: &Path, given: &str) -> String {
    let path = Path::new(given);
    let path = path.strip_prefix(root).unwrap_or(path);
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    parts.join("/").replace('\\', "/")
}

/// Finds the file entity at `given`.
pub(crate) fn file_in(graph: &SnapshotGraph, root: &Path, given: &str) -> Option<EntityId> {
    let wanted = relative(root, given);
    graph
        .entities
        .iter()
        .find(|e| {
            e.kind == EntityKind::File
                && e.path.as_deref().map(display_path) == Some(wanted.clone())
        })
        .map(|e| e.id)
}

/// Finds a symbol by `id:<n>`, qualified name, or name. Several matches are
/// a usage error listing the candidates; no match is `None`.
pub(crate) fn symbol_in(graph: &SnapshotGraph, query: &str) -> Result<Option<EntityId>> {
    if let Some(digits) = query.strip_prefix("id:") {
        let id: i64 = digits
            .parse()
            .map_err(|_| Error::Usage(format!("invalid entity id `{query}`")))?;
        return Ok(graph
            .entities
            .iter()
            .find(|e| e.id.get() == id && e.kind == EntityKind::Symbol)
            .map(|e| e.id));
    }
    let symbols = || {
        graph
            .entities
            .iter()
            .filter(|e| e.kind == EntityKind::Symbol)
    };
    let mut found: Vec<_> = symbols().filter(|e| e.qualified_name == query).collect();
    if found.is_empty() {
        found = symbols().filter(|e| e.name == query).collect();
    }
    match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one.id)),
        several => {
            let list: Vec<String> = several
                .iter()
                .map(|e| {
                    let path = e.path.as_deref().map(display_path).unwrap_or_default();
                    format!("  id:{}  {}  ({path})", e.id.get(), e.qualified_name)
                })
                .collect();
            Err(Error::Usage(format!(
                "`{query}` matches {} symbols; pass one of:\n{}",
                several.len(),
                list.join("\n")
            )))
        }
    }
}

/// A file or symbol named on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A project-relative (or absolute, inside the project) file path.
    File(String),
    /// A symbol name, qualified name, or `id:<entity_id>`.
    Symbol(String),
}

impl Target {
    /// Resolves the target in `graph`.
    pub(crate) fn find(&self, graph: &GraphIndex<'_>, root: &Path) -> Result<Option<EntityId>> {
        match self {
            Self::File(path) => Ok(file_in(graph.graph(), root, path)),
            Self::Symbol(query) => symbol_in(graph.graph(), query),
        }
    }

    /// Text for error messages.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::File(path) => format!("file `{path}`"),
            Self::Symbol(query) => format!("symbol `{query}`"),
        }
    }
}
