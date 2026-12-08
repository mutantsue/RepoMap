//! Lineage across snapshots: renames and moves keep entity ids (AT-03);
//! copies are new entities, never moves (AT-04).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use repomap_core::{AppDirs, CancellationToken, Config, EntityId, ProjectId};
use repomap_engine::Engine;
use repomap_storage::{ProjectStore, current_snapshot, load_graph};

fn ids(engine: &Engine, root: &Path) -> HashMap<String, EntityId> {
    let info = engine.info(root).unwrap();
    let id: ProjectId = info.project_id.unwrap().parse().unwrap();
    let conn = ProjectStore::new(engine.dirs(), id).open_reader().unwrap();
    let snapshot = current_snapshot(&conn).unwrap().unwrap();
    load_graph(&conn, snapshot)
        .unwrap()
        .entities
        .into_iter()
        .map(|e| (e.key, e.id))
        .collect()
}

fn setup() -> (tempfile::TempDir, tempfile::TempDir, Engine) {
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/__init__.py"), "").unwrap();
    fs::write(
        root.join("pkg/tools.py"),
        "def parse(text):\n    return text.split()\n\n\ndef render(items):\n    return ' '.join(items)\n",
    )
    .unwrap();
    fs::write(
        root.join("pkg/main.py"),
        "from pkg.tools import parse\n\n\ndef run():\n    return parse('a b')\n",
    )
    .unwrap();
    let data = tempfile::tempdir().unwrap();
    let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
    (src, data, engine)
}

#[test]
fn moved_file_and_renamed_symbol_keep_their_ids() {
    let (src, _data, engine) = setup();
    let root = src.path();
    let config = Config::default();
    let cancel = CancellationToken::new();
    let quiet = |_| {};
    engine.index(root, &config, &cancel, &quiet).unwrap();
    let before = ids(&engine, root);

    // Move the file to a new directory.
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::rename(root.join("pkg/tools.py"), root.join("lib/tools.py")).unwrap();
    let report = engine.update(root, &config, &cancel, &quiet).unwrap();
    assert!(
        report.lineage.get("MOVED").copied().unwrap_or(0) >= 3,
        "{:?}",
        report.lineage
    );
    let after = ids(&engine, root);
    assert_eq!(before["file:pkg/tools.py"], after["file:lib/tools.py"]);
    assert_eq!(
        before["sym:pkg/tools.py#parse"],
        after["sym:lib/tools.py#parse"]
    );
    assert_eq!(
        before["sym:pkg/tools.py#render"],
        after["sym:lib/tools.py#render"]
    );

    // Rename a function without touching its body.
    fs::write(
        root.join("lib/tools.py"),
        "def tokenize(text):\n    return text.split()\n\n\ndef render(items):\n    return ' '.join(items)\n",
    )
    .unwrap();
    let report = engine.index(root, &config, &cancel, &quiet).unwrap();
    assert_eq!(
        report.lineage.get("RENAMED"),
        Some(&1),
        "{:?}",
        report.lineage
    );
    let renamed = ids(&engine, root);
    assert_eq!(
        before["sym:pkg/tools.py#parse"],
        renamed["sym:lib/tools.py#tokenize"]
    );
    assert_eq!(after["file:lib/tools.py"], renamed["file:lib/tools.py"]);
}

#[test]
fn copied_file_is_added_not_moved() {
    let (src, _data, engine) = setup();
    let root = src.path();
    let config = Config::default();
    let cancel = CancellationToken::new();
    let quiet = |_| {};
    engine.index(root, &config, &cancel, &quiet).unwrap();
    let before = ids(&engine, root);

    fs::copy(root.join("pkg/tools.py"), root.join("pkg/tools_copy.py")).unwrap();
    let report = engine.update(root, &config, &cancel, &quiet).unwrap();
    assert_eq!(report.lineage.get("MOVED"), None, "{:?}", report.lineage);
    assert_eq!(
        report.lineage.get("ADDED"),
        Some(&3),
        "{:?}",
        report.lineage
    );
    let after = ids(&engine, root);
    assert_eq!(before["file:pkg/tools.py"], after["file:pkg/tools.py"]);
    assert!(
        !before
            .values()
            .any(|id| *id == after["file:pkg/tools_copy.py"])
    );
}
