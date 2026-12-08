//! Impact analysis: what depends, directly or indirectly, on a file or
//! symbol, with evidence paths and related tests.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use repomap_analysis::algo::{self, Reached};
use repomap_core::{Budget, EdgeKind, EntityId, EntityKind, GraphRead, SnapshotId, Truncation};
use repomap_storage::paths::display_path;
use repomap_storage::{GraphIndex, SnapshotGraph};
use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::target::{EntityRef, Target};

/// What to analyze.
#[derive(Debug, Clone)]
pub struct ImpactRequest {
    /// The changed file or symbol.
    pub target: Target,
    /// Relationship kinds to follow (all dependency kinds when empty).
    pub kinds: Vec<EdgeKind>,
    /// Also report dependents whose edges only exist in the parent snapshot
    /// (for deleted or broken declarations).
    pub include_previous: bool,
}

/// One edge of an evidence path.
#[derive(Debug, Clone, Serialize)]
pub struct Hop {
    /// Relationship kind.
    pub kind: &'static str,
    /// The dependent entity.
    pub source: String,
    /// The entity it depends on.
    pub target: String,
    /// File and line of the observation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Edge confidence.
    pub confidence: &'static str,
}

/// An affected entity.
#[derive(Debug, Clone, Serialize)]
pub struct ImpactEntry {
    /// The entity.
    #[serde(flatten)]
    pub entity: EntityRef,
    /// Edges between it and the target (1 = direct).
    pub depth: u32,
    /// Weakest confidence along the evidence path.
    pub confidence: &'static str,
    /// Whether the path relies on a candidate resolution.
    pub candidate: bool,
    /// Whether the evidence only exists in the parent snapshot: the
    /// relationship broke in the current one.
    pub previous: bool,
    /// Evidence path from this entity to the target.
    pub evidence: Vec<Hop>,
}

/// An affected file.
#[derive(Debug, Clone, Serialize)]
pub struct ImpactedFile {
    /// Project-relative path.
    pub path: String,
    /// Smallest depth of an affected entity in the file.
    pub depth: u32,
    /// Affected entities in the file.
    pub entities: usize,
    /// Whether the file is a test.
    pub test: bool,
}

/// A test related to the target.
#[derive(Debug, Clone, Serialize)]
pub struct RelatedTest {
    /// Test file.
    pub path: String,
    /// Test symbol, when one depends on the target.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Depth of the dependency, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
    /// `depends` (a dependency path exists) or `name` (only the file name
    /// matches the target's module).
    pub reason: &'static str,
}

/// Result of `impact`.
#[derive(Debug, Clone, Serialize)]
pub struct ImpactReport {
    /// Snapshot analyzed.
    pub snapshot: i64,
    /// Parent snapshot consulted for broken relationships.
    pub previous: Option<i64>,
    /// The target.
    pub target: EntityRef,
    /// Whether the target only exists in the parent snapshot.
    pub target_removed: bool,
    /// Entities treated as changed (the target and what it contains).
    pub changed: usize,
    /// Entities that depend on the target directly.
    pub direct: Vec<ImpactEntry>,
    /// Entities that depend on it through others.
    pub indirect: Vec<ImpactEntry>,
    /// Affected files.
    pub files: Vec<ImpactedFile>,
    /// Related tests.
    pub tests: Vec<RelatedTest>,
    /// Unresolved or external references from the affected entities; the
    /// real impact may be larger when they hide dependencies.
    pub unresolved: usize,
    /// Why the traversal stopped early, if it did.
    pub truncated: Option<Truncation>,
}

fn entry<G: GraphRead + ?Sized>(graph: &G, r: &Reached, previous: bool) -> Option<ImpactEntry> {
    let name = |id: EntityId| {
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
    };
    let evidence = r
        .path
        .iter()
        .map(|s| Hop {
            kind: s.kind.as_str(),
            source: name(s.source),
            target: name(s.target),
            at: graph
                .node(s.source)
                .and_then(|n| n.path)
                .map(|p| match s.line {
                    Some(line) => format!("{}:{line}", display_path(p)),
                    None => display_path(p),
                }),
            confidence: s.confidence.as_str(),
        })
        .collect();
    Some(ImpactEntry {
        entity: EntityRef::of(graph, r.id)?,
        depth: r.depth,
        confidence: r.confidence.as_str(),
        candidate: r.candidate,
        previous,
        evidence,
    })
}

/// The module name tests are usually named after.
fn subject(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    if matches!(stem.as_str(), "__init__" | "mod" | "index" | "lib" | "main") {
        return path
            .parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned());
    }
    Some(stem)
}

/// Runs impact analysis on the current snapshot.
pub fn run(
    conn: &Connection,
    root: &Path,
    snapshot: SnapshotId,
    request: &ImpactRequest,
    budget: &Budget,
) -> Result<ImpactReport> {
    let stored = repomap_storage::load_graph(conn, snapshot)?;
    let current = GraphIndex::new(&stored);
    let parent = if request.include_previous {
        repomap_storage::history::parents(conn, snapshot)?
            .first()
            .copied()
    } else {
        None
    };
    let previous_graph: Option<SnapshotGraph> = parent
        .map(|p| repomap_storage::load_graph(conn, p))
        .transpose()?;
    let previous = previous_graph.as_ref().map(GraphIndex::new);

    let found_now = request.target.find(&current, root)?;
    let found_before = match (&previous, found_now) {
        (Some(prev), None) => request.target.find(prev, root)?,
        (Some(prev), Some(id)) => prev.contains(id).then_some(id),
        (None, _) => None,
    };
    let (target_id, target, target_removed) = match (found_now, found_before, &previous) {
        (Some(id), ..) => (id, EntityRef::of(&current, id), false),
        (None, Some(id), Some(prev)) => (id, EntityRef::of(prev, id), true),
        _ => {
            return Err(Error::Usage(format!(
                "{} is not in snapshot snap:{}",
                request.target.describe(),
                snapshot.get()
            )));
        }
    };
    let target = target.ok_or_else(|| Error::Usage("target vanished".to_owned()))?;

    let mut seeds: Vec<EntityId> = Vec::new();
    let mut reached: Vec<(Reached, bool)> = Vec::new();
    let mut truncated = None;
    if !target_removed {
        seeds = algo::expand(&current, &[target_id]);
        let result = algo::impact(&current, &seeds, &request.kinds, budget);
        truncated = result.truncation;
        reached.extend(result.reached.into_iter().map(|r| (r, false)));
    }
    if let Some(prev) = &previous
        && prev.contains(target_id)
    {
        let before = algo::expand(prev, &[target_id]);
        let result = algo::impact(prev, &before, &request.kinds, budget);
        truncated = truncated.or(result.truncation);
        let known: HashSet<EntityId> = reached
            .iter()
            .map(|(r, _)| r.id)
            .chain(seeds.iter().copied())
            .collect();
        reached.extend(
            result
                .reached
                .into_iter()
                .filter(|r| !known.contains(&r.id) && current.contains(r.id))
                .map(|r| (r, true)),
        );
        if seeds.is_empty() {
            seeds = before;
        }
    }

    let mut entries: Vec<ImpactEntry> = reached
        .iter()
        .filter_map(|(r, from_previous)| {
            let graph: &dyn GraphRead = match (from_previous, &previous) {
                (true, Some(prev)) => prev,
                _ => &current,
            };
            entry(graph, r, *from_previous)
        })
        .collect();
    entries.sort_by(|a, b| {
        (
            a.depth,
            &a.entity.path,
            a.entity.line,
            &a.entity.qualified_name,
        )
            .cmp(&(
                b.depth,
                &b.entity.path,
                b.entity.line,
                &b.entity.qualified_name,
            ))
    });

    // Files and tests are judged in the current snapshot.
    let mut files: BTreeMap<String, ImpactedFile> = BTreeMap::new();
    let mut tests: Vec<RelatedTest> = Vec::new();
    let mut unresolved = 0;
    for (r, _) in &reached {
        let Some(node) = current.node(r.id) else {
            continue;
        };
        unresolved += current.unresolved(r.id);
        let Some(path) = node.path else { continue };
        let display = display_path(path);
        let test = algo::is_test_path(path);
        let file = files.entry(display.clone()).or_insert(ImpactedFile {
            path: display.clone(),
            depth: r.depth,
            entities: 0,
            test,
        });
        file.depth = file.depth.min(r.depth);
        file.entities += 1;
        if algo::is_test_symbol(&node) {
            tests.push(RelatedTest {
                path: display,
                symbol: (node.kind == EntityKind::Symbol).then(|| node.qualified_name.to_owned()),
                depth: Some(r.depth),
                reason: "depends",
            });
        }
    }
    let subjects: HashSet<String> = seeds
        .iter()
        .filter_map(|&id| current.node(id).or_else(|| previous.as_ref()?.node(id)))
        .filter_map(|n| n.path)
        .filter(|p| !algo::is_test_path(p))
        .filter_map(subject)
        .collect();
    let mut covered: HashSet<String> = tests.iter().map(|t| t.path.clone()).collect();
    for file in current.files() {
        let Some(path) = current.node(file).and_then(|n| n.path) else {
            continue;
        };
        let display = display_path(path);
        if covered.contains(&display) {
            continue;
        }
        if algo::test_subject(path).is_some_and(|s| subjects.contains(&s)) {
            covered.insert(display.clone());
            tests.push(RelatedTest {
                path: display,
                symbol: None,
                depth: None,
                reason: "name",
            });
        }
    }
    tests.sort_by(|a, b| {
        (a.depth.is_none(), a.depth, &a.path, &a.symbol).cmp(&(
            b.depth.is_none(),
            b.depth,
            &b.path,
            &b.symbol,
        ))
    });

    let (direct, indirect) = entries.into_iter().partition(|e| e.depth == 1);
    let mut files: Vec<ImpactedFile> = files.into_values().collect();
    files.sort_by(|a, b| (a.depth, &a.path).cmp(&(b.depth, &b.path)));
    Ok(ImpactReport {
        snapshot: snapshot.get(),
        previous: parent.map(SnapshotId::get),
        target,
        target_removed,
        changed: seeds.len(),
        direct,
        indirect,
        files,
        tests,
        unresolved,
        truncated,
    })
}
