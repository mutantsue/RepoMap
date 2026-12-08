//! Strongly connected components and example cycles.

use std::collections::{HashSet, VecDeque};

/// Tarjan's algorithm (iterative). Returns the components that contain a
/// cycle: more than one node, or one node with an edge to itself. Each
/// component is sorted, and components are ordered by their first node.
pub fn strongly_connected(adjacency: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let n = adjacency.len();
    let mut index = vec![usize::MAX; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0usize;
    let mut out = Vec::new();

    for start in 0..n {
        if index[start] != usize::MAX {
            continue;
        }
        // (node, position in its adjacency list)
        let mut frames: Vec<(usize, usize)> = vec![(start, 0)];
        index[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&mut (v, ref mut pos)) = frames.last_mut() {
            if let Some(&w) = adjacency[v].get(*pos) {
                *pos += 1;
                if index[w] == usize::MAX {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    frames.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut component = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                if component.len() > 1 || adjacency[v].contains(&v) {
                    component.sort_unstable();
                    out.push(component);
                }
            }
        }
    }
    out.sort();
    out
}

/// A shortest cycle through the first node of `component`, staying inside
/// the component. The returned list starts and ends with that node.
pub fn shortest_cycle(adjacency: &[Vec<usize>], component: &[usize]) -> Vec<usize> {
    let Some(&start) = component.first() else {
        return Vec::new();
    };
    let inside: HashSet<usize> = component.iter().copied().collect();
    let mut previous = vec![usize::MAX; adjacency.len()];
    let mut queue = VecDeque::from([start]);
    while let Some(v) = queue.pop_front() {
        for &w in &adjacency[v] {
            if !inside.contains(&w) {
                continue;
            }
            if w == start {
                let mut path = vec![start];
                let mut cursor = v;
                while cursor != start {
                    path.push(cursor);
                    cursor = previous[cursor];
                }
                path.push(start);
                path.reverse();
                return path;
            }
            if previous[w] == usize::MAX {
                previous[w] = v;
                queue.push_back(w);
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_components_and_cycles() {
        // 0 -> 1 -> 2 -> 0, 2 -> 3, 3 -> 4 -> 3, 5 -> 5, 6 alone.
        let adjacency = vec![
            vec![1],
            vec![2],
            vec![0, 3],
            vec![4],
            vec![3],
            vec![5],
            vec![],
        ];
        let components = strongly_connected(&adjacency);
        assert_eq!(components, vec![vec![0, 1, 2], vec![3, 4], vec![5]]);
        assert_eq!(shortest_cycle(&adjacency, &components[0]), [0, 1, 2, 0]);
        assert_eq!(shortest_cycle(&adjacency, &components[1]), [3, 4, 3]);
        assert_eq!(shortest_cycle(&adjacency, &components[2]), [5, 5]);
    }

    #[test]
    fn deep_chains_do_not_overflow() {
        let n = 200_000;
        let mut adjacency: Vec<Vec<usize>> = (0..n).map(|i| vec![i + 1]).collect();
        adjacency[n - 1] = vec![0];
        let components = strongly_connected(&adjacency);
        assert_eq!(components.len(), 1);
        assert_eq!(components[0].len(), n);
    }
}
