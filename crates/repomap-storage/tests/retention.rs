//! Pinning, retention, and garbage collection keep every remaining snapshot
//! reconstructible (AT-16).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::PathBuf;

use repomap_core::{
    AnalysisLevel, AppDirs, CancellationToken, ContentHash, EntityKind, Language, ProjectId,
    SnapshotId, SnapshotKind,
};
use repomap_storage::{
    EntityRecord, Members, NewSnapshot, ProjectStore, RetentionPolicy, RunKind, RunRecord,
    SnapshotContent, WriteOptions, Writer, current_snapshot, list_snapshots, members,
};

fn writer(dir: &tempfile::TempDir) -> Writer {
    let dirs = AppDirs::new(dir.path(), dir.path());
    let id: ProjectId = "00112233445566778899aabbccddeeff".parse().unwrap();
    ProjectStore::new(&dirs, id).open_writer().unwrap()
}

fn file(path: &str, body: &str) -> EntityRecord {
    let p = PathBuf::from(path);
    EntityRecord {
        key: EntityRecord::file_key(&p),
        kind: EntityKind::File,
        language: Some(Language::Python),
        name: path.into(),
        qualified_name: path.into(),
        symbol_kind: None,
        path: Some(p),
        parent: None,
        span: None,
        content_hash: Some(ContentHash::of(body.as_bytes())),
        decl_fingerprint: None,
        body_fingerprint: None,
        interface_fingerprint: None,
        level: AnalysisLevel::Syntax,
        metrics: None,
    }
}

/// Snapshot `i` has a stable file, a file that changes every time, and a
/// file that exists only in even snapshots.
fn content(i: usize) -> SnapshotContent {
    let mut entities = vec![file("stable.py", "s"), file("moving.py", &format!("v{i}"))];
    if i.is_multiple_of(2) {
        entities.push(file("even.py", "e"));
    }
    SnapshotContent {
        entities,
        ..SnapshotContent::default()
    }
}

fn write(w: &mut Writer, parents: &[SnapshotId], i: usize, checkout: bool) -> SnapshotId {
    let meta = NewSnapshot {
        kind: SnapshotKind::Local,
        git_commit_oid: None,
        input_hash: ContentHash::of(format!("{i}").as_bytes()),
        config_hash: "cfg".into(),
        parser_versions: "{}".into(),
        resolver_versions: "{}".into(),
        has_source: true,
        label: None,
        checkout,
        parents: parents.to_vec(),
        lineage_base: None,
        worktree: Vec::new(),
    };
    let run = RunRecord {
        kind: RunKind::Full,
        started_at: 0,
        files_scanned: 1,
        files_parsed: 1,
        diagnostics: Vec::new(),
    };
    let options = WriteOptions {
        checkpoint_interval: 1000,
        ..WriteOptions::default()
    };
    w.write_snapshot(&meta, &content(i), &run, options, &CancellationToken::new())
        .unwrap()
        .snapshot
}

fn chain(w: &mut Writer, n: usize) -> Vec<SnapshotId> {
    let mut ids: Vec<SnapshotId> = Vec::new();
    for i in 0..n {
        let parents: Vec<SnapshotId> = ids.last().copied().into_iter().collect();
        ids.push(write(w, &parents, i, true));
    }
    ids
}

fn all_members(w: &Writer) -> HashMap<i64, Members> {
    list_snapshots(&w.conn, true)
        .unwrap()
        .into_iter()
        .map(|row| (row.id.get(), members(&w.conn, row.id).unwrap()))
        .collect()
}

fn checkpoints(w: &Writer) -> Vec<i64> {
    w.conn
        .prepare("SELECT snapshot_id FROM checkpoints ORDER BY snapshot_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn assert_unchanged(before: &HashMap<i64, Members>, after: &HashMap<i64, Members>) {
    for (id, now) in after {
        assert_eq!(Some(now), before.get(id), "snapshot {id} changed");
    }
}

fn policy(keep_days: u32, keep_count: u32, max_bytes: Option<u64>) -> RetentionPolicy {
    RetentionPolicy {
        keep_days,
        keep_count,
        max_bytes,
    }
}

#[test]
fn removing_a_middle_snapshot_relinks_its_child() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let ids = chain(&mut w, 6);
    // Only the root and the current snapshot are checkpoints.
    assert_eq!(checkpoints(&w), [ids[0].get(), ids[5].get()]);
    let before = all_members(&w);

    let report = w.remove_snapshot(ids[2], false).unwrap();
    assert_eq!(report.removed, [ids[2].get()]);
    assert_eq!(report.relinked, [ids[3].get()]);
    let after = all_members(&w);
    assert_eq!(after.len(), 5);
    assert_unchanged(&before, &after);
    let rows = list_snapshots(&w.conn, true).unwrap();
    let s3 = rows.iter().find(|r| r.id == ids[3]).unwrap();
    assert_eq!(s3.parents, [ids[1]]);
}

#[test]
fn removing_the_root_checkpoint_materializes_one_for_its_child() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let ids = chain(&mut w, 4);
    let before = all_members(&w);
    let report = w.remove_snapshot(ids[0], false).unwrap();
    assert_eq!(report.checkpoints_added, [ids[1].get()]);
    assert_unchanged(&before, &all_members(&w));
    assert_eq!(checkpoints(&w), [ids[1].get(), ids[3].get()]);
}

#[test]
fn merge_parents_are_kept_without_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let root = write(&mut w, &[], 0, true);
    let left = write(&mut w, &[root], 1, true);
    let right = write(&mut w, &[root], 2, true);
    let merge = write(&mut w, &[left, right], 3, true);
    let before = all_members(&w);
    let parents_of = |w: &Writer| {
        list_snapshots(&w.conn, true)
            .unwrap()
            .into_iter()
            .find(|r| r.id == merge)
            .unwrap()
            .parents
    };
    w.remove_snapshot(left, false).unwrap();
    assert_eq!(parents_of(&w), [root, right]);
    w.remove_snapshot(right, false).unwrap();
    assert_eq!(parents_of(&w), [root]);
    assert_unchanged(&before, &all_members(&w));
}

#[test]
fn current_and_pinned_snapshots_are_protected() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let ids = chain(&mut w, 5);
    let current = current_snapshot(&w.conn).unwrap().unwrap();
    assert!(w.remove_snapshot(current, true).is_err());

    assert!(w.set_pinned(ids[1], true).unwrap());
    assert!(checkpoints(&w).contains(&ids[1].get()));
    assert!(w.remove_snapshot(ids[1], false).is_err());
    assert!(!w.set_pinned(SnapshotId::new(999), true).unwrap());

    let before = all_members(&w);
    let report = w
        .collect_garbage(policy(0, 1, None), false, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.removed, [ids[0].get(), ids[2].get(), ids[3].get()]);
    assert_eq!(report.protected_pinned, [ids[1].get()]);
    let after = all_members(&w);
    assert_eq!(
        after
            .keys()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        [ids[1].get(), ids[4].get()].into()
    );
    assert_unchanged(&before, &after);
    assert!(report.versions_deleted > 0);
}

#[test]
fn rules_keep_recent_and_newest_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let ids = chain(&mut w, 6);
    // Everything was created just now: the age rule keeps it all.
    let report = w
        .collect_garbage(policy(30, 1, None), false, &CancellationToken::new())
        .unwrap();
    assert!(report.removed.is_empty());
    // The count rule keeps the newest three.
    let report = w
        .collect_garbage(policy(0, 3, None), false, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.removed, [ids[0].get(), ids[1].get(), ids[2].get()]);
}

#[test]
fn dry_run_reports_without_changing_anything() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let ids = chain(&mut w, 4);
    let before = all_members(&w);
    let report = w
        .collect_garbage(policy(0, 1, None), true, &CancellationToken::new())
        .unwrap();
    assert!(report.dry_run);
    assert_eq!(report.removed, [ids[0].get(), ids[1].get(), ids[2].get()]);
    assert_eq!(all_members(&w), before);
}

#[test]
fn size_budget_removes_the_oldest_unprotected_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let ids = chain(&mut w, 5);
    w.set_pinned(ids[0], true).unwrap();
    let before = all_members(&w);
    let report = w
        .collect_garbage(policy(30, 100, Some(0)), false, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.removed, [ids[1].get(), ids[2].get(), ids[3].get()]);
    assert_unchanged(&before, &all_members(&w));
    assert!(report.bytes_after <= report.bytes_before);
    w.compact().unwrap();
}

#[test]
fn on_demand_snapshots_keep_the_current_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = writer(&dir);
    let ids = chain(&mut w, 2);
    let current = current_snapshot(&w.conn).unwrap().unwrap();
    assert_eq!(current, ids[1]);
    // An on-demand snapshot whose parent is the current one must not take
    // the current snapshot's checkpoint away.
    write(&mut w, &[ids[1]], 7, false);
    assert!(checkpoints(&w).contains(&ids[1].get()));
    assert_eq!(current_snapshot(&w.conn).unwrap(), Some(ids[1]));
}
