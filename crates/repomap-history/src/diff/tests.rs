use std::path::PathBuf;

use repomap_core::{
    Confidence, ContentHash, EdgeId, EdgeKind, EntityId, EntityKind, Resolution, Span, SymbolKind,
    VersionId,
};
use repomap_storage::{SnapshotGraph, StoredEdge, StoredEntity};

use super::*;

fn h(s: &str) -> Option<ContentHash> {
    Some(ContentHash::of(s.as_bytes()))
}

fn file(id: i64, path: &str, content: &str) -> StoredEntity {
    StoredEntity {
        id: EntityId::new(id),
        version: VersionId::new(id * 100),
        key: format!("file:{path}"),
        kind: EntityKind::File,
        language: None,
        name: path.into(),
        qualified_name: path.into(),
        symbol_kind: None,
        path: Some(PathBuf::from(path)),
        parent: None,
        span: None,
        content_hash: h(content),
        decl_fingerprint: None,
        body_fingerprint: None,
        metrics: None,
    }
}

fn sym(id: i64, path: &str, name: &str, decl: &str, body: &str, lines: (u32, u32)) -> StoredEntity {
    StoredEntity {
        id: EntityId::new(id),
        version: VersionId::new(id * 100),
        key: format!("sym:{path}#{name}"),
        kind: EntityKind::Symbol,
        language: None,
        name: name.into(),
        qualified_name: name.into(),
        symbol_kind: Some(SymbolKind::Function),
        path: Some(PathBuf::from(path)),
        parent: None,
        span: Some(Span::new(0, 0, lines.0, lines.1)),
        content_hash: None,
        decl_fingerprint: h(decl),
        body_fingerprint: h(body),
        metrics: None,
    }
}

fn call(id: i64, from: i64, to: Option<i64>, key: Option<&str>) -> StoredEdge {
    StoredEdge {
        id: EdgeId::new(id),
        kind: EdgeKind::Calls,
        source: EntityId::new(from),
        target: to.map(EntityId::new),
        target_key: key.map(str::to_owned),
        resolution: if to.is_some() {
            Resolution::Resolved
        } else {
            Resolution::Unresolved
        },
        confidence: Confidence::High,
        evidence: String::new(),
        candidate_count: 0,
        site_line: None,
    }
}

fn graph(entities: Vec<StoredEntity>, edges: Vec<StoredEdge>) -> SnapshotGraph {
    SnapshotGraph { entities, edges }
}

#[test]
fn identical_snapshots_have_no_changes() {
    let g = graph(
        vec![file(1, "a.py", "x"), sym(2, "a.py", "f", "d", "b", (1, 2))],
        vec![call(1, 2, None, Some("print"))],
    );
    assert_eq!(diff(&g, &g), SnapshotDiff::default());
}

#[test]
fn files_symbols_and_edges() {
    let old = graph(
        vec![
            file(1, "a.py", "x"),
            sym(2, "a.py", "f", "f()", "1", (1, 2)),
            sym(3, "a.py", "gone", "gone()", "g", (4, 5)),
            file(4, "src/b.py", "y"),
            sym(5, "src/b.py", "old_name", "h()", "h", (1, 2)),
        ],
        vec![call(1, 2, Some(3), None), call(2, 5, None, Some("len"))],
    );
    let new = graph(
        vec![
            file(1, "a.py", "x2"),
            sym(2, "a.py", "f", "f(x)", "1", (1, 3)),
            sym(6, "a.py", "fresh", "fresh()", "n", (5, 6)),
            file(4, "lib/b.py", "y"),
            sym(5, "lib/b.py", "new_name", "h()", "h", (1, 2)),
        ],
        vec![call(3, 2, Some(6), None), call(2, 5, None, Some("len"))],
    );
    let d = diff(&old, &new);
    assert_eq!(
        d.file_counts,
        Counts {
            added: 0,
            removed: 0,
            changed: 2
        }
    );
    assert_eq!(d.files[0].path, PathBuf::from("a.py"));
    assert_eq!(d.files[0].change, Change::Modified);
    assert_eq!(d.files[1].change, Change::Moved);
    assert_eq!(d.files[1].old_path, Some(PathBuf::from("src/b.py")));
    assert!(!d.files[1].content_changed);

    let by_name: HashMap<&str, &SymbolChange> = d
        .symbols
        .iter()
        .map(|s| (s.qualified_name.as_str(), s))
        .collect();
    assert_eq!(by_name["f"].change, Change::Modified);
    assert!(by_name["f"].signature_changed && !by_name["f"].body_changed);
    assert_eq!(by_name["gone"].change, Change::Removed);
    assert_eq!(by_name["fresh"].change, Change::Added);
    assert_eq!(by_name["new_name"].change, Change::Moved);
    assert_eq!(
        by_name["new_name"].old_qualified_name.as_deref(),
        Some("old_name")
    );
    assert_eq!(
        d.symbol_counts,
        Counts {
            added: 1,
            removed: 1,
            changed: 2
        }
    );

    assert_eq!(d.edges.len(), 2);
    assert_eq!(d.edges[0].change, Change::Added);
    assert_eq!(
        (d.edges[0].source.as_str(), d.edges[0].target.as_str()),
        ("f", "fresh")
    );
    assert_eq!(d.edges[1].change, Change::Removed);
    assert_eq!(d.edges[1].target, "gone");
}

#[test]
fn hunks_map_to_symbols() {
    let old = graph(
        vec![
            file(1, "a.py", "v1"),
            sym(2, "a.py", "f", "f()", "1", (1, 2)),
            sym(3, "a.py", "g", "g()", "2", (5, 6)),
        ],
        vec![],
    );
    let new = graph(
        vec![
            file(1, "a.py", "v2"),
            sym(2, "a.py", "f", "f()", "1", (1, 2)),
            sym(3, "a.py", "g", "g()", "3", (5, 6)),
        ],
        vec![],
    );
    let mut d = diff(&old, &new);
    let before = "def f():\n    pass\n\n\ndef g():\n    return 2\n";
    let after = "def f():\n    pass\n\n\ndef g():\n    return 3\n";
    d.attach_hunks(|_| Some((before.to_owned(), after.to_owned())));
    assert_eq!(d.files[0].source, SourceState::Compared);
    assert_eq!(
        d.files[0].hunks,
        [Hunk {
            old_start: 6,
            old_lines: 1,
            new_start: 6,
            new_lines: 1
        }]
    );
    let g = d.symbols.iter().find(|s| s.qualified_name == "g").unwrap();
    assert_eq!(g.changed_lines, [(6, 6)]);

    let mut d = diff(&old, &new);
    d.attach_hunks(|_| None);
    assert_eq!(d.files[0].source, SourceState::NotAvailable);
    assert!(d.files[0].hunks.is_empty());
}

#[test]
fn line_hunks_cover_insertions_and_deletions() {
    let hunks = line_hunks("a\nb\nc\n", "a\nc\nd\n");
    assert_eq!(
        hunks,
        [
            Hunk {
                old_start: 2,
                old_lines: 1,
                new_start: 2,
                new_lines: 0
            },
            Hunk {
                old_start: 4,
                old_lines: 0,
                new_start: 3,
                new_lines: 1
            },
        ]
    );
}
