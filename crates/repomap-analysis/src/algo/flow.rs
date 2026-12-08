//! Static flow: what a symbol reaches (or is reached from) through calls,
//! and bounded path search between two symbols.

use std::collections::{HashMap, HashSet, VecDeque};

use repomap_core::{
    Budget, Confidence, Dangling, Direction, EdgeId, EdgeKind, EntityId, GraphRead, Resolution,
    Truncation,
};

/// Relationship kinds followed by default: calls only.
pub const FLOW_KINDS: [EdgeKind; 1] = [EdgeKind::Calls];

/// A traversed edge, always oriented from caller (source) to callee
/// (target), whatever the traversal direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowEdge {
    /// Edge id.
    pub edge: EdgeId,
    /// Relationship kind.
    pub kind: EdgeKind,
    /// Caller.
    pub source: EntityId,
    /// Callee.
    pub target: EntityId,
    /// Edge confidence.
    pub confidence: Confidence,
    /// Edge resolution.
    pub resolution: Resolution,
    /// Plausible targets of a candidate resolution.
    pub candidates: u32,
    /// Observation line in the caller's file.
    pub line: Option<u32>,
    /// Whether the edge leads back to an entity already reached (a cycle or
    /// a shared callee); the traversal does not continue through it.
    pub revisit: bool,
}

/// A reached entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlowNode {
    /// Entity.
    pub id: EntityId,
    /// Edges from the start.
    pub depth: u32,
    /// The edge it was first reached through (`None` for the start).
    pub via: Option<EdgeId>,
}

/// Result of [`trace`].
#[derive(Debug, Clone, Default)]
pub struct Trace {
    /// Reached entities, start first, in breadth-first order.
    pub nodes: Vec<FlowNode>,
    /// Traversed edges.
    pub edges: Vec<FlowEdge>,
    /// Unresolved and external references of reached entities (callees
    /// direction only), with the entity that makes them.
    pub dangling: Vec<(EntityId, Dangling)>,
    /// Entities whose neighbours were not explored because of a limit.
    pub frontier: Vec<EntityId>,
    /// Why the traversal stopped early, if it did.
    pub truncation: Option<Truncation>,
}

fn oriented(
    at: EntityId,
    n: &repomap_core::Neighbor,
    direction: Direction,
) -> (EntityId, EntityId) {
    match direction {
        Direction::Outgoing => (at, n.node),
        Direction::Incoming => (n.node, at),
    }
}

/// Breadth-first flow from `start`: callees with [`Direction::Outgoing`],
/// callers with [`Direction::Incoming`]. Every entity is expanded once, so
/// cycles terminate; edges back into reached entities are kept and marked.
pub fn trace<G: GraphRead>(
    graph: &G,
    start: EntityId,
    direction: Direction,
    kinds: &[EdgeKind],
    budget: &Budget,
) -> Trace {
    let kinds: &[EdgeKind] = if kinds.is_empty() { &FLOW_KINDS } else { kinds };
    let mut out = Trace::default();
    if graph.node(start).is_none() {
        return out;
    }
    let mut seen: HashSet<EntityId> = HashSet::from([start]);
    out.nodes.push(FlowNode {
        id: start,
        depth: 0,
        via: None,
    });
    let mut queue = VecDeque::from([(start, 0u32)]);
    while let Some((at, depth)) = queue.pop_front() {
        if let Some(reason) = budget.interrupted() {
            out.truncation = Some(reason);
            out.frontier.push(at);
            out.frontier.extend(queue.iter().map(|&(id, _)| id));
            break;
        }
        let neighbors = graph.neighbors(at, direction, kinds);
        if depth >= budget.max_depth {
            if !neighbors.is_empty() {
                out.truncation.get_or_insert(Truncation::Depth);
                out.frontier.push(at);
            }
            continue;
        }
        if direction == Direction::Outgoing {
            out.dangling
                .extend(graph.dangling(at, kinds).into_iter().map(|d| (at, d)));
        }
        for n in neighbors {
            let (source, target) = oriented(at, &n, direction);
            let revisit = seen.contains(&n.node);
            if !revisit && seen.len() >= budget.max_nodes {
                out.truncation = Some(Truncation::Nodes);
                out.frontier.push(at);
                continue;
            }
            out.edges.push(FlowEdge {
                edge: n.edge,
                kind: n.kind,
                source,
                target,
                confidence: n.confidence,
                resolution: n.resolution,
                candidates: n.candidates,
                line: n.line,
                revisit,
            });
            if !revisit {
                seen.insert(n.node);
                out.nodes.push(FlowNode {
                    id: n.node,
                    depth: depth + 1,
                    via: Some(n.edge),
                });
                queue.push_back((n.node, depth + 1));
            }
        }
    }
    out.frontier.dedup();
    out
}

/// One path found by [`paths`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowPath {
    /// Edges from the start to the goal, oriented caller to callee.
    pub edges: Vec<FlowEdge>,
    /// Weakest confidence along the path.
    pub confidence: Confidence,
    /// Whether any edge is a candidate resolution.
    pub candidate: bool,
}

/// Result of [`paths`].
#[derive(Debug, Clone, Default)]
pub struct PathSearch {
    /// Paths ordered by length, then by confidence (strongest first).
    pub paths: Vec<FlowPath>,
    /// Why the search stopped early, if it did.
    pub truncation: Option<Truncation>,
}

/// Finds up to `budget.max_paths` simple paths from `from` to `to` following
/// outgoing edges of `kinds`, no longer than `budget.max_depth`, shortest
/// first. Only entities that can still reach the goal within the remaining
/// depth are expanded, and the number of expansions is bounded by
/// `budget.max_nodes`.
pub fn paths<G: GraphRead>(
    graph: &G,
    from: EntityId,
    to: EntityId,
    kinds: &[EdgeKind],
    budget: &Budget,
) -> PathSearch {
    let kinds: &[EdgeKind] = if kinds.is_empty() { &FLOW_KINDS } else { kinds };
    let mut out = PathSearch::default();
    if budget.max_paths == 0 || graph.node(from).is_none() || graph.node(to).is_none() {
        return out;
    }
    // Distance to the goal, by reverse breadth-first search.
    let mut distance: HashMap<EntityId, u32> = HashMap::from([(to, 0)]);
    let mut queue = VecDeque::from([to]);
    while let Some(at) = queue.pop_front() {
        let d = distance[&at];
        if d >= budget.max_depth {
            continue;
        }
        for n in graph.neighbors(at, Direction::Incoming, kinds) {
            if let std::collections::hash_map::Entry::Vacant(e) = distance.entry(n.node) {
                e.insert(d + 1);
                queue.push_back(n.node);
            }
        }
        if distance.len() > budget.max_nodes {
            out.truncation = Some(Truncation::Nodes);
            break;
        }
    }
    if !distance.contains_key(&from) {
        return out;
    }

    // Breadth-first over partial paths, pruned by the distance bound.
    let mut partial: VecDeque<(EntityId, Vec<FlowEdge>)> = VecDeque::from([(from, Vec::new())]);
    let mut expansions = 0usize;
    'search: while let Some((at, path)) = partial.pop_front() {
        if let Some(reason) = budget.interrupted() {
            out.truncation = Some(reason);
            break;
        }
        expansions += 1;
        if expansions > budget.max_nodes {
            out.truncation = Some(Truncation::Nodes);
            break;
        }
        let used = u32::try_from(path.len()).unwrap_or(u32::MAX);
        for n in graph.neighbors(at, Direction::Outgoing, kinds) {
            let Some(&remaining) = distance.get(&n.node) else {
                continue;
            };
            if used + 1 + remaining > budget.max_depth
                || n.node == from
                || path.iter().any(|e| e.target == n.node)
            {
                continue;
            }
            let mut next = path.clone();
            next.push(FlowEdge {
                edge: n.edge,
                kind: n.kind,
                source: at,
                target: n.node,
                confidence: n.confidence,
                resolution: n.resolution,
                candidates: n.candidates,
                line: n.line,
                revisit: false,
            });
            if n.node == to {
                if out.paths.len() >= budget.max_paths {
                    out.truncation = Some(Truncation::Paths);
                    break 'search;
                }
                out.paths.push(FlowPath {
                    confidence: next
                        .iter()
                        .fold(Confidence::Exact, |c, e| c.min(e.confidence)),
                    candidate: next.iter().any(|e| e.resolution == Resolution::Candidates),
                    edges: next,
                });
            } else {
                partial.push_back((n.node, next));
            }
        }
    }
    // Stable: equal lengths keep discovery order, stronger paths first.
    out.paths.sort_by(|a, b| {
        a.edges
            .len()
            .cmp(&b.edges.len())
            .then_with(|| a.confidence.cmp(&b.confidence))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algo::fixture::Fixture;
    use repomap_core::{Confidence as C, Resolution as R};

    fn diamond() -> (Fixture, Vec<EntityId>) {
        // a -> b -> d, a -> c -> d, d -> a (cycle), c -> e (candidate)
        let mut g = Fixture::default();
        let ids: Vec<EntityId> = ["a", "b", "c", "d", "e"]
            .iter()
            .enumerate()
            .map(|(i, n)| g.symbol(i as i64 + 1, n, "m.py"))
            .collect();
        let [a, b, c, d, e] = ids[..] else {
            unreachable!()
        };
        g.edge(10, EdgeKind::Calls, a, b, C::Exact, R::Resolved);
        g.edge(11, EdgeKind::Calls, a, c, C::High, R::Resolved);
        g.edge(12, EdgeKind::Calls, b, d, C::Exact, R::Resolved);
        g.edge(13, EdgeKind::Calls, c, d, C::Exact, R::Resolved);
        g.edge(14, EdgeKind::Calls, d, a, C::Exact, R::Resolved);
        g.edge(15, EdgeKind::Calls, c, e, C::Low, R::Candidates);
        g.unresolved_call(20, b, "mystery");
        (g, ids)
    }

    #[test]
    fn callees_terminate_on_cycles_and_label_dangling() {
        let (g, ids) = diamond();
        let t = trace(&g, ids[0], Direction::Outgoing, &[], &Budget::default());
        assert_eq!(t.truncation, None);
        let reached: Vec<_> = t.nodes.iter().map(|n| (n.id, n.depth)).collect();
        assert_eq!(
            reached,
            [
                (ids[0], 0),
                (ids[1], 1),
                (ids[2], 1),
                (ids[3], 2),
                (ids[4], 2)
            ]
        );
        let revisits: Vec<_> = t
            .edges
            .iter()
            .filter(|e| e.revisit)
            .map(|e| e.edge.get())
            .collect();
        assert_eq!(revisits, [13, 14], "second way into d, and d back to a");
        assert_eq!(t.dangling.len(), 1);
        assert_eq!(t.dangling[0].1.key, "unresolved:mystery");
        let candidate = t.edges.iter().find(|e| e.edge.get() == 15).unwrap();
        assert_eq!(candidate.candidates, 2);
    }

    #[test]
    fn callers_are_oriented_caller_to_callee() {
        let (g, ids) = diamond();
        let t = trace(
            &g,
            ids[3],
            Direction::Incoming,
            &[],
            &Budget::default().with_depth(1),
        );
        let edges: Vec<_> = t.edges.iter().map(|e| (e.source, e.target)).collect();
        assert_eq!(edges, [(ids[1], ids[3]), (ids[2], ids[3])]);
        assert_eq!(t.truncation, Some(Truncation::Depth));
        assert_eq!(t.frontier, [ids[1], ids[2]]);
    }

    #[test]
    fn path_search_orders_and_limits() {
        let (g, ids) = diamond();
        let found = paths(&g, ids[0], ids[3], &[], &Budget::default());
        assert_eq!(found.paths.len(), 2);
        assert_eq!(found.paths[0].confidence, C::Exact, "via b first");
        assert_eq!(found.paths[1].confidence, C::High);
        assert!(found.paths.iter().all(|p| p.edges.len() == 2));
        let one = paths(&g, ids[0], ids[3], &[], &Budget::default().with_paths(1));
        assert_eq!(one.paths.len(), 1);
        assert_eq!(one.truncation, Some(Truncation::Paths));
        let none = paths(&g, ids[4], ids[0], &[], &Budget::default());
        assert!(none.paths.is_empty());
        let short = paths(&g, ids[0], ids[3], &[], &Budget::default().with_depth(1));
        assert!(short.paths.is_empty());
        let candidate = paths(&g, ids[0], ids[4], &[], &Budget::default());
        assert!(candidate.paths[0].candidate);
        assert_eq!(candidate.paths[0].confidence, C::Low);
    }
}
