//! Impact and cycle queries end to end.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use repomap_core::{AppDirs, Budget, CancellationToken, Config, EdgeKind, Truncation};
use repomap_engine::{
    CyclesRequest, Engine, ErrorKind, GraphLevel, ImpactReport, ImpactRequest, Target,
};

struct Project {
    src: tempfile::TempDir,
    _data: tempfile::TempDir,
    engine: Engine,
    stamp: u64,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let src = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
        let mut p = Self {
            src,
            _data: data,
            engine,
            stamp: 0,
        };
        for (rel, text) in files {
            p.write(rel, text);
        }
        p.engine
            .index(
                p.root(),
                &Config::default(),
                &CancellationToken::new(),
                &|_| {},
            )
            .unwrap();
        p
    }

    fn root(&self) -> &Path {
        self.src.path()
    }

    fn write(&mut self, rel: &str, text: &str) {
        self.stamp += 1;
        let path = self.root().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(
            SystemTime::now() - Duration::from_secs(7200) + Duration::from_secs(self.stamp),
        )
        .unwrap();
    }

    fn update(&self) {
        self.engine
            .update(
                self.root(),
                &Config::default(),
                &CancellationToken::new(),
                &|_| {},
            )
            .unwrap();
    }

    fn impact(&self, target: Target, budget: &Budget) -> ImpactReport {
        let request = ImpactRequest {
            target,
            kinds: Vec::new(),
            include_previous: true,
        };
        self.engine.impact(self.root(), &request, budget).unwrap()
    }
}

const SERVICE: &str = "def load(path):\n    return open(path).read()\n\n\ndef save(path, text):\n    return len(text)\n";
const API: &str = "from service import load\n\n\ndef handler(path):\n    return load(path)\n";
const CLI: &str = "from api import handler\n\n\ndef main():\n    return handler('x')\n";
const TEST: &str = "from api import handler\n\n\ndef test_handler():\n    assert handler('x')\n";
const TEST_SERVICE: &str = "def test_nothing():\n    pass\n";

fn project() -> Project {
    Project::new(&[
        ("service.py", SERVICE),
        ("api.py", API),
        ("cli.py", CLI),
        ("tests/test_api.py", TEST),
        ("tests/test_service.py", TEST_SERVICE),
    ])
}

fn names(entries: &[repomap_engine::impact::ImpactEntry]) -> Vec<String> {
    entries.iter().map(|e| e.entity.label()).collect()
}

#[test]
fn symbol_impact_with_evidence_and_tests() {
    let p = project();
    let report = p.impact(Target::Symbol("load".into()), &Budget::default());
    assert!(!report.target_removed);
    assert_eq!(report.target.qualified_name, "load");
    let direct = names(&report.direct);
    assert!(
        direct.iter().any(|n| n.starts_with("handler")),
        "{direct:?}"
    );
    // Imports point at the module, so they show up in file impact only.
    assert!(!direct.iter().any(|n| n == "api.py"), "{direct:?}");
    let indirect = names(&report.indirect);
    assert!(
        indirect.iter().any(|n| n.starts_with("main")),
        "{indirect:?}"
    );
    assert!(
        indirect.iter().any(|n| n.starts_with("test_handler")),
        "{indirect:?}"
    );

    let main = report
        .indirect
        .iter()
        .find(|e| e.entity.qualified_name == "main")
        .unwrap();
    assert_eq!(main.depth, 2);
    let hops: Vec<_> = main
        .evidence
        .iter()
        .map(|h| (h.kind, h.source.as_str(), h.target.as_str()))
        .collect();
    assert_eq!(
        hops,
        [("CALLS", "main", "handler"), ("CALLS", "handler", "load")]
    );
    assert_eq!(main.evidence[0].at.as_deref(), Some("cli.py:5"));

    let tests: Vec<_> = report
        .tests
        .iter()
        .map(|t| (t.path.as_str(), t.reason))
        .collect();
    assert!(
        tests.contains(&("tests/test_api.py", "depends")),
        "{tests:?}"
    );
    assert!(
        tests.contains(&("tests/test_service.py", "name")),
        "{tests:?}"
    );
    assert!(
        report
            .files
            .iter()
            .any(|f| f.path == "tests/test_api.py" && f.test)
    );
}

#[test]
fn file_impact_and_limits() {
    let p = project();
    let report = p.impact(Target::File("service.py".into()), &Budget::default());
    assert_eq!(report.target.kind, "file");
    assert!(report.changed >= 3, "the file and its two functions");
    let direct = names(&report.direct);
    assert!(
        direct.iter().any(|n| n.starts_with("handler")),
        "{direct:?}"
    );
    assert!(
        direct.iter().any(|n| n == "api.py"),
        "the import counts: {direct:?}"
    );

    let shallow = p.impact(
        Target::File("./service.py".into()),
        &Budget::default().with_depth(1),
    );
    assert!(shallow.indirect.is_empty());
    assert_eq!(shallow.truncated, Some(Truncation::Depth));

    let imports_only = p.engine.impact(
        p.root(),
        &ImpactRequest {
            target: Target::File("service.py".into()),
            kinds: vec![EdgeKind::Imports],
            include_previous: false,
        },
        &Budget::default(),
    );
    let imports_only = imports_only.unwrap();
    assert_eq!(names(&imports_only.direct), ["api.py"]);
    assert!(names(&imports_only.indirect).contains(&"cli.py".to_owned()));

    let missing = p.engine.impact(
        p.root(),
        &ImpactRequest {
            target: Target::File("nope.py".into()),
            kinds: Vec::new(),
            include_previous: true,
        },
        &Budget::default(),
    );
    assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
}

#[test]
fn deleted_declaration_reports_broken_dependents() {
    let mut p = project();
    p.write(
        "service.py",
        "def save(path, text):\n    return len(text)\n",
    );
    p.update();
    let report = p.impact(Target::Symbol("load".into()), &Budget::default());
    assert!(report.target_removed);
    let handler = report
        .direct
        .iter()
        .find(|e| e.entity.qualified_name == "handler")
        .expect("handler called load before the edit");
    assert!(handler.previous);
    assert!(report.previous.is_some());
}

#[test]
fn import_cycles_by_level() {
    let p = Project::new(&[
        (
            "pkg/a.py",
            "from pkg.b import fb\n\n\ndef fa():\n    return fb()\n",
        ),
        (
            "pkg/b.py",
            "from pkg.c import fc\n\n\ndef fb():\n    return fc()\n",
        ),
        (
            "pkg/c.py",
            "from pkg.a import fa\n\n\ndef fc():\n    return fa()\n",
        ),
        ("pkg/d.py", "from pkg.a import fa\n"),
        ("other/e.py", "from pkg.d import fa\n"),
    ]);
    let files = p
        .engine
        .cycles(
            p.root(),
            &CyclesRequest {
                level: GraphLevel::File,
                kinds: Vec::new(),
                include_candidates: false,
            },
        )
        .unwrap();
    assert_eq!(files.groups.len(), 1, "{:?}", files.groups);
    let group = &files.groups[0];
    assert_eq!(group.nodes, ["pkg/a.py", "pkg/b.py", "pkg/c.py"]);
    assert_eq!(
        group.example,
        ["pkg/a.py", "pkg/b.py", "pkg/c.py", "pkg/a.py"]
    );
    assert!(!group.weakest.is_empty());

    let packages = p
        .engine
        .cycles(
            p.root(),
            &CyclesRequest {
                level: GraphLevel::Package,
                kinds: Vec::new(),
                include_candidates: false,
            },
        )
        .unwrap();
    assert!(packages.groups.is_empty(), "other -> pkg only");
}

const DYNAMIC: &str = "\
class Fast:
    def run(self):
        return ping()


class Slow:
    def run(self):
        return mystery()


def ping():
    return pong()


def pong():
    return ping()


def start(worker):
    audit()
    return worker.run()
";

#[test]
fn at09_flow_terminates_and_labels_uncertainty() {
    let p = Project::new(&[("jobs.py", DYNAMIC)]);
    let flow = p
        .engine
        .flow(
            p.root(),
            "start",
            repomap_core::Direction::Outgoing,
            &[],
            &Budget::default(),
        )
        .unwrap();
    assert_eq!(flow.truncated, None);
    let names: Vec<_> = flow
        .nodes
        .iter()
        .map(|n| n.entity.qualified_name.as_str())
        .collect();
    assert!(
        names.contains(&"ping") && names.contains(&"pong"),
        "{names:?}"
    );
    // The method call on an unknown receiver is a candidate.
    let dynamic: Vec<_> = flow
        .edges
        .iter()
        .filter(|e| e.source_name == "start")
        .collect();
    assert!(!dynamic.is_empty());
    assert!(
        dynamic.iter().all(|e| e.candidates.is_some_and(|n| n >= 2)),
        "{dynamic:?}"
    );
    // ping <-> pong is a cycle: followed once, then marked.
    assert!(
        flow.edges
            .iter()
            .any(|e| e.revisit && e.target_name == "ping")
    );
    // Unresolved calls are open ends, not silently dropped.
    let opens: Vec<_> = flow
        .open_ends
        .iter()
        .map(|o| (o.source_name.as_str(), o.target.as_str(), o.resolution))
        .collect();
    assert!(
        opens.contains(&("start", "audit", "unresolved")),
        "{opens:?}"
    );

    let shallow = p
        .engine
        .flow(
            p.root(),
            "start",
            repomap_core::Direction::Outgoing,
            &[],
            &Budget::default().with_depth(1),
        )
        .unwrap();
    assert_eq!(shallow.truncated, Some(Truncation::Depth));
    assert!(!shallow.frontier.is_empty());

    let callers = p
        .engine
        .flow(
            p.root(),
            "pong",
            repomap_core::Direction::Incoming,
            &[],
            &Budget::default(),
        )
        .unwrap();
    assert!(callers.edges.iter().all(|e| e.kind == "CALLS"));
    assert!(
        callers
            .nodes
            .iter()
            .any(|n| n.entity.qualified_name == "start")
    );
}

#[test]
fn paths_between_symbols() {
    let p = project();
    let found = p
        .engine
        .flow_paths(p.root(), "main", "load", &[], &Budget::default())
        .unwrap();
    assert_eq!(found.paths.len(), 1);
    let steps: Vec<_> = found.paths[0]
        .steps
        .iter()
        .map(|s| (s.source_name.as_str(), s.target_name.as_str()))
        .collect();
    assert_eq!(steps, [("main", "handler"), ("handler", "load")]);
    let none = p
        .engine
        .flow_paths(p.root(), "load", "main", &[], &Budget::default())
        .unwrap();
    assert!(none.paths.is_empty());
}

#[test]
fn at08_call_path_change_between_snapshots() {
    let mut p = project();
    p.write(
        "api.py",
        "from service import save\n\n\ndef handler(path):\n    return save(path, 'x')\n",
    );
    p.update();
    let snaps = p.engine.snapshots(p.root(), false).unwrap();
    let (new, old) = (snaps[0].id, snaps[1].id);
    let report = p
        .engine
        .flow_diff(
            p.root(),
            &Config::default(),
            &repomap_engine::FlowDiffRequest {
                from: Some(format!("snap:{old}")),
                to: Some(format!("snap:{new}")),
                symbol: "main".into(),
                direction: repomap_core::Direction::Outgoing,
                kinds: Vec::new(),
            },
            &Budget::default(),
        )
        .unwrap();
    assert!(report.changed());
    let added: Vec<_> = report
        .added_edges
        .iter()
        .map(|e| e.target_name.as_str())
        .collect();
    let removed: Vec<_> = report
        .removed_edges
        .iter()
        .map(|e| e.target_name.as_str())
        .collect();
    assert_eq!(added, ["save"]);
    assert_eq!(removed, ["load"]);
    assert!(
        report
            .added_nodes
            .iter()
            .any(|n| n.entity.qualified_name == "save")
    );
    assert!(
        report
            .removed_nodes
            .iter()
            .any(|n| n.entity.qualified_name == "load")
    );
    assert_eq!(report.exists, [true, true]);

    // From the callee side the change is visible as reverse impact.
    let callee = p
        .engine
        .flow_diff(
            p.root(),
            &Config::default(),
            &repomap_engine::FlowDiffRequest {
                from: Some(format!("snap:{old}")),
                to: Some(format!("snap:{new}")),
                symbol: "save".into(),
                direction: repomap_core::Direction::Incoming,
                kinds: Vec::new(),
            },
            &Budget::default(),
        )
        .unwrap();
    let callers: Vec<_> = callee
        .affected_callers
        .iter()
        .map(|n| n.entity.qualified_name.as_str())
        .collect();
    assert!(
        callers.contains(&"handler") && callers.contains(&"main"),
        "{callers:?}"
    );
}

fn search(p: &Project, text: &str, kinds: &[&str]) -> repomap_engine::SearchReport {
    p.engine
        .search(
            p.root(),
            &repomap_engine::SearchRequest {
                text: text.into(),
                kinds: kinds.iter().map(|k| (*k).to_owned()).collect(),
                limit: 10,
                offset: 0,
            },
        )
        .unwrap()
}

#[test]
fn search_names_paths_and_words() {
    let p = Project::new(&[
        (
            "src/auth_service.py",
            "class AuthService:\n    def login(self):\n        return 1\n",
        ),
        (
            "src/load.py",
            "def load_graph():\n    return 2\n\n\ndef unload():\n    return 3\n",
        ),
    ]);
    let hits = search(&p, "service", &[]);
    let names: Vec<_> = hits
        .results
        .iter()
        .map(|r| r.qualified_name.as_str())
        .collect();
    assert!(
        names.contains(&"AuthService"),
        "camelCase words are indexed: {names:?}"
    );
    assert!(hits.results.iter().any(|r| r.kind == "file"), "paths too");
    assert!(!hits.rebuilt && !hits.stale);

    let first = &search(&p, "load_graph", &[]).results[0];
    assert_eq!(first.qualified_name, "load_graph");
    assert_eq!((first.path.as_str(), first.line), ("src/load.py", Some(1)));

    let methods = search(&p, "login", &["method"]);
    assert_eq!(methods.total, 1);
    assert_eq!(methods.results[0].qualified_name, "AuthService.login");
    assert_eq!(search(&p, "login", &["class"]).total, 0);
    assert_eq!(
        search(&p, "\"*:", &[]).total,
        0,
        "operators are not interpreted"
    );

    let mut paged = repomap_engine::SearchRequest {
        text: "src".into(),
        kinds: Vec::new(),
        limit: 1,
        offset: 0,
    };
    let page1 = p.engine.search(p.root(), &paged).unwrap();
    paged.offset = 1;
    let page2 = p.engine.search(p.root(), &paged).unwrap();
    assert!(page1.total >= 2);
    assert_eq!(page1.results.len(), 1);
    assert_ne!(page1.results[0].entity, page2.results[0].entity);
}

#[test]
fn stale_search_index_is_rebuilt_or_labelled() {
    let p = Project::new(&[("m.py", "def alpha():\n    return 1\n")]);
    let info = p.engine.info(p.root()).unwrap();
    let dir = info.index_dir.unwrap();
    let mark_stale = || {
        let conn = rusqlite::Connection::open(dir.join("index.sqlite")).unwrap();
        conn.execute("UPDATE search_state SET generation = 0", [])
            .unwrap();
        conn.execute("DELETE FROM search_docs", []).unwrap();
    };

    mark_stale();
    let lock = repomap_storage::WriterLock::try_acquire(&dir.join("writer.lock")).unwrap();
    let busy = search(&p, "alpha", &[]);
    assert!(busy.stale && !busy.rebuilt);
    drop(lock);

    let fixed = search(&p, "alpha", &[]);
    assert!(fixed.rebuilt && !fixed.stale);
    assert_eq!(fixed.total, 1);
    assert!(!search(&p, "alpha", &[]).rebuilt, "rebuilt once");
}

#[test]
fn code_search_reads_only_unchanged_files() {
    let mut p = Project::new(&[
        ("a.py", "def a():\n    return 'Needle here'\n"),
        ("b.py", "NEEDLE = 1\n"),
    ]);
    let found = p
        .engine
        .search_code(p.root(), "needle", &Budget::default())
        .unwrap();
    assert!(!found.case_sensitive);
    let spots: Vec<_> = found
        .matches
        .iter()
        .map(|m| (m.path.as_str(), m.line, m.column))
        .collect();
    assert_eq!(spots, [("a.py", 2, 13), ("b.py", 1, 1)]);
    let exact = p
        .engine
        .search_code(p.root(), "NEEDLE", &Budget::default())
        .unwrap();
    assert_eq!(exact.matches.len(), 1);
    let limited = p
        .engine
        .search_code(p.root(), "needle", &Budget::default().with_paths(1))
        .unwrap();
    assert_eq!(limited.truncated, Some(Truncation::Paths));

    p.write("b.py", "NEEDLE = 2\n");
    let after = p
        .engine
        .search_code(p.root(), "needle", &Budget::default())
        .unwrap();
    assert_eq!(after.changed_since_snapshot, ["b.py"]);
    assert_eq!(after.matches.len(), 1);
}

#[test]
fn symbol_graph_outline_and_source() {
    let mut p = Project::new(&[
        (
            "app/core.py",
            "class Store:\n    def load(self):\n        return parse()\n\n\ndef parse():\n    return 1\n",
        ),
        (
            "app/main.py",
            "from app.core import parse\n\n\ndef main():\n    return parse()\n",
        ),
    ]);
    let view = p
        .engine
        .graph(
            p.root(),
            &repomap_engine::GraphRequest {
                level: GraphLevel::Symbol,
                focus: Some("app/core.py".to_owned()),
                depth: 1,
                max_nodes: 500,
                include_external: false,
                kinds: Vec::new(),
            },
        )
        .unwrap();
    let ids: Vec<_> = view.nodes.iter().map(|node| node.id.as_str()).collect();
    assert!(ids.contains(&"app/core.py#Store.load"), "{ids:?}");
    assert!(
        ids.contains(&"app/main.py#main"),
        "callers one hop away: {ids:?}"
    );
    let parse = view
        .nodes
        .iter()
        .find(|node| node.id == "app/core.py#parse")
        .unwrap();
    assert_eq!(parse.kind, "symbol");
    assert_eq!(parse.symbol_kind, Some("function"));
    assert_eq!(parse.line, Some(6));
    assert!(
        view.edges
            .iter()
            .any(|edge| edge.source == "app/core.py#Store.load"
                && edge.target == "app/core.py#parse"
                && edge.kinds.contains_key("CALLS"))
    );
    assert!(
        view.nodes
            .iter()
            .any(|node| node.id == "app/main.py" && node.kind == "file"),
        "files stay nodes for imports"
    );

    let outline = p.engine.outline(p.root()).unwrap();
    let paths: Vec<_> = outline
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(paths, ["app/core.py", "app/main.py"]);
    let core = &outline.files[0];
    assert_eq!(core.language.as_deref(), Some("python"));
    let names: Vec<_> = core
        .symbols
        .iter()
        .map(|entry| (entry.name.as_str(), entry.depth))
        .collect();
    assert_eq!(names, [("Store", 0), ("load", 1), ("parse", 0)]);
    assert_eq!(core.symbols[1].line, Some(2));

    let source = p.engine.source(p.root(), "app/main.py").unwrap();
    assert_eq!(source.status, repomap_engine::SourceStatus::Current);
    assert!(source.text.unwrap().starts_with("from app.core"));
    for bad in ["../outside.py", "/etc/passwd", "app/missing.py"] {
        let error = p.engine.source(p.root(), bad).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{bad}");
    }
    p.write("app/main.py", "def main():\n    return 2\n");
    let changed = p.engine.source(p.root(), "app/main.py").unwrap();
    assert_eq!(changed.status, repomap_engine::SourceStatus::Changed);
    assert!(changed.text.is_none());
}
