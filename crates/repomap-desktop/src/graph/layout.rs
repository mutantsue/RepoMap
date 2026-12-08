//! Layered (hierarchical) graph layout.
//!
//! Dependencies point downwards: when `a` depends on `b`, `a` is placed on a
//! higher layer than `b`. The steps are the classic ones, kept simple enough
//! to run in milliseconds for the 500-node default cap:
//!
//! 1. break cycles by reversing back edges found by depth-first search;
//! 2. assign layers by longest path from the sources;
//! 3. split layers wider than [`MAX_ROW`] nodes into several rows;
//! 4. order each row by the barycentre of its neighbours, sweeping down and
//!    up a few times to reduce crossings;
//! 5. place rows top to bottom, each centred horizontally.
//!
//! The layout is deterministic: the same input always yields the same
//! positions, so the picture does not jump when a view is reloaded.

/// Most nodes in one row before a layer wraps.
pub const MAX_ROW: usize = 24;
/// Vertical distance between rows.
pub const ROW_GAP: f32 = 72.0;
/// Horizontal distance between nodes in a row.
pub const NODE_GAP: f32 = 28.0;
/// Height of a node box.
pub const NODE_HEIGHT: f32 = 30.0;
/// Characters shown in a node label before it is shortened.
pub const LABEL_CHARS: usize = 34;

const SWEEPS: usize = 6;

/// A node position: the centre of its box and the box width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// Centre, x.
    pub x: f32,
    /// Centre, y.
    pub y: f32,
    /// Box width.
    pub width: f32,
    /// Row index, top first.
    pub row: usize,
}

/// Shortens a label to [`LABEL_CHARS`] characters, keeping its end, which is
/// the most specific part of a path or qualified name.
pub fn short_label(label: &str) -> String {
    let count = label.chars().count();
    if count <= LABEL_CHARS {
        return label.to_owned();
    }
    let tail: String = label.chars().skip(count - (LABEL_CHARS - 1)).collect();
    format!("…{tail}")
}

/// Approximate box width for a label, without access to fonts (layouts are
/// computed off the interface thread).
pub fn node_width(label: &str) -> f32 {
    20.0 + 7.2 * short_label(label).chars().count() as f32
}

/// Lays out `count` nodes with the given labels and directed edges
/// (`source`, `target`) given as node indices.
pub fn layered(labels: &[String], edges: &[(usize, usize)]) -> Vec<Placed> {
    let count = labels.len();
    if count == 0 {
        return Vec::new();
    }
    let mut outgoing = vec![Vec::new(); count];
    for &(source, target) in edges {
        if source < count && target < count && source != target {
            outgoing[source].push(target);
        }
    }
    for list in &mut outgoing {
        list.sort_unstable();
        list.dedup();
    }
    let acyclic = break_cycles(&outgoing);
    let layers = longest_path_layers(&acyclic);
    let mut rows = wrap_rows(&layers);
    order_rows(&mut rows, &acyclic);

    let widths: Vec<f32> = labels.iter().map(|label| node_width(label)).collect();
    let row_widths: Vec<f32> = rows
        .iter()
        .map(|row| {
            row.iter().map(|&node| widths[node]).sum::<f32>()
                + NODE_GAP * row.len().saturating_sub(1) as f32
        })
        .collect();
    let widest = row_widths.iter().copied().fold(0.0_f32, f32::max);
    let mut placed = vec![
        Placed {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            row: 0,
        };
        count
    ];
    for (index, row) in rows.iter().enumerate() {
        let mut x = (widest - row_widths[index]) / 2.0;
        for &node in row {
            placed[node] = Placed {
                x: x + widths[node] / 2.0,
                y: index as f32 * ROW_GAP,
                width: widths[node],
                row: index,
            };
            x += widths[node] + NODE_GAP;
        }
    }
    placed
}

/// Returns the adjacency with back edges reversed, so that it is acyclic.
fn break_cycles(outgoing: &[Vec<usize>]) -> Vec<Vec<usize>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Active,
        Done,
    }
    let count = outgoing.len();
    let mut mark = vec![Mark::New; count];
    let mut result = vec![Vec::new(); count];
    for start in 0..count {
        if mark[start] != Mark::New {
            continue;
        }
        // Iterative DFS: (node, next child index).
        let mut stack = vec![(start, 0usize)];
        mark[start] = Mark::Active;
        while let Some(&mut (node, ref mut next)) = stack.last_mut() {
            if let Some(&child) = outgoing[node].get(*next) {
                *next += 1;
                match mark[child] {
                    Mark::Active => result[child].push(node),
                    Mark::Done => result[node].push(child),
                    Mark::New => {
                        result[node].push(child);
                        mark[child] = Mark::Active;
                        stack.push((child, 0));
                    }
                }
            } else {
                mark[node] = Mark::Done;
                stack.pop();
            }
        }
    }
    for list in &mut result {
        list.sort_unstable();
        list.dedup();
    }
    result
}

/// Layer of each node: the length of the longest path reaching it.
fn longest_path_layers(outgoing: &[Vec<usize>]) -> Vec<usize> {
    let count = outgoing.len();
    let mut indegree = vec![0usize; count];
    for list in outgoing {
        for &target in list {
            indegree[target] += 1;
        }
    }
    let mut queue: std::collections::VecDeque<usize> =
        (0..count).filter(|&node| indegree[node] == 0).collect();
    let mut layer = vec![0usize; count];
    while let Some(node) = queue.pop_front() {
        for &target in &outgoing[node] {
            layer[target] = layer[target].max(layer[node] + 1);
            indegree[target] -= 1;
            if indegree[target] == 0 {
                queue.push_back(target);
            }
        }
    }
    layer
}

/// Groups nodes into rows by layer, wrapping wide layers.
fn wrap_rows(layers: &[usize]) -> Vec<Vec<usize>> {
    let depth = layers.iter().copied().max().unwrap_or(0) + 1;
    let mut by_layer = vec![Vec::new(); depth];
    for (node, &layer) in layers.iter().enumerate() {
        by_layer[layer].push(node);
    }
    let mut rows = Vec::new();
    for nodes in by_layer {
        if nodes.is_empty() {
            continue;
        }
        let parts = nodes.len().div_ceil(MAX_ROW);
        let per_row = nodes.len().div_ceil(parts);
        rows.extend(nodes.chunks(per_row).map(<[usize]>::to_vec));
    }
    rows
}

/// Reorders nodes inside rows to reduce edge crossings.
fn order_rows(rows: &mut [Vec<usize>], outgoing: &[Vec<usize>]) {
    let count = outgoing.len();
    let mut incoming = vec![Vec::new(); count];
    for (source, list) in outgoing.iter().enumerate() {
        for &target in list {
            incoming[target].push(source);
        }
    }
    let mut position = vec![0.0_f32; count];
    let mut row_of = vec![0usize; count];
    let refresh = |rows: &[Vec<usize>], position: &mut [f32], row_of: &mut [usize]| {
        for (index, row) in rows.iter().enumerate() {
            let width = row.len().max(1) as f32;
            for (slot, &node) in row.iter().enumerate() {
                // Normalise so rows of different widths are comparable.
                position[node] = (slot as f32 + 0.5) / width;
                row_of[node] = index;
            }
        }
    };
    refresh(rows, &mut position, &mut row_of);
    for sweep in 0..SWEEPS {
        let downward = sweep % 2 == 0;
        let order: Vec<usize> = if downward {
            (1..rows.len()).collect()
        } else {
            (0..rows.len().saturating_sub(1)).rev().collect()
        };
        for index in order {
            let neighbours = |node: usize| -> Vec<usize> {
                let list = if downward {
                    &incoming[node]
                } else {
                    &outgoing[node]
                };
                list.iter()
                    .copied()
                    .filter(|&other| row_of[other] != index)
                    .collect()
            };
            let mut keyed: Vec<(f32, f32, usize)> = rows[index]
                .iter()
                .map(|&node| {
                    let around = neighbours(node);
                    let key = if around.is_empty() {
                        position[node]
                    } else {
                        around.iter().map(|&other| position[other]).sum::<f32>()
                            / around.len() as f32
                    };
                    (key, position[node], node)
                })
                .collect();
            keyed.sort_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then(a.1.total_cmp(&b.1))
                    .then(a.2.cmp(&b.2))
            });
            rows[index] = keyed.into_iter().map(|(_, _, node)| node).collect();
            refresh(rows, &mut position, &mut row_of);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(count: usize) -> Vec<String> {
        (0..count).map(|index| format!("n{index}")).collect()
    }

    fn no_overlap(placed: &[Placed]) {
        for (index, a) in placed.iter().enumerate() {
            for b in &placed[index + 1..] {
                if a.row == b.row {
                    let gap = (a.x - b.x).abs() - (a.width + b.width) / 2.0;
                    assert!(gap >= NODE_GAP - 0.01, "{a:?} overlaps {b:?}");
                }
            }
        }
    }

    #[test]
    fn dependencies_point_downwards() {
        let edges = [(0, 1), (1, 2), (0, 2), (3, 2)];
        let placed = layered(&labels(4), &edges);
        for (source, target) in edges {
            assert!(placed[source].y < placed[target].y, "{source} -> {target}");
        }
        assert_eq!(placed[0].row, 0);
        assert_eq!(placed[2].row, 2);
        no_overlap(&placed);
    }

    #[test]
    fn cycles_terminate_and_keep_every_node() {
        let edges = [(0, 1), (1, 2), (2, 0), (2, 3), (3, 3)];
        let placed = layered(&labels(4), &edges);
        assert_eq!(placed.len(), 4);
        let rows: std::collections::HashSet<_> = placed.iter().map(|p| p.row).collect();
        assert!(rows.len() >= 3, "a cycle is unrolled into layers");
        no_overlap(&placed);
    }

    #[test]
    fn wide_layers_wrap_and_layout_is_deterministic() {
        let count = MAX_ROW * 2 + 5;
        let first = layered(&labels(count), &[]);
        assert_eq!(first.iter().map(|p| p.row).max(), Some(2));
        no_overlap(&first);
        assert_eq!(first, layered(&labels(count), &[]));
    }

    #[test]
    fn ordering_reduces_crossings() {
        // Two parents with two children each, given in crossed order.
        let edges = [(0, 3), (1, 2)];
        let placed = layered(&labels(4), &edges);
        assert_eq!(
            placed[0].x < placed[1].x,
            placed[3].x < placed[2].x,
            "children follow their parents"
        );
    }

    #[test]
    fn labels_are_shortened_from_the_front() {
        let long = "crates/repomap-engine/src/very/deep/module/path.rs";
        let short = short_label(long);
        assert_eq!(short.chars().count(), LABEL_CHARS);
        assert!(short.starts_with('…') && short.ends_with("path.rs"));
        assert_eq!(short_label("main.rs"), "main.rs");
        assert!(node_width(long) > node_width("a"));
    }
}
