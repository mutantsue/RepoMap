//! Snapshot write, reuse, delta, checkpoint, and cancellation behaviour.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use repomap_core::{
    AnalysisLevel, AppDirs, CancellationToken, Confidence, ContentHash, Diagnostic, EdgeKind,
    EntityKind, Language, LineageRelation, ProjectId, Resolution, SnapshotId, SnapshotKind,
    SnapshotStatus, Span, SymbolKind,
};
use repomap_storage::{
    DependencyRecord, EdgeRecord, EdgeTarget, EntityRecord, FileStateRecord, InputKind,
    LineageRecord, NewSnapshot, ProjectStore, RunKind, RunRecord, SnapshotContent, WriteOptions,
    Writer, current_snapshot, list_snapshots, load_graph, members,
};

fn writer(dir: &tempfile::TempDir) -> Writer {
    let dirs = AppDirs::new(dir.path(), dir.path());
    let id: ProjectId = "00112233445566778899aabbccddeeff".parse().unwrap();
    ProjectStore::new(&dirs, id).open_writer().unwrap()
}

fn meta(parents: Vec<SnapshotId>) -> NewSnapshot {
    NewSnapshot {
        kind: SnapshotKind::Local,
        git_commit_oid: None,
        input_hash: ContentHash::of(b"input"),
        config_hash: "cfg".into(),
        parser_versions: "{}".into(),
        resolver_versions: "{}".into(),
        has_source: true,
        label: None,
        checkout: true,
        lineage_base: None,
        parents,
        worktree: Vec::new(),
    }
}

fn run() -> RunRecord {
    RunRecord {
        kind: RunKind::Full,
        started_at: 0,
        files_scanned: 2,
        files_parsed: 2,
        diagnostics: vec![Diagnostic::warning("parse-error", "1 syntax error").with_path("a.py")],
    }
}

fn file(path: &str, hash: &[u8]) -> EntityRecord {
    let p = PathBuf::from(path);
    EntityRecord {
        key: EntityRecord::file_key(&p),
        kind: EntityKind::File,
        language: Some(Language::Python),
        name: path.rsplit('/').next().unwrap().into(),
        qualified_name: path.into(),
        symbol_kind: None,
        path: Some(p),
        parent: None,
        span: None,
        content_hash: Some(ContentHash::of(hash)),
        decl_fingerprint: None,
        body_fingerprint: None,
        interface_fingerprint: None,
        level: AnalysisLevel::Module,
        metrics: None,
    }
}

fn symbol(path: &str, name: &str, body: &[u8]) -> EntityRecord {
    let p = PathBuf::from(path);
    EntityRecord {
        key: EntityRecord::symbol_key(&p, name, 0),
        kind: EntityKind::Symbol,
        language: Some(Language::Python),
        name: name.into(),
        qualified_name: name.into(),
        symbol_kind: Some(SymbolKind::Function),
        parent: Some(EntityRecord::file_key(&p)),
        path: Some(p),
        span: Some(Span {
            start_byte: 0,
            end_byte: 10,
            start_line: 1,
            end_line: 2,
        }),
        content_hash: None,
        decl_fingerprint: Some(ContentHash::of(name.as_bytes())),
        body_fingerprint: Some(ContentHash::of(body)),
        interface_fingerprint: None,
        level: AnalysisLevel::Module,
        metrics: None,
    }
}

fn call(from: &EntityRecord, to: EdgeTarget) -> EdgeRecord {
    EdgeRecord {
        kind: EdgeKind::Calls,
        source: from.key.clone(),
        target: to,
        resolution: Resolution::Resolved,
        confidence: Confidence::High,
        evidence: "test".into(),
        candidate_count: 0,
        site: Some((
            from.path.clone().unwrap(),
            Span {
                start_byte: 1,
                end_byte: 2,
                start_line: 1,
                end_line: 1,
            },
        )),
    }
}

fn content(b_body: &[u8], with_c: bool) -> SnapshotContent {
    let fa = file("a.py", b"a");
    let fb = file("b.py", b_body);
    let f = symbol("a.py", "f", b"f");
    let g = symbol("b.py", "g", b_body);
    let mut entities = vec![fa.clone(), fb, f.clone(), g.clone()];
    let mut edges = vec![
        call(&f, EdgeTarget::Entity(g.key.clone())),
        call(&f, EdgeTarget::Key("unresolved:h".into())),
    ];
    if with_c {
        let c = symbol("a.py", "c", b"c");
        edges.push(call(&c, EdgeTarget::Entity(f.key.clone())));
        entities.push(c);
    }
    SnapshotContent {
        entities,
        edges,
        dependencies: vec![DependencyRecord {
            consumer: f.key.clone(),
            kind: InputKind::Name,
            key: "b.py#g".into(),
        }],
        files: vec![FileStateRecord {
            path: "a.py".into(),
            size: 1,
            mtime_ns: Some(5),
            content_hash: ContentHash::of(b"a"),
        }],
        ..SnapshotContent::default()
    }
}

fn opts() -> WriteOptions {
    WriteOptions {
        checkpoint_interval: 20,
        ..WriteOptions::default()
    }
}

#[test]
fn first_snapshot_is_a_complete_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let out = w
        .write_snapshot(
            &meta(vec![]),
            &content(b"g", false),
            &run(),
            opts(),
            &CancellationToken::new(),
        )
        .unwrap();
    assert_eq!(out.generation, 1);
    assert_eq!(out.entities.added, 4);
    assert_eq!(out.edges.added, 2);
    let rows = list_snapshots(&w.conn, true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, SnapshotStatus::Complete);
    assert!(rows[0].checkpoint);
    assert_eq!(current_snapshot(&w.conn).unwrap(), Some(out.snapshot));
    let m = members(&w.conn, out.snapshot).unwrap();
    assert_eq!((m.entities.len(), m.edges.len()), (4, 2));
    let docs: i64 = w
        .conn
        .query_row(
            "SELECT COUNT(*) FROM search_docs WHERE search_docs MATCH 'g'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(docs, 1);
    let diags: i64 = w
        .conn
        .query_row("SELECT COUNT(*) FROM diagnostics", [], |r| r.get(0))
        .unwrap();
    assert_eq!(diags, 1);
}

#[test]
fn unchanged_entities_reuse_versions_and_deltas_reconstruct() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let cancel = CancellationToken::new();
    let s1 = w
        .write_snapshot(
            &meta(vec![]),
            &content(b"g", false),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    // Same content: nothing changes.
    let s2 = w
        .write_snapshot(
            &meta(vec![s1.snapshot]),
            &content(b"g", false),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    assert_eq!(s2.entities.added + s2.entities.removed, 0);
    assert_eq!(s2.entities.unchanged, 4);
    assert_eq!(s2.edges.unchanged, 2);
    // b.py and g change; c is added with a new edge.
    let s3 = w
        .write_snapshot(
            &meta(vec![s2.snapshot]),
            &content(b"g2", true),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    assert_eq!(s3.entities.added, 3, "b.py, g, c");
    assert_eq!(s3.entities.removed, 2, "old b.py, old g");
    assert_eq!(s3.edges.added, 1);
    // s2 lost its checkpoint (not root, not pinned, not on interval) but is
    // still reconstructible from s1 + delta.
    assert_eq!(s3.checkpoint_dropped, Some(s2.snapshot));
    let m1 = members(&w.conn, s1.snapshot).unwrap();
    let m2 = members(&w.conn, s2.snapshot).unwrap();
    let m3 = members(&w.conn, s3.snapshot).unwrap();
    assert_eq!(m1, m2);
    assert_eq!((m3.entities.len(), m3.edges.len()), (5, 3));
    // Entity ids are stable across versions.
    let ids: i64 = w
        .conn
        .query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ids, 5);
    let versions: i64 = w
        .conn
        .query_row("SELECT COUNT(*) FROM entity_versions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(versions, 7);
}

#[test]
fn merge_snapshots_store_a_delta_per_parent() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let cancel = CancellationToken::new();
    let base = w
        .write_snapshot(
            &meta(vec![]),
            &content(b"g", false),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    let left = w
        .write_snapshot(
            &meta(vec![base.snapshot]),
            &content(b"left", false),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    let right = w
        .write_snapshot(
            &meta(vec![base.snapshot]),
            &content(b"g", true),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    let merge = w
        .write_snapshot(
            &meta(vec![left.snapshot, right.snapshot]),
            &content(b"left", true),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    let parents: i64 = w
        .conn
        .query_row(
            "SELECT COUNT(DISTINCT parent_id) FROM snapshot_deltas WHERE snapshot_id = ?1",
            [merge.snapshot.get()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(parents, 2);
    // Versions from both sides are reused, so the merge adds nothing new.
    let versions: i64 = w
        .conn
        .query_row("SELECT COUNT(*) FROM entity_versions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(versions, 4 + 2 + 1);
    for s in [base.snapshot, left.snapshot, right.snapshot, merge.snapshot] {
        members(&w.conn, s).unwrap();
    }
    assert_eq!(
        list_snapshots(&w.conn, true).unwrap()[0].parents,
        vec![left.snapshot, right.snapshot]
    );
}

#[test]
fn cancellation_discards_staging() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let cancel = CancellationToken::new();
    let s1 = w
        .write_snapshot(
            &meta(vec![]),
            &content(b"g", false),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap();
    cancel.cancel();
    let err = w
        .write_snapshot(
            &meta(vec![s1.snapshot]),
            &content(b"g2", true),
            &run(),
            opts(),
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(err, repomap_storage::Error::Cancelled));
    let all = list_snapshots(&w.conn, false).unwrap();
    assert_eq!(all.len(), 1, "staging row removed");
    assert_eq!(current_snapshot(&w.conn).unwrap(), Some(s1.snapshot));
    let versions: i64 = w
        .conn
        .query_row("SELECT COUNT(*) FROM entity_versions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(versions, 4, "nothing from the cancelled run persisted");
    let generation: i64 = w
        .conn
        .query_row("SELECT generation FROM search_state", [], |r| r.get(0))
        .unwrap();
    assert_eq!(generation, 1);
}

#[test]
fn invalid_input_is_rejected_before_writing() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let mut c = content(b"g", false);
    c.edges.push(call(
        &c.entities[2].clone(),
        EdgeTarget::Entity("sym:nope#x".into()),
    ));
    let err = w
        .write_snapshot(&meta(vec![]), &c, &run(), opts(), &CancellationToken::new())
        .unwrap_err();
    assert!(
        matches!(err, repomap_storage::Error::InvalidInput(_)),
        "{err}"
    );
    let mut c = content(b"g", false);
    c.entities.push(c.entities[0].clone());
    assert!(
        w.write_snapshot(&meta(vec![]), &c, &run(), opts(), &CancellationToken::new())
            .is_err()
    );
    assert!(list_snapshots(&w.conn, false).unwrap().is_empty());
    let bad_parent = w.write_snapshot(
        &meta(vec![SnapshotId::new(99)]),
        &content(b"g", false),
        &run(),
        opts(),
        &CancellationToken::new(),
    );
    assert!(matches!(
        bad_parent,
        Err(repomap_storage::Error::InvalidInput(_))
    ));
}

#[test]
fn interrupted_runs_are_cleaned_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let s1 = w
        .write_snapshot(
            &meta(vec![]),
            &content(b"g", false),
            &run(),
            opts(),
            &CancellationToken::new(),
        )
        .unwrap();
    // Simulate a crash after the staging marker was committed.
    w.conn
        .execute(
            "INSERT INTO snapshots (kind, input_hash, created_at, status, generation, config_hash)
             VALUES ('local', x'00', 0, 'staging', 0, 'cfg')",
            [],
        )
        .unwrap();
    assert_eq!(w.cleanup_incomplete().unwrap(), 1);
    assert_eq!(list_snapshots(&w.conn, false).unwrap().len(), 1);
    assert!(w.set_pinned(s1.snapshot, true).unwrap());
    assert!(list_snapshots(&w.conn, true).unwrap()[0].pinned);
}

#[test]
fn checkpoints_are_kept_on_the_interval_and_for_pinned_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let cancel = CancellationToken::new();
    let options = WriteOptions {
        checkpoint_interval: 3,
        ..WriteOptions::default()
    };
    let mut last = w
        .write_snapshot(
            &meta(vec![]),
            &content(b"0", false),
            &run(),
            options,
            &cancel,
        )
        .unwrap()
        .snapshot;
    for i in 1..8u8 {
        if i == 4 {
            w.set_pinned(last, true).unwrap();
        }
        last = w
            .write_snapshot(
                &meta(vec![last]),
                &content(&[i], i % 2 == 0),
                &run(),
                options,
                &cancel,
            )
            .unwrap()
            .snapshot;
    }
    let with_checkpoint: Vec<i64> = list_snapshots(&w.conn, true)
        .unwrap()
        .into_iter()
        .filter(|s| s.checkpoint)
        .map(|s| s.id.get())
        .collect();
    // Root (1), interval multiples (3, 6), pinned (4), current (8).
    assert_eq!(with_checkpoint, vec![8, 6, 4, 3, 1]);
    for s in list_snapshots(&w.conn, true).unwrap() {
        members(&w.conn, s.id).unwrap();
    }
}

#[test]
fn aliases_keep_entity_ids_and_lineage_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let cancel = CancellationToken::new();
    let first = SnapshotContent {
        entities: vec![file("src/a.py", b"x")],
        ..SnapshotContent::default()
    };
    let s1 = w
        .write_snapshot(&meta(vec![]), &first, &run(), opts(), &cancel)
        .unwrap();
    let moved = file("lib/a.py", b"x");
    let copy = file("src/copy.py", b"x");
    let mut second = SnapshotContent {
        entities: vec![moved.clone(), copy.clone()],
        ..SnapshotContent::default()
    };
    let old_key = EntityRecord::file_key(&PathBuf::from("src/a.py"));
    second.aliases.insert(moved.key.clone(), old_key.clone());
    second.lineage = vec![
        LineageRecord {
            from: Some(old_key.clone()),
            to: Some(moved.key.clone()),
            relation: LineageRelation::Moved,
            confidence: Confidence::High,
            evidence: "identical content".into(),
            candidates: vec![(copy.key.clone(), 0.5)],
        },
        LineageRecord {
            from: None,
            to: Some(copy.key.clone()),
            relation: LineageRelation::Added,
            confidence: Confidence::High,
            evidence: String::new(),
            candidates: Vec::new(),
        },
    ];
    let s2 = w
        .write_snapshot(&meta(vec![s1.snapshot]), &second, &run(), opts(), &cancel)
        .unwrap();

    let old = load_graph(&w.conn, s1.snapshot).unwrap();
    let new = load_graph(&w.conn, s2.snapshot).unwrap();
    let id_of = |g: &repomap_storage::SnapshotGraph, key: &str| {
        g.entities.iter().find(|e| e.key == key).map(|e| e.id)
    };
    assert_eq!(id_of(&old, &old_key), id_of(&new, &moved.key));
    assert_ne!(id_of(&old, &old_key), id_of(&new, &copy.key));

    let rows: Vec<(Option<i64>, Option<i64>, String, i64)> = w
        .conn
        .prepare(
            "SELECT from_version_id, to_version_id, relation, algorithm_version
             FROM lineage_links WHERE to_snapshot_id = ?1 ORDER BY id",
        )
        .unwrap()
        .query_map([s2.snapshot.get()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].0.is_some() && rows[0].1.is_some());
    assert_eq!(rows[0].2, "MOVED");
    assert_eq!(rows[1].0, None);
    assert_eq!(rows[1].2, "ADDED");
    assert_eq!(rows[0].3, 1);
    let candidates: i64 = w
        .conn
        .query_row("SELECT count(*) FROM lineage_candidates", [], |r| r.get(0))
        .unwrap();
    assert_eq!(candidates, 1);
}
