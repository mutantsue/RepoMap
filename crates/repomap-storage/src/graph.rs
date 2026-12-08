//! An in-memory [`GraphRead`] index over a loaded snapshot.

use std::collections::HashMap;

use repomap_core::{
    Dangling, Direction, EdgeKind, EntityId, EntityKind, GraphRead, Neighbor, Node, Resolution,
};

use crate::query::SnapshotGraph;

/// Adjacency lists over a [`SnapshotGraph`].
#[derive(Debug)]
pub struct GraphIndex<'a> {
    graph: &'a SnapshotGraph,
    position: HashMap<EntityId, usize>,
    outgoing: Vec<Vec<usize>>,
    incoming: Vec<Vec<usize>>,
    children: Vec<Vec<EntityId>>,
    unresolved: Vec<Vec<usize>>,
}

impl<'a> GraphIndex<'a> {
    /// Indexes `graph`. Edges to entities that are not part of the snapshot
    /// are ignored.
    pub fn new(graph: &'a SnapshotGraph) -> Self {
        let n = graph.entities.len();
        let position: HashMap<EntityId, usize> = graph
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id, i))
            .collect();
        let mut outgoing = vec![Vec::new(); n];
        let mut incoming = vec![Vec::new(); n];
        let mut children = vec![Vec::new(); n];
        let mut unresolved = vec![Vec::new(); n];
        for (i, edge) in graph.edges.iter().enumerate() {
            let Some(&source) = position.get(&edge.source) else {
                continue;
            };
            match edge.target.and_then(|t| position.get(&t)) {
                Some(&target) => {
                    outgoing[source].push(i);
                    incoming[target].push(i);
                }
                None if edge.kind != EdgeKind::Contains
                    && matches!(
                        edge.resolution,
                        Resolution::Unresolved | Resolution::External
                    ) =>
                {
                    unresolved[source].push(i);
                }
                None => {}
            }
        }
        for entity in &graph.entities {
            if let Some(&parent) = entity.parent.as_ref().and_then(|p| position.get(p)) {
                children[parent].push(entity.id);
            }
        }
        Self {
            graph,
            position,
            outgoing,
            incoming,
            children,
            unresolved,
        }
    }

    /// The indexed snapshot.
    pub fn graph(&self) -> &'a SnapshotGraph {
        self.graph
    }

    /// Whether the snapshot contains `id`.
    pub fn contains(&self, id: EntityId) -> bool {
        self.position.contains_key(&id)
    }
}

impl GraphRead for GraphIndex<'_> {
    fn node(&self, id: EntityId) -> Option<Node<'_>> {
        let e = &self.graph.entities[*self.position.get(&id)?];
        Some(Node {
            id: e.id,
            kind: e.kind,
            symbol_kind: e.symbol_kind,
            name: &e.name,
            qualified_name: &e.qualified_name,
            path: e.path.as_deref(),
            line: e.span.map(|s| s.start_line),
            parent: e.parent,
        })
    }

    fn neighbors(&self, id: EntityId, direction: Direction, kinds: &[EdgeKind]) -> Vec<Neighbor> {
        let Some(&at) = self.position.get(&id) else {
            return Vec::new();
        };
        let list = match direction {
            Direction::Outgoing => &self.outgoing[at],
            Direction::Incoming => &self.incoming[at],
        };
        list.iter()
            .map(|&i| &self.graph.edges[i])
            .filter(|e| kinds.is_empty() || kinds.contains(&e.kind))
            .filter_map(|e| {
                let node = match direction {
                    Direction::Outgoing => e.target?,
                    Direction::Incoming => e.source,
                };
                Some(Neighbor {
                    edge: e.id,
                    kind: e.kind,
                    node,
                    resolution: e.resolution,
                    confidence: e.confidence,
                    line: e.site_line,
                    candidates: e.candidate_count,
                })
            })
            .collect()
    }

    fn children(&self, id: EntityId) -> Vec<EntityId> {
        self.position
            .get(&id)
            .map(|&i| self.children[i].clone())
            .unwrap_or_default()
    }

    fn unresolved(&self, id: EntityId) -> usize {
        self.position
            .get(&id)
            .map_or(0, |&i| self.unresolved[i].len())
    }

    fn dangling(&self, id: EntityId, kinds: &[EdgeKind]) -> Vec<Dangling> {
        let Some(&at) = self.position.get(&id) else {
            return Vec::new();
        };
        self.unresolved[at]
            .iter()
            .map(|&i| &self.graph.edges[i])
            .filter(|e| kinds.is_empty() || kinds.contains(&e.kind))
            .map(|e| Dangling {
                edge: e.id,
                kind: e.kind,
                key: e.target_key.clone().unwrap_or_default(),
                resolution: e.resolution,
                line: e.site_line,
            })
            .collect()
    }

    fn files(&self) -> Vec<EntityId> {
        self.graph
            .entities
            .iter()
            .filter(|e| e.kind == EntityKind::File)
            .map(|e| e.id)
            .collect()
    }
}
