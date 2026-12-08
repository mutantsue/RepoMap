//! Interrupted runs leave the previous snapshot and the search index intact
//! and are cleaned up by the next writer (AT-10).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;

use repomap_core::{AppDirs, CancellationToken, Config, ProjectId};
use repomap_engine::{Engine, ErrorKind};
use repomap_storage::{ProjectStore, current_snapshot, list_snapshots, load_graph};

#[test]
fn crashed_and_cancelled_runs_keep_the_previous_snapshot() {
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    fs::write(root.join("a.py"), "def a():\n    return 1\n").unwrap();
    let data = tempfile::tempdir().unwrap();
    let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
    let config = Config::default();
    let first = engine
        .index(root, &config, &CancellationToken::new(), &|_| {})
        .unwrap();
    let id: ProjectId = engine
        .info(root)
        .unwrap()
        .project_id
        .unwrap()
        .parse()
        .unwrap();
    let store = ProjectStore::new(engine.dirs(), id);

    // A process killed mid-run leaves a committed staging marker and
    // possibly versions that nothing references.
    {
        let writer = store.open_writer().unwrap();
        writer
            .conn
            .execute_batch(
                "INSERT INTO snapshots (kind, input_hash, created_at, status, generation, config_hash)
                 VALUES ('local', x'00', 0, 'staging', 0, 'cfg');
                 INSERT INTO entities (id, kind, first_snapshot_id) VALUES (9999, 'file', 0);
                 INSERT INTO entity_versions (entity_id, key, digest, name, qualified_name, analysis_level)
                 VALUES (9999, 'file:ghost.py', x'00', 'ghost.py', 'ghost.py', 1);",
            )
            .unwrap();
    }
    let reader = store.open_reader().unwrap();
    assert_eq!(
        current_snapshot(&reader).unwrap().unwrap().get(),
        first.snapshot
    );
    assert_eq!(list_snapshots(&reader, false).unwrap().len(), 2);
    drop(reader);

    // A cancelled run publishes nothing.
    let cancel = CancellationToken::new();
    cancel.cancel();
    fs::write(root.join("a.py"), "def a():\n    return 2\n").unwrap();
    let err = engine.index(root, &config, &cancel, &|_| {}).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Cancelled);

    // The next run cleans up and continues from the last complete snapshot.
    let next = engine
        .update(root, &config, &CancellationToken::new(), &|_| {})
        .unwrap();
    assert_eq!(next.parents, [first.snapshot]);
    let reader = store.open_reader().unwrap();
    let rows = list_snapshots(&reader, false).unwrap();
    assert_eq!(rows.len(), 2, "staging marker removed");
    let ghosts: i64 = reader
        .query_row(
            "SELECT count(*) FROM entity_versions WHERE key = 'file:ghost.py'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ghosts, 0);
    // Search documents describe exactly the current snapshot.
    let current = current_snapshot(&reader).unwrap().unwrap();
    let entities = load_graph(&reader, current).unwrap().entities.len() as i64;
    let docs: i64 = reader
        .query_row("SELECT count(*) FROM search_docs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(docs, entities);
}
