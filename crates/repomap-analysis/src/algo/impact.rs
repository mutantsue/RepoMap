//! Reverse dependency traversal: what is affected when something changes.

use std::collections::{HashMap, HashSet, VecDeque};

use repomap_core::{
    Budget, Confidence, Direction, EdgeId, EdgeKind, EntityId, GraphRead, Resolution, Truncation,
};

/// One edge of an evidence path, from the dependent entity to the entity it
/// depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// Edge id.
    pub edge: EdgeId,
    /// Relationship kind.
    pub kind: EdgeKind,
    /// The dependent entity.
    pub source: EntityId,
    /// The entity it depends on.
    pub target: EntityId,
    /// Edge confidence.
    pub confidence: Confidence,
    /// Edge resolution.
    pub resolution: Resolution,
    /// Observation line in the source's file.
    pub line: Option<u32>,
}

/// An entity reached by the traversal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached {
    /// The affected entity.
    pub id: EntityId,
    /// Number of edges between it and the changed entities (1 = direct).
    pub depth: u32,
    /// Weakest confidence along the evidence path.
    pub confidence: Confidence,
    /// Whether any edge on the path is only a candidate resolution.
    pub candidate: bool,
    /// Evidence path: the first step starts at `id`, the last one ends at a
    /// changed entity.
    pub path: Vec<Step>,
}

/// Result of an impact traversal.
#[derive(Debug, Clone, Default)]
pub struct Impact {
    /// The changed entities the traversal started from (after expansion).
    pub seeds: Vec<EntityId>,
    /// Affected entities in breadth-first order.
    pub reached: Vec<Reached>,
    /// Why the traversal stopped early, if it did.
    pub truncation: Option<Truncation>,
}

/// Adds every entity contained (transitively) in `roots`: changing a file or
/// a class changes what it contains.
pub fn expand<G: GraphRead>(graph: &G, roots: &[EntityId]) -> Vec<EntityId> {
    let mut seen: HashSet<EntityId> = HashSet::new();
    let mut out = Vec::new();
    let mut stack: Vec<EntityId> = roots.iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        if graph.node(id).is_none() || !seen.insert(id) {
            continue;
        }
        out.push(id);
        let mut children = graph.children(id);
        children.reverse();
        stack.extend(children);
    }
    out
}

/// Follows incoming dependency edges from `seeds` breadth-first, within
/// `budget`. `kinds` restricts the relationships followed (all dependency
/// kinds when empty). Entities among the seeds are never reported.
pub fn impact<G: GraphRead>(
    graph: &G,
    seeds: &[EntityId],
    kinds: &[EdgeKind],
    budget: &Budget,
) -> Impact {
    let kinds: &[EdgeKind] = if kinds.is_empty() {
        &repomap_core::DEPENDENCY_KINDS
    } else {
        kinds
    };
    let seed_set: HashSet<EntityId> = seeds.iter().copied().collect();
    // Predecessor step toward the seeds, depth, confidence, candidate.
    let mut found: HashMap<EntityId, (Step, u32, Confidence, bool)> = HashMap::new();
    let mut order: Vec<EntityId> = Vec::new();
    let mut queue: VecDeque<(EntityId, u32)> = seeds.iter().map(|&s| (s, 0)).collect();
    let mut truncation = None;
    let mut popped = 0usize;

    'walk: while let Some((at, depth)) = queue.pop_front() {
        popped += 1;
        if popped.is_multiple_of(256)
            && let Some(reason) = budget.interrupted()
        {
            truncation = Some(reason);
            break;
        }
        let (confidence, candidate) = found
            .get(&at)
            .map_or((Confidence::Exact, false), |&(_, _, c, k)| (c, k));
        for n in graph.neighbors(at, Direction::Incoming, kinds) {
            if seed_set.contains(&n.node) || found.contains_key(&n.node) {
                continue;
            }
            if depth >= budget.max_depth {
                truncation.get_or_insert(Truncation::Depth);
                continue;
            }
            if order.len() >= budget.max_nodes {
                truncation = Some(Truncation::Nodes);
                break 'walk;
            }
            let step = Step {
                edge: n.edge,
                kind: n.kind,
                source: n.node,
                target: at,
                confidence: n.confidence,
                resolution: n.resolution,
                line: n.line,
            };
            found.insert(
                n.node,
                (
                    step,
                    depth + 1,
                    confidence.min(n.confidence),
                    candidate || n.resolution == Resolution::Candidates,
                ),
            );
            order.push(n.node);
            queue.push_back((n.node, depth + 1));
        }
    }

    let reached = order
        .into_iter()
        .map(|id| {
            let &(_, depth, confidence, candidate) = &found[&id];
            let mut path = Vec::with_capacity(depth as usize);
            let mut cursor = id;
            while let Some(&(step, ..)) = found.get(&cursor) {
                path.push(step);
                cursor = step.target;
            }
            Reached {
                id,
                depth,
                confidence,
                candidate,
                path,
            }
        })
        .collect();
    Impact {
        seeds: seeds.to_vec(),
        reached,
        truncation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algo::fixture::Fixture;

    #[test]
    fn direct_and_indirect_callers_with_evidence() {
        // c -> b -> a, d -> a (candidate), a contains a1.
        let mut g = Fixture::default();
        let a = g.symbol(1, "a", "a.py");
        let a1 = g.child(2, "a1", a);
        let b = g.symbol(3, "b", "b.py");
        let c = g.symbol(4, "c", "c.py");
        let d = g.symbol(5, "d", "d.py");
        g.edge(
            10,
            EdgeKind::Calls,
            b,
            a1,
            Confidence::Exact,
            Resolution::Resolved,
        );
        g.edge(
            11,
            EdgeKind::Calls,
            c,
            b,
            Confidence::High,
            Resolution::Resolved,
        );
        g.edge(
            12,
            EdgeKind::Calls,
            d,
            a,
            Confidence::Low,
            Resolution::Candidates,
        );
        g.edge(
            13,
            EdgeKind::Calls,
            a1,
            a,
            Confidence::Exact,
            Resolution::Resolved,
        );

        let seeds = expand(&g, &[a]);
        assert_eq!(seeds, [a, a1]);
        let result = impact(&g, &seeds, &[], &Budget::default());
        assert_eq!(result.truncation, None);
        let ids: Vec<_> = result.reached.iter().map(|r| (r.id, r.depth)).collect();
        assert_eq!(ids, [(d, 1), (b, 1), (c, 2)]);
        let c_hit = &result.reached[2];
        assert_eq!(c_hit.confidence, Confidence::High);
        let edges: Vec<_> = c_hit.path.iter().map(|s| (s.source, s.target)).collect();
        assert_eq!(edges, [(c, b), (b, a1)]);
        assert!(result.reached[0].candidate);
    }

    #[test]
    fn budget_limits_are_reported() {
        let mut g = Fixture::default();
        let ids: Vec<_> = (1..=5)
            .map(|i| g.symbol(i, &format!("s{i}"), "x.py"))
            .collect();
        for w in ids.windows(2) {
            g.edge(
                100 + w[0].get(),
                EdgeKind::Calls,
                w[1],
                w[0],
                Confidence::Exact,
                Resolution::Resolved,
            );
        }
        let shallow = impact(&g, &ids[..1], &[], &Budget::default().with_depth(2));
        assert_eq!(shallow.reached.len(), 2);
        assert_eq!(shallow.truncation, Some(Truncation::Depth));
        let small = impact(&g, &ids[..1], &[], &Budget::default().with_nodes(1));
        assert_eq!(small.reached.len(), 1);
        assert_eq!(small.truncation, Some(Truncation::Nodes));
        let only_imports = impact(&g, &ids[..1], &[EdgeKind::Imports], &Budget::default());
        assert!(only_imports.reached.is_empty());
    }

    #[test]
    fn cycles_terminate() {
        let mut g = Fixture::default();
        let a = g.symbol(1, "a", "a.py");
        let b = g.symbol(2, "b", "b.py");
        g.edge(
            10,
            EdgeKind::Calls,
            a,
            b,
            Confidence::Exact,
            Resolution::Resolved,
        );
        g.edge(
            11,
            EdgeKind::Calls,
            b,
            a,
            Confidence::Exact,
            Resolution::Resolved,
        );
        let f = g.file(3, "main.py");
        g.edge(
            12,
            EdgeKind::Imports,
            f,
            b,
            Confidence::Exact,
            Resolution::Resolved,
        );
        let result = impact(&g, &[a], &[], &Budget::default());
        let ids: Vec<_> = result.reached.iter().map(|r| (r.id, r.depth)).collect();
        assert_eq!(ids, [(b, 1), (f, 2)]);
        assert_eq!(result.reached[1].path[0].kind, EdgeKind::Imports);
    }
}
