//! A small in-memory graph for algorithm tests.

use std::collections::BTreeMap;
use std::path::PathBuf;

use repomap_core::{
    Confidence, Dangling, Direction, EdgeId, EdgeKind, EntityId, EntityKind, GraphRead, Neighbor,
    Node, Resolution, SymbolKind,
};

#[derive(Debug, Clone)]
struct Entity {
    kind: EntityKind,
    name: String,
    path: Option<PathBuf>,
    parent: Option<EntityId>,
}

#[derive(Debug, Default)]
pub(crate) struct Fixture {
    entities: BTreeMap<EntityId, Entity>,
    edges: Vec<(EdgeId, EdgeKind, EntityId, EntityId, Confidence, Resolution)>,
    dangling: Vec<(EntityId, Dangling)>,
}

impl Fixture {
    pub(crate) fn file(&mut self, id: i64, path: &str) -> EntityId {
        let id = EntityId::new(id);
        self.entities.insert(
            id,
            Entity {
                kind: EntityKind::File,
                name: path.rsplit('/').next().unwrap_or(path).to_owned(),
                path: Some(PathBuf::from(path)),
                parent: None,
            },
        );
        id
    }

    pub(crate) fn symbol(&mut self, id: i64, name: &str, path: &str) -> EntityId {
        let id = EntityId::new(id);
        self.entities.insert(
            id,
            Entity {
                kind: EntityKind::Symbol,
                name: name.to_owned(),
                path: Some(PathBuf::from(path)),
                parent: None,
            },
        );
        id
    }

    pub(crate) fn child(&mut self, id: i64, name: &str, parent: EntityId) -> EntityId {
        let path = self.entities[&parent].path.clone();
        let id = EntityId::new(id);
        self.entities.insert(
            id,
            Entity {
                kind: EntityKind::Symbol,
                name: name.to_owned(),
                path,
                parent: Some(parent),
            },
        );
        id
    }

    pub(crate) fn edge(
        &mut self,
        id: i64,
        kind: EdgeKind,
        source: EntityId,
        target: EntityId,
        confidence: Confidence,
        resolution: Resolution,
    ) {
        self.edges.push((
            EdgeId::new(id),
            kind,
            source,
            target,
            confidence,
            resolution,
        ));
    }
}

impl Fixture {
    pub(crate) fn unresolved_call(&mut self, id: i64, source: EntityId, name: &str) {
        self.dangling.push((
            source,
            Dangling {
                edge: EdgeId::new(id),
                kind: EdgeKind::Calls,
                key: format!("unresolved:{name}"),
                resolution: Resolution::Unresolved,
                line: Some(1),
            },
        ));
    }
}

impl GraphRead for Fixture {
    fn node(&self, id: EntityId) -> Option<Node<'_>> {
        let e = self.entities.get(&id)?;
        Some(Node {
            id,
            kind: e.kind,
            symbol_kind: (e.kind == EntityKind::Symbol).then_some(SymbolKind::Function),
            name: &e.name,
            qualified_name: &e.name,
            path: e.path.as_deref(),
            line: Some(1),
            parent: e.parent,
        })
    }

    fn neighbors(&self, id: EntityId, direction: Direction, kinds: &[EdgeKind]) -> Vec<Neighbor> {
        self.edges
            .iter()
            .filter(|e| kinds.is_empty() || kinds.contains(&e.1))
            .filter_map(|&(edge, kind, s, t, confidence, resolution)| {
                let node = match direction {
                    Direction::Outgoing if s == id => t,
                    Direction::Incoming if t == id => s,
                    _ => return None,
                };
                Some(Neighbor {
                    edge,
                    kind,
                    node,
                    resolution,
                    confidence,
                    line: Some(1),
                    candidates: u32::from(resolution == Resolution::Candidates) * 2,
                })
            })
            .collect()
    }

    fn children(&self, id: EntityId) -> Vec<EntityId> {
        self.entities
            .iter()
            .filter(|(_, e)| e.parent == Some(id))
            .map(|(&k, _)| k)
            .collect()
    }

    fn unresolved(&self, id: EntityId) -> usize {
        self.dangling.iter().filter(|(s, _)| *s == id).count()
    }

    fn dangling(&self, id: EntityId, kinds: &[EdgeKind]) -> Vec<Dangling> {
        self.dangling
            .iter()
            .filter(|(s, d)| *s == id && (kinds.is_empty() || kinds.contains(&d.kind)))
            .map(|(_, d)| d.clone())
            .collect()
    }

    fn files(&self) -> Vec<EntityId> {
        self.entities
            .iter()
            .filter(|(_, e)| e.kind == EntityKind::File)
            .map(|(&k, _)| k)
            .collect()
    }
}
