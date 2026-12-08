//! Read-only access to one snapshot's graph.
//!
//! Graph algorithms (impact, flow, cycles) are written against [`GraphRead`]
//! so that they do not depend on how a snapshot is stored. They only ever
//! ask for one node or the neighbours of one node at a time, which keeps
//! every traversal bounded by its [`Budget`](crate::Budget).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ids::{EdgeId, EntityId};
use crate::model::{Confidence, EdgeKind, EntityKind, Resolution, SymbolKind};

/// Which way to follow edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// From source to target: what this node uses.
    Outgoing,
    /// From target to source: what uses this node.
    Incoming,
}

/// A node as seen by graph algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node<'a> {
    /// Entity id.
    pub id: EntityId,
    /// Entity kind.
    pub kind: EntityKind,
    /// Symbol kind, for symbols.
    pub symbol_kind: Option<SymbolKind>,
    /// Short name.
    pub name: &'a str,
    /// Qualified name.
    pub qualified_name: &'a str,
    /// Project-relative path of the file that declares it.
    pub path: Option<&'a Path>,
    /// First line (1-based) of the declaration.
    pub line: Option<u32>,
    /// Containing entity.
    pub parent: Option<EntityId>,
}

/// One edge seen from one of its ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbor {
    /// Edge id.
    pub edge: EdgeId,
    /// Relationship kind.
    pub kind: EdgeKind,
    /// The entity at the other end.
    pub node: EntityId,
    /// Resolution state.
    pub resolution: Resolution,
    /// Confidence grade.
    pub confidence: Confidence,
    /// Line of the observation in the source entity's file.
    pub line: Option<u32>,
    /// Number of plausible targets for a candidate resolution (the edge
    /// points at the best one); 0 or 1 otherwise.
    pub candidates: u32,
}

/// A reference whose target is not an entity of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dangling {
    /// Edge id.
    pub edge: EdgeId,
    /// Relationship kind.
    pub kind: EdgeKind,
    /// What the reference names (`unresolved:<name>`, `external:<module>`).
    pub key: String,
    /// `Unresolved` or `External`.
    pub resolution: Resolution,
    /// Line of the observation in the source entity's file.
    pub line: Option<u32>,
}

/// Read access to the nodes and resolved edges of one snapshot.
///
/// Edges whose target could not be resolved inside the project are not
/// neighbours of anything; implementations report them through
/// [`GraphRead::unresolved`] instead.
pub trait GraphRead {
    /// Looks up a node.
    fn node(&self, id: EntityId) -> Option<Node<'_>>;

    /// Neighbours of `id` in `direction`, restricted to `kinds` (all kinds
    /// when empty), in a stable order.
    fn neighbors(&self, id: EntityId, direction: Direction, kinds: &[EdgeKind]) -> Vec<Neighbor>;

    /// Entities directly contained in `id`.
    fn children(&self, id: EntityId) -> Vec<EntityId>;

    /// Number of references from `id` that are unresolved or external.
    fn unresolved(&self, id: EntityId) -> usize;

    /// References from `id` that are unresolved or external, restricted to
    /// `kinds` (all kinds when empty).
    fn dangling(&self, id: EntityId, kinds: &[EdgeKind]) -> Vec<Dangling>;

    /// Every file entity, in a stable order.
    fn files(&self) -> Vec<EntityId>;
}

/// Relationship kinds that express a dependency of the source on the
/// target (everything but containment).
pub const DEPENDENCY_KINDS: [EdgeKind; 7] = [
    EdgeKind::Calls,
    EdgeKind::References,
    EdgeKind::Imports,
    EdgeKind::Exports,
    EdgeKind::Inherits,
    EdgeKind::Implements,
    EdgeKind::DependsOn,
];
