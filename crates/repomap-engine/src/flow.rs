//! Static flow queries: callees or callers of a symbol, paths between two
//! symbols, and how a symbol's flow changed between two revisions.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use repomap_analysis::algo::{self, FlowEdge, Trace};
use repomap_core::{
    AppDirs, Budget, CancellationToken, Config, Dangling, Direction, EdgeKind, EntityId,
    EntityKind, GraphRead, Resolution, SnapshotId, Truncation,
};
use repomap_storage::paths::display_path;
use repomap_storage::{GraphIndex, SnapshotGraph};
use rusqlite::Connection;
use serde::Serialize;

use crate::changes::{self, SnapshotRef};
use crate::error::{Error, Result};
use crate::project;
use crate::target::{EntityRef, symbol_in};

fn display_name<G: GraphRead + ?Sized>(graph: &G, id: EntityId) -> String {
    graph
        .node(id)
        .map(|n| {
            if n.kind == EntityKind::File {
                n.path
                    .map(display_path)
                    .unwrap_or_else(|| n.name.to_owned())
            } else {
                n.qualified_name.to_owned()
            }
        })
        .unwrap_or_else(|| format!("id:{}", id.get()))
}

fn location<G: GraphRead + ?Sized>(graph: &G, id: EntityId, line: Option<u32>) -> Option<String> {
    let path = display_path(graph.node(id)?.path?);
    Some(match line {
        Some(line) => format!("{path}:{line}"),
        None => path,
    })
}

/// A relationship in a flow, oriented from caller to callee.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlowStep {
    /// Relationship kind.
    pub kind: &'static str,
    /// Caller entity id.
    pub source: i64,
    /// Caller name.
    pub source_name: String,
    /// Callee entity id.
    pub target: i64,
    /// Callee name.
    pub target_name: String,
    /// File and line of the call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Confidence grade.
    pub confidence: &'static str,
    /// Resolution state (`resolved` or `candidates`).
    pub resolution: &'static str,
    /// Plausible targets when the resolution is a candidate: the callee may
    /// be any of them (dynamic dispatch, ambiguous names).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<u32>,
    /// Leads back to an entity already reached; not followed further.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub revisit: bool,
}

impl FlowStep {
    fn of<G: GraphRead + ?Sized>(graph: &G, e: &FlowEdge) -> Self {
        Self {
            kind: e.kind.as_str(),
            source: e.source.get(),
            source_name: display_name(graph, e.source),
            target: e.target.get(),
            target_name: display_name(graph, e.target),
            at: location(graph, e.source, e.line),
            confidence: e.confidence.as_str(),
            resolution: e.resolution.as_str(),
            candidates: (e.resolution == Resolution::Candidates).then_some(e.candidates),
            revisit: e.revisit,
        }
    }

    fn key(&self) -> (&'static str, i64, i64) {
        (self.kind, self.source, self.target)
    }
}

/// A reference out of the flow that could not be followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenEnd {
    /// Entity making the reference.
    pub source: i64,
    /// Its name.
    pub source_name: String,
    /// Relationship kind.
    pub kind: &'static str,
    /// What the reference names.
    pub target: String,
    /// `unresolved` or `external`.
    pub resolution: &'static str,
    /// File and line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

impl OpenEnd {
    fn of<G: GraphRead + ?Sized>(graph: &G, source: EntityId, d: &Dangling) -> Self {
        let target = d
            .key
            .strip_prefix("unresolved:")
            .or_else(|| d.key.strip_prefix("external:"))
            .unwrap_or(&d.key)
            .to_owned();
        Self {
            source: source.get(),
            source_name: display_name(graph, source),
            kind: d.kind.as_str(),
            target,
            resolution: d.resolution.as_str(),
            at: location(graph, source, d.line),
        }
    }

    fn key(&self) -> (i64, &'static str, &str) {
        (self.source, self.kind, &self.target)
    }
}

/// A reached entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlowEntity {
    /// The entity.
    #[serde(flatten)]
    pub entity: EntityRef,
    /// Edges from the start.
    pub depth: u32,
}

/// Result of `flow --symbol`.
#[derive(Debug, Clone, Serialize)]
pub struct FlowReport {
    /// Snapshot analyzed.
    pub snapshot: i64,
    /// The start symbol.
    pub root: EntityRef,
    /// `outgoing` (callees) or `incoming` (callers).
    pub direction: Direction,
    /// Reached entities, start first, breadth first.
    pub nodes: Vec<FlowEntity>,
    /// Traversed relationships.
    pub edges: Vec<FlowStep>,
    /// References that leave the project or could not be resolved.
    pub open_ends: Vec<OpenEnd>,
    /// Entities whose neighbours were not explored because of a limit.
    pub frontier: Vec<i64>,
    /// Why the traversal stopped early, if it did.
    pub truncated: Option<Truncation>,
}

fn report_trace(
    graph: &GraphIndex<'_>,
    snapshot: SnapshotId,
    root: EntityId,
    direction: Direction,
    trace: &Trace,
) -> Option<FlowReport> {
    Some(FlowReport {
        snapshot: snapshot.get(),
        root: EntityRef::of(graph, root)?,
        direction,
        nodes: trace
            .nodes
            .iter()
            .filter_map(|n| {
                Some(FlowEntity {
                    entity: EntityRef::of(graph, n.id)?,
                    depth: n.depth,
                })
            })
            .collect(),
        edges: trace.edges.iter().map(|e| FlowStep::of(graph, e)).collect(),
        open_ends: trace
            .dangling
            .iter()
            .map(|(s, d)| OpenEnd::of(graph, *s, d))
            .collect(),
        frontier: trace.frontier.iter().map(|id| id.get()).collect(),
        truncated: trace.truncation,
    })
}

fn find(graph: &SnapshotGraph, query: &str, snapshot: SnapshotId) -> Result<EntityId> {
    symbol_in(graph, query)?.ok_or_else(|| {
        Error::Usage(format!(
            "symbol `{query}` is not in snapshot snap:{}",
            snapshot.get()
        ))
    })
}

/// Traces callees or callers of a symbol in the current snapshot.
pub fn trace(
    conn: &Connection,
    snapshot: SnapshotId,
    symbol: &str,
    direction: Direction,
    kinds: &[EdgeKind],
    budget: &Budget,
) -> Result<FlowReport> {
    let stored = repomap_storage::load_graph(conn, snapshot)?;
    let graph = GraphIndex::new(&stored);
    let root = find(&stored, symbol, snapshot)?;
    let result = algo::trace(&graph, root, direction, kinds, budget);
    report_trace(&graph, snapshot, root, direction, &result)
        .ok_or_else(|| Error::Usage(format!("symbol `{symbol}` vanished")))
}

/// One path between two symbols.
#[derive(Debug, Clone, Serialize)]
pub struct PathEntry {
    /// Number of relationships.
    pub length: usize,
    /// Weakest confidence along the path.
    pub confidence: &'static str,
    /// Whether any step is a candidate resolution.
    pub candidate: bool,
    /// The steps, from the start to the goal.
    pub steps: Vec<FlowStep>,
}

/// Result of `flow --from-symbol --to-symbol`.
#[derive(Debug, Clone, Serialize)]
pub struct PathsReport {
    /// Snapshot analyzed.
    pub snapshot: i64,
    /// Start symbol.
    pub from: EntityRef,
    /// Goal symbol.
    pub to: EntityRef,
    /// Paths, shortest first, stronger confidence first among equals.
    pub paths: Vec<PathEntry>,
    /// Why the search stopped early, if it did.
    pub truncated: Option<Truncation>,
}

/// Finds paths between two symbols of the current snapshot.
pub fn paths(
    conn: &Connection,
    snapshot: SnapshotId,
    from: &str,
    to: &str,
    kinds: &[EdgeKind],
    budget: &Budget,
) -> Result<PathsReport> {
    let stored = repomap_storage::load_graph(conn, snapshot)?;
    let graph = GraphIndex::new(&stored);
    let start = find(&stored, from, snapshot)?;
    let goal = find(&stored, to, snapshot)?;
    let found = algo::paths(&graph, start, goal, kinds, budget);
    let missing = || Error::Usage("symbol vanished".to_owned());
    Ok(PathsReport {
        snapshot: snapshot.get(),
        from: EntityRef::of(&graph, start).ok_or_else(missing)?,
        to: EntityRef::of(&graph, goal).ok_or_else(missing)?,
        paths: found
            .paths
            .iter()
            .map(|p| PathEntry {
                length: p.edges.len(),
                confidence: p.confidence.as_str(),
                candidate: p.candidate,
                steps: p.edges.iter().map(|e| FlowStep::of(&graph, e)).collect(),
            })
            .collect(),
        truncated: found.truncation,
    })
}

/// What to compare.
#[derive(Debug, Clone)]
pub struct FlowDiffRequest {
    /// Base revision (defaults as for `diff`).
    pub from: Option<String>,
    /// Target revision (default `WORKTREE`).
    pub to: Option<String>,
    /// Symbol whose flow is compared.
    pub symbol: String,
    /// Callees or callers.
    pub direction: Direction,
    /// Relationship kinds (calls when empty).
    pub kinds: Vec<EdgeKind>,
}

/// A relationship whose resolution or confidence changed.
#[derive(Debug, Clone, Serialize)]
pub struct StepChange {
    /// Before.
    pub before: FlowStep,
    /// After.
    pub after: FlowStep,
}

/// Result of `flow-diff`.
#[derive(Debug, Clone, Serialize)]
pub struct FlowDiffReport {
    /// Base.
    pub from: SnapshotRef,
    /// Target.
    pub to: SnapshotRef,
    /// The symbol.
    pub root: EntityRef,
    /// Whether the symbol exists in the base and in the target.
    pub exists: [bool; 2],
    /// `outgoing` (callees) or `incoming` (callers).
    pub direction: Direction,
    /// Entities reachable only in the target.
    pub added_nodes: Vec<FlowEntity>,
    /// Entities reachable only in the base.
    pub removed_nodes: Vec<FlowEntity>,
    /// Relationships only in the target flow.
    pub added_edges: Vec<FlowStep>,
    /// Relationships only in the base flow.
    pub removed_edges: Vec<FlowStep>,
    /// Relationships in both whose resolution or confidence changed.
    pub changed_edges: Vec<StepChange>,
    /// Open ends only in the target.
    pub added_open_ends: Vec<OpenEnd>,
    /// Open ends only in the base.
    pub removed_open_ends: Vec<OpenEnd>,
    /// Callers of the symbol in the target (reverse impact), when the flow
    /// changed: who may observe the difference.
    pub affected_callers: Vec<FlowEntity>,
    /// Why a traversal stopped early, if one did.
    pub truncated: Option<Truncation>,
}

impl FlowDiffReport {
    /// Whether the flows differ.
    pub fn changed(&self) -> bool {
        !(self.added_nodes.is_empty()
            && self.removed_nodes.is_empty()
            && self.added_edges.is_empty()
            && self.removed_edges.is_empty()
            && self.changed_edges.is_empty()
            && self.added_open_ends.is_empty()
            && self.removed_open_ends.is_empty())
    }
}

fn traced(
    graph: &GraphIndex<'_>,
    snapshot: SnapshotId,
    root: EntityId,
    request: &FlowDiffRequest,
    budget: &Budget,
) -> Option<FlowReport> {
    graph.contains(root).then(|| {
        let t = algo::trace(graph, root, request.direction, &request.kinds, budget);
        report_trace(graph, snapshot, root, request.direction, &t)
    })?
}

/// Compares the flow of a symbol between two revisions.
pub fn diff(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    request: &FlowDiffRequest,
    budget: &Budget,
    cancel: &CancellationToken,
) -> Result<FlowDiffReport> {
    let root = project::resolve_root(root)?;
    let (from, to) = changes::range(
        dirs,
        &root,
        config,
        request.from.as_deref(),
        request.to.as_deref(),
        cancel,
    )?;
    let conn = changes::reader(dirs, &root)?;
    let (old_id, new_id) = (SnapshotId::new(from.snapshot), SnapshotId::new(to.snapshot));
    let old_graph = repomap_storage::load_graph(&conn, old_id)?;
    let new_graph = repomap_storage::load_graph(&conn, new_id)?;
    let (old, new) = (GraphIndex::new(&old_graph), GraphIndex::new(&new_graph));
    let symbol = match symbol_in(&new_graph, &request.symbol)? {
        Some(id) => id,
        None => symbol_in(&old_graph, &request.symbol)?.ok_or_else(|| {
            Error::Usage(format!(
                "symbol `{}` is in neither snap:{} nor snap:{}",
                request.symbol, from.snapshot, to.snapshot
            ))
        })?,
    };
    let before = traced(&old, old_id, symbol, request, budget);
    let after = traced(&new, new_id, symbol, request, budget);
    let root_ref = after
        .as_ref()
        .or(before.as_ref())
        .map(|r| r.root.clone())
        .ok_or_else(|| Error::Usage("symbol vanished".to_owned()))?;
    let empty = |snapshot: i64| FlowReport {
        snapshot,
        root: root_ref.clone(),
        direction: request.direction,
        nodes: Vec::new(),
        edges: Vec::new(),
        open_ends: Vec::new(),
        frontier: Vec::new(),
        truncated: None,
    };
    let exists = [before.is_some(), after.is_some()];
    let before = before.unwrap_or_else(|| empty(from.snapshot));
    let after = after.unwrap_or_else(|| empty(to.snapshot));

    let nodes_before: HashMap<i64, &FlowEntity> =
        before.nodes.iter().map(|n| (n.entity.entity, n)).collect();
    let nodes_after: HashMap<i64, &FlowEntity> =
        after.nodes.iter().map(|n| (n.entity.entity, n)).collect();
    let added_nodes = after
        .nodes
        .iter()
        .filter(|n| !nodes_before.contains_key(&n.entity.entity))
        .cloned()
        .collect();
    let removed_nodes = before
        .nodes
        .iter()
        .filter(|n| !nodes_after.contains_key(&n.entity.entity))
        .cloned()
        .collect();

    let edges_before: BTreeMap<_, &FlowStep> = before.edges.iter().map(|e| (e.key(), e)).collect();
    let edges_after: BTreeMap<_, &FlowStep> = after.edges.iter().map(|e| (e.key(), e)).collect();
    let added_edges = after
        .edges
        .iter()
        .filter(|e| !edges_before.contains_key(&e.key()))
        .cloned()
        .collect();
    let removed_edges = before
        .edges
        .iter()
        .filter(|e| !edges_after.contains_key(&e.key()))
        .cloned()
        .collect();
    let changed_edges: Vec<StepChange> = edges_after
        .iter()
        .filter_map(|(k, a)| {
            let b = edges_before.get(k)?;
            (b.resolution != a.resolution
                || b.confidence != a.confidence
                || b.candidates != a.candidates)
                .then(|| StepChange {
                    before: (*b).clone(),
                    after: (*a).clone(),
                })
        })
        .collect();

    let ends_before: HashSet<_> = before.open_ends.iter().map(OpenEnd::key).collect();
    let ends_after: HashSet<_> = after.open_ends.iter().map(OpenEnd::key).collect();
    let added_open_ends = after
        .open_ends
        .iter()
        .filter(|o| !ends_before.contains(&o.key()))
        .cloned()
        .collect();
    let removed_open_ends = before
        .open_ends
        .iter()
        .filter(|o| !ends_after.contains(&o.key()))
        .cloned()
        .collect();

    let mut report = FlowDiffReport {
        from,
        to,
        root: root_ref,
        exists,
        direction: request.direction,
        added_nodes,
        removed_nodes,
        added_edges,
        removed_edges,
        changed_edges,
        added_open_ends,
        removed_open_ends,
        affected_callers: Vec::new(),
        truncated: before.truncated.or(after.truncated),
    };
    if report.changed() {
        let (graph, present) = if exists[1] {
            (&new, true)
        } else {
            (&old, exists[0])
        };
        if present {
            let impact = algo::impact(
                graph,
                &[symbol],
                &[EdgeKind::Calls],
                &Budget {
                    max_depth: 2,
                    ..budget.clone()
                },
            );
            report.affected_callers = impact
                .reached
                .iter()
                .filter_map(|r| {
                    Some(FlowEntity {
                        entity: EntityRef::of(graph, r.id)?,
                        depth: r.depth,
                    })
                })
                .collect();
        }
    }
    Ok(report)
}
