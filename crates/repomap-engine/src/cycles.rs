//! Dependency cycles at file, module, or package level.

use std::collections::{BTreeMap, HashMap};

use repomap_analysis::algo;
use repomap_core::{EdgeKind, SnapshotId};
use repomap_storage::SnapshotGraph;
use serde::Serialize;

use crate::graph::{self, GraphLevel, GraphRequest};

/// What to look for.
#[derive(Debug, Clone)]
pub struct CyclesRequest {
    /// Aggregation level.
    pub level: GraphLevel,
    /// Relationship kinds that count (all but containment when empty).
    pub kinds: Vec<EdgeKind>,
    /// Also count edges that are only candidate resolutions (name matches
    /// with several possible targets). Off by default: they produce cycles
    /// that do not exist.
    pub include_candidates: bool,
}

/// An edge inside a cycle group.
#[derive(Debug, Clone, Serialize)]
pub struct CycleEdge {
    /// Source node.
    pub source: String,
    /// Target node.
    pub target: String,
    /// Underlying symbol-level edges.
    pub weight: u32,
    /// Of those, candidate resolutions.
    pub candidates: u32,
    /// Count per relationship kind.
    pub kinds: BTreeMap<String, u32>,
}

/// A strongly connected group of nodes.
#[derive(Debug, Clone, Serialize)]
pub struct CycleGroup {
    /// Nodes in the group, sorted.
    pub nodes: Vec<String>,
    /// Edges between nodes of the group.
    pub edges: Vec<CycleEdge>,
    /// A shortest cycle through the first node (first and last are equal).
    pub example: Vec<String>,
    /// The lightest edges of the group: the cheapest places to start
    /// breaking it.
    pub weakest: Vec<CycleEdge>,
}

/// Result of `cycles`.
#[derive(Debug, Clone, Serialize)]
pub struct CyclesReport {
    /// Snapshot analyzed.
    pub snapshot: i64,
    /// Aggregation level.
    pub level: GraphLevel,
    /// Nodes in the projection.
    pub nodes: usize,
    /// Edges in the projection.
    pub edges: usize,
    /// Cycle groups, largest first.
    pub groups: Vec<CycleGroup>,
}

/// Finds cycle groups in the projection of `stored` at the requested level.
pub fn run(snapshot: SnapshotId, stored: &SnapshotGraph, request: &CyclesRequest) -> CyclesReport {
    let view = graph::build(
        snapshot,
        stored,
        &GraphRequest {
            level: request.level,
            focus: None,
            depth: 0,
            max_nodes: usize::MAX,
            include_external: false,
            kinds: request.kinds.clone(),
        },
    );
    let index: HashMap<&str, usize> = view
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let mut adjacency = vec![Vec::new(); view.nodes.len()];
    let mut edge_at: HashMap<(usize, usize), &graph::GraphEdge> = HashMap::new();
    for e in view
        .edges
        .iter()
        .filter(|e| request.include_candidates || e.weight > e.candidates)
    {
        let (Some(&s), Some(&t)) = (index.get(e.source.as_str()), index.get(e.target.as_str()))
        else {
            continue;
        };
        adjacency[s].push(t);
        edge_at.insert((s, t), e);
    }
    for list in &mut adjacency {
        list.sort_unstable();
    }
    let to_edge = |e: &graph::GraphEdge| CycleEdge {
        source: e.source.clone(),
        target: e.target.clone(),
        weight: e.weight,
        candidates: e.candidates,
        kinds: e.kinds.clone(),
    };
    let mut groups: Vec<CycleGroup> = algo::strongly_connected(&adjacency)
        .into_iter()
        .map(|component| {
            let mut edges: Vec<&graph::GraphEdge> = Vec::new();
            for &s in &component {
                for &t in &adjacency[s] {
                    if component.binary_search(&t).is_ok()
                        && let Some(e) = edge_at.get(&(s, t))
                    {
                        edges.push(e);
                    }
                }
            }
            let lightest = edges.iter().map(|e| e.weight).min().unwrap_or(0);
            CycleGroup {
                nodes: component
                    .iter()
                    .map(|&i| view.nodes[i].id.clone())
                    .collect(),
                example: algo::shortest_cycle(&adjacency, &component)
                    .into_iter()
                    .map(|i| view.nodes[i].id.clone())
                    .collect(),
                weakest: edges
                    .iter()
                    .filter(|e| e.weight == lightest)
                    .map(|e| to_edge(e))
                    .collect(),
                edges: edges.iter().map(|e| to_edge(e)).collect(),
            }
        })
        .collect();
    groups.sort_by(|a, b| {
        b.nodes
            .len()
            .cmp(&a.nodes.len())
            .then_with(|| a.nodes.cmp(&b.nodes))
    });
    CyclesReport {
        snapshot: snapshot.get(),
        level: request.level,
        nodes: view.nodes.len(),
        edges: view.edges.len(),
        groups,
    }
}
