//! Randomized stress test: incremental analysis of a synthetic polyglot
//! project must always equal a full analysis.
//!
//! The seed and the number of edits come from `REPOMAP_STRESS_SEED` and
//! `REPOMAP_STRESS_EDITS` when set, so a failure printed by CI can be
//! replayed locally and longer runs can be made on demand.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use repomap_bench::{EditKind, Spec, Synthetic};
use repomap_core::{AppDirs, CancellationToken, Config, ProjectId};
use repomap_engine::Engine;
use repomap_storage::{ProjectStore, current_snapshot, load_graph};

fn env_or(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Canonical, id-free rendering of the current snapshot.
fn canonical(engine: &Engine, root: &Path) -> BTreeSet<String> {
    let info = engine.info(root).unwrap();
    let id: ProjectId = info.project_id.unwrap().parse().unwrap();
    let conn = ProjectStore::new(engine.dirs(), id).open_reader().unwrap();
    let snapshot = current_snapshot(&conn).unwrap().unwrap();
    let graph = load_graph(&conn, snapshot).unwrap();
    let keys: HashMap<_, _> = graph
        .entities
        .iter()
        .map(|e| (e.id, e.key.clone()))
        .collect();
    let mut out = BTreeSet::new();
    for e in &graph.entities {
        out.insert(format!(
            "E {} {} {} {:?} {:?} parent={:?}",
            e.key,
            e.kind,
            e.qualified_name,
            e.symbol_kind,
            e.span,
            e.parent.map(|p| keys[&p].clone())
        ));
    }
    for e in &graph.edges {
        out.insert(format!(
            "R {} {} -> {} {} {} n={} line={:?} {}",
            e.kind,
            keys[&e.source],
            e.target
                .map_or_else(|| e.target_key.clone().unwrap(), |t| keys[&t].clone()),
            e.resolution,
            e.confidence,
            e.candidate_count,
            e.site_line,
            e.evidence
        ));
    }
    out
}

#[test]
fn random_edits_keep_incremental_equal_to_full() {
    let seed = env_or("REPOMAP_STRESS_SEED", 0x5eed);
    let edits = env_or("REPOMAP_STRESS_EDITS", 30);
    let work = tempfile::tempdir().unwrap();
    let mut project =
        Synthetic::generate(work.path().join("project"), &Spec { files: 48, seed }).unwrap();
    let root = project.root().canonicalize().unwrap();
    let inc = Engine::with_dirs(AppDirs::new(work.path().join("inc"), work.path().join("c")));
    let full = Engine::with_dirs(AppDirs::new(
        work.path().join("full"),
        work.path().join("c"),
    ));
    let config = Config::default();
    let cancel = CancellationToken::new();
    let quiet = |_| {};
    inc.index(&root, &config, &cancel, &quiet).unwrap();

    for step in 0..edits {
        let edit = project.random_edit().unwrap();
        let report = inc.update(&root, &config, &cancel, &quiet).unwrap();
        let stats = report.incremental.expect("update runs incrementally");
        let sources = edit
            .paths
            .iter()
            .filter(|p| edit.kind != EditKind::DeleteFile || p.ends_with("lib.rs"))
            .count();
        assert!(
            stats.reparsed <= sources,
            "seed {seed} step {step}: {edit:?} re-parsed {} files",
            stats.reparsed
        );
        full.index(&root, &config, &cancel, &quiet).unwrap();
        let (a, b) = (canonical(&inc, &root), canonical(&full, &root));
        if a != b {
            let missing: Vec<_> = b.difference(&a).take(10).collect();
            let extra: Vec<_> = a.difference(&b).take(10).collect();
            panic!(
                "seed {seed} step {step}: {edit:?} diverged\nmissing from incremental: {missing:#?}\nextra in incremental: {extra:#?}"
            );
        }
    }
}
