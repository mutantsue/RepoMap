//! Aggregated dependency graphs at symbol, file, module, and package level.
//!
//! Symbol-level edges are lifted to the requested level: a call from a
//! function in `a.rs` to one in `b.rs` counts as a `CALLS` edge from `a.rs`
//! to `b.rs`. Modules are directories; packages are top-level directories
//! (files in the project root belong to package `.`). At symbol level every
//! declaration is its own node (`<path>#<qualified name>`) and files remain
//! nodes for their imports. Containment edges and
//! edges inside one group are omitted; external and unresolved targets are
//! counted, and external packages can be shown as nodes.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;

use repomap_core::{EdgeKind, EntityId, EntityKind, Resolution, SnapshotId};
use repomap_storage::{SnapshotGraph, StoredEntity, paths::display_path};
use serde::Serialize;

/// Aggregation level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphLevel {
    /// One node per declared symbol, plus one per file.
    Symbol,
    /// One node per file.
    File,
    /// One node per directory.
    Module,
    /// One node per top-level directory.
    Package,
}

/// What to show.
#[derive(Debug, Clone)]
pub struct GraphRequest {
    /// Aggregation level.
    pub level: GraphLevel,
    /// Node id (or path prefix) to centre on; the whole graph otherwise.
    pub focus: Option<String>,
    /// Hops from the focus, in either direction.
    pub depth: u32,
    /// Node limit; the result is marked truncated beyond it.
    pub max_nodes: usize,
    /// Show external packages imported by the project as nodes.
    pub include_external: bool,
    /// Relationship kinds to include (all but containment when empty).
    pub kinds: Vec<EdgeKind>,
}

/// A node of the aggregated graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphNode {
    /// Stable id: `<path>#<qualified name>`, a path, directory, package, or
    /// `external:<name>`.
    pub id: String,
    /// `symbol`, `file`, `module`, `package`, or `external`.
    pub kind: &'static str,
    /// Files in the group.
    pub files: usize,
    /// Symbols declared in the group.
    pub symbols: usize,
    /// Kind of declaration (symbol nodes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol_kind: Option<&'static str>,
    /// First line of the declaration (symbol nodes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Entity id of the declaration (symbol nodes), stable across snapshots.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<i64>,
}

/// An aggregated edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphEdge {
    /// Source node id.
    pub source: String,
    /// Target node id.
    pub target: String,
    /// Count per relationship kind.
    pub kinds: BTreeMap<String, u32>,
    /// Total underlying edges.
    pub weight: u32,
    /// Underlying edges that are only candidates.
    pub candidates: u32,
}

/// An aggregated graph view.
#[derive(Debug, Clone, Serialize)]
pub struct GraphView {
    /// Snapshot the view was computed from.
    pub snapshot: i64,
    /// Aggregation level.
    pub level: GraphLevel,
    /// Focus node, if any.
    pub focus: Option<String>,
    /// Nodes, ordered by id.
    pub nodes: Vec<GraphNode>,
    /// Edges, ordered by (source, target).
    pub edges: Vec<GraphEdge>,
    /// Unresolved references in the shown nodes.
    pub unresolved: u32,
    /// External references in the shown nodes.
    pub external: u32,
    /// Whether nodes were dropped to honour the node limit.
    pub truncated: bool,
}

fn group(entity: &StoredEntity, path: &Path, level: GraphLevel) -> String {
    let display = display_path(path);
    match level {
        GraphLevel::Symbol if entity.kind == EntityKind::File => display,
        GraphLevel::Symbol => format!("{display}#{}", entity.qualified_name),
        GraphLevel::File => display,
        GraphLevel::Module => match display.rsplit_once('/') {
            Some((dir, _)) => dir.to_owned(),
            None => ".".to_owned(),
        },
        GraphLevel::Package => match display.split_once('/') {
            Some((top, _)) => top.to_owned(),
            None => ".".to_owned(),
        },
    }
}

fn level_kind(entity: &StoredEntity, level: GraphLevel) -> &'static str {
    match level {
        GraphLevel::Symbol if entity.kind == EntityKind::File => "file",
        GraphLevel::Symbol => "symbol",
        GraphLevel::File => "file",
        GraphLevel::Module => "module",
        GraphLevel::Package => "package",
    }
}

/// Builds the aggregated view of a snapshot.
pub fn build(snapshot: SnapshotId, graph: &SnapshotGraph, request: &GraphRequest) -> GraphView {
    let level = request.level;
    let mut owner: HashMap<EntityId, String> = HashMap::with_capacity(graph.entities.len());
    let mut nodes: BTreeMap<String, GraphNode> = BTreeMap::new();
    for entity in &graph.entities {
        let Some(path) = &entity.path else { continue };
        let id = group(entity, path, level);
        let symbol_node = level == GraphLevel::Symbol && entity.kind != EntityKind::File;
        let node = nodes.entry(id.clone()).or_insert_with(|| GraphNode {
            id: id.clone(),
            kind: level_kind(entity, level),
            files: 0,
            symbols: 0,
            symbol_kind: entity
                .symbol_kind
                .filter(|_| symbol_node)
                .map(|kind| kind.as_str()),
            line: entity
                .span
                .filter(|_| symbol_node)
                .map(|span| span.start_line),
            entity: symbol_node.then(|| entity.id.get()),
        });
        match entity.kind {
            EntityKind::File => node.files += 1,
            _ => node.symbols += 1,
        }
        owner.insert(entity.id, id);
    }

    let mut edges: BTreeMap<(String, String), GraphEdge> = BTreeMap::new();
    let mut unresolved: HashMap<String, u32> = HashMap::new();
    let mut external: HashMap<String, u32> = HashMap::new();
    for edge in &graph.edges {
        if edge.kind == EdgeKind::Contains
            || (!request.kinds.is_empty() && !request.kinds.contains(&edge.kind))
        {
            continue;
        }
        let Some(source) = owner.get(&edge.source) else {
            continue;
        };
        let target = match (edge.target, &edge.target_key) {
            (Some(target), _) => match owner.get(&target) {
                Some(t) => t.clone(),
                None => continue,
            },
            (None, Some(key)) => {
                if edge.resolution == Resolution::External {
                    *external.entry(source.clone()).or_default() += 1;
                    let package = key.strip_prefix("external:").unwrap_or(key);
                    if request.include_external
                        && edge.kind == EdgeKind::Imports
                        && !package.starts_with("builtin:")
                    {
                        let id = format!("external:{package}");
                        nodes.entry(id.clone()).or_insert_with(|| GraphNode {
                            id: id.clone(),
                            kind: "external",
                            files: 0,
                            symbols: 0,
                            symbol_kind: None,
                            line: None,
                            entity: None,
                        });
                        id
                    } else {
                        continue;
                    }
                } else {
                    *unresolved.entry(source.clone()).or_default() += 1;
                    continue;
                }
            }
            (None, None) => continue,
        };
        if *source == target {
            continue;
        }
        let entry = edges
            .entry((source.clone(), target.clone()))
            .or_insert_with(|| GraphEdge {
                source: source.clone(),
                target,
                kinds: BTreeMap::new(),
                weight: 0,
                candidates: 0,
            });
        *entry
            .kinds
            .entry(edge.kind.as_str().to_owned())
            .or_default() += 1;
        entry.weight += 1;
        if edge.resolution == Resolution::Candidates {
            entry.candidates += 1;
        }
    }

    // Select nodes: the neighbourhood of the focus, or everything.
    let mut keep: HashSet<String> = match &request.focus {
        Some(focus) => {
            let focus = focus.trim_end_matches('/');
            let starts: Vec<String> = nodes
                .keys()
                .filter(|id| {
                    *id == focus
                        || id.starts_with(&format!("{focus}/"))
                        || id.starts_with(&format!("{focus}#"))
                })
                .cloned()
                .collect();
            let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
            for (s, t) in edges.keys() {
                adjacency.entry(s).or_default().push(t);
                adjacency.entry(t).or_default().push(s);
            }
            let mut seen: HashSet<String> = starts.iter().cloned().collect();
            let mut queue: VecDeque<(String, u32)> = starts.into_iter().map(|s| (s, 0)).collect();
            while let Some((id, d)) = queue.pop_front() {
                if d >= request.depth {
                    continue;
                }
                for next in adjacency.get(id.as_str()).into_iter().flatten() {
                    if seen.insert((*next).to_owned()) {
                        queue.push_back(((*next).to_owned(), d + 1));
                    }
                }
            }
            seen
        }
        None => nodes.keys().cloned().collect(),
    };
    let mut truncated = false;
    if keep.len() > request.max_nodes {
        truncated = true;
        let mut degree: HashMap<&str, u32> = HashMap::new();
        for e in edges.values() {
            *degree.entry(e.source.as_str()).or_default() += e.weight;
            *degree.entry(e.target.as_str()).or_default() += e.weight;
        }
        let focus = request.focus.as_deref().unwrap_or("\u{0}");
        let mut ranked: Vec<String> = keep.iter().cloned().collect();
        ranked.sort_by(|a, b| {
            let fa = a.starts_with(focus);
            let fb = b.starts_with(focus);
            fb.cmp(&fa)
                .then_with(|| degree.get(b.as_str()).cmp(&degree.get(a.as_str())))
                .then_with(|| a.cmp(b))
        });
        ranked.truncate(request.max_nodes);
        keep = ranked.into_iter().collect();
    }

    let nodes: Vec<GraphNode> = nodes
        .into_values()
        .filter(|n| keep.contains(&n.id))
        .collect();
    let edges: Vec<GraphEdge> = edges
        .into_values()
        .filter(|e| keep.contains(&e.source) && keep.contains(&e.target))
        .collect();
    GraphView {
        snapshot: snapshot.get(),
        level,
        focus: request.focus.clone(),
        unresolved: keep.iter().filter_map(|id| unresolved.get(id)).sum(),
        external: keep.iter().filter_map(|id| external.get(id)).sum(),
        nodes,
        edges,
        truncated,
    }
}
