//! Incremental analysis must produce the same graph as a full analysis.
//!
//! A seeded sequence of random edits (body edits, renames, new and removed
//! calls, new and deleted files) is applied to a small multi-language
//! project. After every edit, `update` in one data directory is compared
//! with `index` in another.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use repomap_core::{AppDirs, CancellationToken, Config, ProjectId};
use repomap_engine::Engine;
use repomap_storage::{ProjectStore, current_snapshot, load_graph};

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }
}

fn base_time() -> SystemTime {
    SystemTime::now() - Duration::from_secs(7200)
}

fn write(root: &Path, rel: &str, text: &str, stamp: u64) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(base_time() + Duration::from_secs(stamp))
        .unwrap();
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

fn py_module(i: usize, callee: &str, body: usize) -> String {
    format!(
        "from pkg.m{callee} import f{callee}\n\n\ndef f{i}(x):\n    y = x + {body}\n    return f{callee}(y)\n\n\nclass C{i}:\n    def run(self):\n        return self.helper()\n\n    def helper(self):\n        return f{i}(1)\n"
    )
}

#[test]
fn incremental_updates_equal_full_analysis() {
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    let mut stamp = 1;
    for i in 0..6 {
        write(
            root,
            &format!("pkg/m{i}.py"),
            &py_module(i, &((i + 1) % 6).to_string(), 0),
            0,
        );
    }
    write(root, "pkg/__init__.py", "", 0);
    write(
        root,
        "web/util.ts",
        "export function fmt(x: number): string { return String(x); }\n",
        0,
    );
    write(
        root,
        "web/main.ts",
        "import { fmt } from \"./util\";\nexport function main() { return fmt(1); }\n",
        0,
    );
    write(root, "Cargo.toml", "[package]\nname = \"demo\"\n", 0);
    write(
        root,
        "src/lib.rs",
        "mod a;\npub fn top() { a::run(); }\n",
        0,
    );
    write(
        root,
        "src/a.rs",
        "pub fn run() { helper(); }\nfn helper() {}\n",
        0,
    );

    let data_inc = tempfile::tempdir().unwrap();
    let data_full = tempfile::tempdir().unwrap();
    let inc = Engine::with_dirs(AppDirs::new(data_inc.path(), data_inc.path()));
    let full = Engine::with_dirs(AppDirs::new(data_full.path(), data_full.path()));
    let config = Config::default();
    let cancel = CancellationToken::new();
    let quiet = |_| {};
    inc.index(root, &config, &cancel, &quiet).unwrap();

    let mut rng = Lcg(0x5eed);
    let mut bodies = [0usize; 6];
    let mut callees: Vec<String> = (0..6).map(|i| ((i + 1) % 6).to_string()).collect();
    let mut extra = 0;
    for step in 0..40 {
        let i = rng.next(6);
        let kind = rng.next(6);
        match kind {
            // Body edit: only this file changes.
            0 | 1 => {
                bodies[i] += 1;
                write(
                    root,
                    &format!("pkg/m{i}.py"),
                    &py_module(i, &callees[i], bodies[i]),
                    stamp,
                );
            }
            // Call a different module (changes imports and the call target).
            2 => {
                callees[i] = rng.next(6).to_string();
                write(
                    root,
                    &format!("pkg/m{i}.py"),
                    &py_module(i, &callees[i], bodies[i]),
                    stamp,
                );
            }
            // Rename the function (callers become unresolved).
            3 => {
                let text = py_module(i, &callees[i], bodies[i])
                    .replace(&format!("def f{i}("), &format!("def g{i}("));
                write(root, &format!("pkg/m{i}.py"), &text, stamp);
            }
            // Add a file that declares another `run` (changes candidates).
            4 => {
                extra += 1;
                write(
                    root,
                    &format!("pkg/extra{extra}.py"),
                    "class X:\n    def run(self):\n        pass\n",
                    stamp,
                );
            }
            // Delete an added file, or edit Rust.
            _ => {
                if extra > 0 && rng.next(2) == 0 {
                    fs::remove_file(root.join(format!("pkg/extra{extra}.py"))).unwrap();
                    extra -= 1;
                } else {
                    let body = format!(
                        "pub fn run() {{ helper(); helper(); }}\nfn helper() {{ let _ = {step}; }}\n"
                    );
                    write(root, "src/a.rs", &body, stamp);
                }
            }
        }
        stamp += 1;
        let report = inc.update(root, &config, &cancel, &quiet).unwrap();
        full.index(root, &config, &cancel, &quiet).unwrap();
        let (a, b) = (canonical(&inc, root), canonical(&full, root));
        let only_inc: Vec<_> = a.difference(&b).collect();
        let only_full: Vec<_> = b.difference(&a).collect();
        assert!(
            only_inc.is_empty() && only_full.is_empty(),
            "step {step} (edit {kind} on m{i}): {:?}\nonly incremental: {only_inc:#?}\nonly full: {only_full:#?}",
            report.incremental
        );
        let stats = report.incremental.unwrap();
        if kind <= 1 {
            assert_eq!(
                stats.reparsed, 1,
                "step {step}: a body edit parses one file"
            );
            assert!(
                stats.escalation.is_none(),
                "step {step}: {:?}",
                stats.escalation
            );
        }
    }
}

#[test]
fn body_edit_reuses_everything_else() {
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    for i in 0..4 {
        write(
            root,
            &format!("pkg/m{i}.py"),
            &py_module(i, &((i + 1) % 4).to_string(), 0),
            0,
        );
    }
    let data = tempfile::tempdir().unwrap();
    let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
    let (config, cancel) = (Config::default(), CancellationToken::new());
    engine.index(root, &config, &cancel, &|_| {}).unwrap();
    write(root, "pkg/m2.py", &py_module(2, "3", 7), 1);
    let report = engine.update(root, &config, &cancel, &|_| {}).unwrap();
    let stats = report.incremental.unwrap();
    assert_eq!((stats.modified, stats.reparsed, stats.cached), (1, 1, 3));
    assert_eq!(
        stats.reresolved, 1,
        "the surface did not change, so no caller is re-resolved"
    );
    // The file and f2 changed (content and body fingerprints).
    assert_eq!(report.entities.added, 2);
    assert_eq!(report.entities.removed, 2);

    // A rename changes the surface: callers of f2 are re-resolved.
    let renamed = py_module(2, "3", 7).replace("def f2(", "def g2(");
    write(root, "pkg/m2.py", &renamed, 2);
    let stats = engine
        .update(root, &config, &cancel, &|_| {})
        .unwrap()
        .incremental
        .unwrap();
    assert_eq!(stats.reresolved, 2, "m2 and its importer m1");

    // Unchanged tree: nothing to do.
    let report = engine.update(root, &config, &cancel, &|_| {}).unwrap();
    let stats = report.incremental.unwrap();
    assert_eq!((stats.reparsed, stats.reresolved), (0, 0));
    assert_eq!(report.entities.added + report.edges.added, 0);
}

/// Packages and namespaces span files: a change in one file can change
/// how names in its siblings resolve, without any import between them.
#[test]
fn package_languages_update_like_full_analysis() {
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    write(root, "go.mod", "module example.com/demo\n", 0);
    write(
        root,
        "store/store.go",
        "package store\n\nfunc Open() int { return helper() }\n",
        0,
    );
    write(
        root,
        "store/helper.go",
        "package store\n\nfunc helper() int { return 1 }\n",
        0,
    );
    write(
        root,
        "cmd/main.go",
        "package main\n\nimport \"example.com/demo/store\"\n\nfunc main() { store.Open() }\n",
        0,
    );
    write(
        root,
        "java/app/App.java",
        "package app;\n\npublic class App { void run() { new Repo().save(); } }\n",
        0,
    );
    write(
        root,
        "java/app/Repo.java",
        "package app;\n\nclass Repo { void save() {} }\n",
        0,
    );
    write(
        root,
        "cs/Cart.cs",
        "namespace Shop { public partial class Cart { public void Add() { Total(); } } }\n",
        0,
    );
    write(
        root,
        "cs/Cart.Total.cs",
        "namespace Shop { public partial class Cart { int Total() => 0; } }\n",
        0,
    );
    write(
        root,
        "cpp/geo.hpp",
        "namespace geo { class Shape { public: int area(); int side() { return 1; } }; }\n",
        0,
    );
    write(
        root,
        "cpp/geo.cpp",
        "#include \"geo.hpp\"\nnamespace geo { int Shape::area() { return side() * side(); } }\n",
        0,
    );

    let data_inc = tempfile::tempdir().unwrap();
    let data_full = tempfile::tempdir().unwrap();
    let inc = Engine::with_dirs(AppDirs::new(data_inc.path(), data_inc.path()));
    let full = Engine::with_dirs(AppDirs::new(data_full.path(), data_full.path()));
    let config = Config::default();
    let cancel = CancellationToken::new();
    let quiet = |_| {};
    inc.index(root, &config, &cancel, &quiet).unwrap();

    let edits: &[(&str, &str)] = &[
        // Rename a function its sibling file calls.
        (
            "store/helper.go",
            "package store\n\nfunc helper2() int { return 1 }\n",
        ),
        // Bring the name back under a body change.
        (
            "store/helper.go",
            "package store\n\nfunc helper() int { return 2 }\n",
        ),
        // The Java class used from its package loses its method.
        (
            "java/app/Repo.java",
            "package app;\n\nclass Repo { void store() {} }\n",
        ),
        (
            "java/app/Repo.java",
            "package app;\n\nclass Repo { void save() {} }\n",
        ),
        // A partial type's member moves away.
        (
            "cs/Cart.Total.cs",
            "namespace Shop { public partial class Cart { int Sum() => 0; } }\n",
        ),
        // The header's inline member is renamed.
        (
            "cpp/geo.hpp",
            "namespace geo { class Shape { public: int area(); int edge() { return 1; } }; }\n",
        ),
        (
            "cpp/geo.hpp",
            "namespace geo { class Shape { public: int area(); int side() { return 2; } }; }\n",
        ),
        // The importing file changes what it calls.
        (
            "cmd/main.go",
            "package main\n\nimport \"example.com/demo/store\"\n\nfunc main() { store.Open(); store.Close() }\n",
        ),
    ];
    for (step, (path, text)) in edits.iter().enumerate() {
        write(root, path, text, step as u64 + 1);
        let report = inc.update(root, &config, &cancel, &quiet).unwrap();
        full.index(root, &config, &cancel, &quiet).unwrap();
        let (a, b) = (canonical(&inc, root), canonical(&full, root));
        let only_inc: Vec<_> = a.difference(&b).collect();
        let only_full: Vec<_> = b.difference(&a).collect();
        assert!(
            only_inc.is_empty() && only_full.is_empty(),
            "step {step} ({path}): {:?}\nonly incremental: {only_inc:#?}\nonly full: {only_full:#?}",
            report.incremental
        );
        assert!(
            report.incremental.as_ref().unwrap().escalation.is_none(),
            "step {step}: an edit without new files stays incremental"
        );
    }
}
