use std::path::{Path, PathBuf};

use repomap_core::{EdgeKind, Language, Resolution, SourceText};

use super::*;
use crate::parse::parse_file;

/// Parses an in-memory project and resolves it.
fn project(files: &[(&str, &str)]) -> ResolvedGraph {
    let parsed: Vec<ParsedFile> = files
        .iter()
        .filter_map(|(path, text)| {
            let path = Path::new(path);
            let language = Language::from_path(path)?;
            parse_file(path, language, &SourceText::from_bytes(text.as_bytes()))
        })
        .collect();
    let layout = Layout::discover(files.iter().map(|(p, _)| Path::new(*p)), |p| {
        files
            .iter()
            .find(|(f, _)| Path::new(f) == p)
            .map(|(_, t)| (*t).to_owned())
    });
    resolve(&parsed, &layout)
}

fn node(key: &NodeKey) -> String {
    match key {
        NodeKey::File { path } => display(path),
        NodeKey::Symbol {
            path,
            qualified_name,
        } => format!("{}#{qualified_name}", display(path)),
    }
}

fn render(graph: &ResolvedGraph) -> String {
    let mut out = String::new();
    for e in graph.edges.iter().filter(|e| {
        e.kind != EdgeKind::Contains || !matches!(e.target, Target::Node(NodeKey::Symbol { .. }))
    }) {
        let target = match &e.target {
            Target::Node(n) => node(n),
            other => other.key().unwrap_or_default(),
        };
        out.push_str(&format!(
            "{} {} -> {} [{} {}{}] {}\n",
            e.kind,
            node(&e.source),
            target,
            e.resolution,
            e.confidence,
            if e.candidate_count > 0 {
                format!(" n={}", e.candidate_count)
            } else {
                String::new()
            },
            e.evidence
        ));
    }
    out
}

fn edge<'g>(
    graph: &'g ResolvedGraph,
    kind: EdgeKind,
    source: &str,
    target: &str,
) -> Option<&'g ResolvedEdge> {
    graph.edges.iter().find(|e| {
        e.kind == kind
            && node(&e.source) == source
            && match &e.target {
                Target::Node(n) => node(n) == target,
                other => other.key().as_deref() == Some(target),
            }
    })
}

#[test]
fn rust_project() {
    let graph = project(&[
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        (
            "src/lib.rs",
            "pub mod store;\nmod auth;\npub use store::Store;\n\npub fn run() { auth::login(\"x\"); helper(); }\nfn helper() {}\n",
        ),
        (
            "src/auth.rs",
            "use crate::store::{Store, cache::Cache as C};\nuse super::helper;\nuse std::collections::HashMap;\n\npub fn login(name: &str) -> bool {\n    let s = Store::open();\n    s.check(name);\n    C::new();\n    let _m: HashMap<String, Store> = HashMap::new();\n    missing_fn();\n    Some(1);\n    helper();\n    true\n}\n",
        ),
        (
            "src/store/mod.rs",
            "pub mod cache;\npub struct Store;\nimpl Store {\n    pub fn open() -> Self { Self::default_store() }\n    fn default_store() -> Self { Store }\n    pub fn check(&self, _n: &str) { self.audit(); }\n    fn audit(&self) {}\n}\n",
        ),
        (
            "src/store/cache.rs",
            "pub struct Cache;\nimpl Cache { pub fn new() -> Self { Cache } }\n",
        ),
    ]);
    insta::assert_snapshot!(render(&graph));
    let e = edge(
        &graph,
        EdgeKind::Calls,
        "src/auth.rs#login",
        "src/store/mod.rs#Store::open",
    )
    .unwrap();
    assert_eq!(e.resolution, Resolution::Resolved);
    assert_eq!(e.confidence, Confidence::High);
    let e = edge(
        &graph,
        EdgeKind::Calls,
        "src/auth.rs#login",
        "unresolved:missing_fn",
    )
    .unwrap();
    assert_eq!(e.resolution, Resolution::Unresolved);
    assert!(
        graph
            .dependencies
            .iter()
            .any(|d| d.kind == InputKind::Config && d.key == "Cargo.toml")
    );
}

#[test]
fn python_project() {
    let graph = project(&[
        ("app/__init__.py", "from .service import UserService\n"),
        (
            "app/service.py",
            "import os\nfrom . import helpers\nfrom .models import User, Base as B\nfrom .missing import nothing\n\nclass UserService(B):\n    def find(self, name) -> User:\n        helpers.audit(name)\n        os.path.join(name)\n        self._load(name)\n        return User(name)\n\n    def _load(self, name):\n        return len(name)\n",
        ),
        ("app/helpers.py", "def audit(name):\n    pass\n"),
        (
            "app/models.py",
            "class Base:\n    pass\n\nclass User(Base):\n    pass\n",
        ),
        (
            "main.py",
            "import app\nfrom app import UserService\nimport app.models as models\n\ndef main():\n    svc = UserService()\n    svc.find('x')\n    models.User('y')\n    app.helpers.audit('z')\n",
        ),
    ]);
    insta::assert_snapshot!(render(&graph));
    let e = edge(
        &graph,
        EdgeKind::Calls,
        "main.py#main",
        "app/service.py#UserService",
    )
    .unwrap();
    assert_eq!(
        e.confidence,
        Confidence::Medium,
        "bound through the package re-export"
    );
    let e = edge(
        &graph,
        EdgeKind::Calls,
        "main.py#main",
        "app/service.py#UserService.find",
    )
    .unwrap();
    assert_eq!(e.resolution, Resolution::Candidates);
}

#[test]
fn javascript_and_typescript_project() {
    let graph = project(&[
        (
            "tsconfig.json",
            r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@lib/*": ["src/lib/*"] } } }"#,
        ),
        (
            "src/index.ts",
            "import { format, Logger } from \"@lib/util\";\nimport * as api from \"./api\";\nimport React from \"react\";\nimport def from \"./api\";\nimport { gone } from \"./nowhere\";\n\nexport function main(): void {\n  const log = new Logger();\n  log.write(format(api.fetchUser(1)));\n  def();\n  console.log(React);\n  unknownThing();\n}\n",
        ),
        (
            "src/api.js",
            "const { join } = require(\"path\");\nexport function fetchUser(id) { return join(\"u\", id); }\nexport default function handler() { return fetchUser(0); }\n",
        ),
        (
            "src/lib/util.ts",
            "export * from \"./format\";\nexport class Logger { write(s: string) { this.flush(); } flush() {} }\n",
        ),
        (
            "src/lib/format.ts",
            "export function format(x: unknown): string { return String(x); }\n",
        ),
    ]);
    insta::assert_snapshot!(render(&graph));
    let e = edge(
        &graph,
        EdgeKind::Calls,
        "src/index.ts#main",
        "src/lib/format.ts#format",
    )
    .unwrap();
    assert_eq!(e.resolution, Resolution::Resolved);
    assert_eq!(e.confidence, Confidence::Medium, "through `export *`");
    assert!(
        graph
            .dependencies
            .iter()
            .any(|d| d.kind == InputKind::Config && d.key == "tsconfig.json")
    );
}

#[test]
fn every_reference_produces_an_edge() {
    let files = [("a.py", "def f():\n    g()\n    h.i()\n    j()\n")];
    let graph = project(&files);
    let calls: Vec<_> = graph
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls)
        .collect();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|e| e.resolution == Resolution::Unresolved));
    assert!(graph.dependencies.iter().any(|d| d.key == "*#g"));
}

#[test]
fn ambiguous_names_become_bounded_candidates() {
    let mut files: Vec<(String, String)> = (0..3)
        .map(|i| {
            (
                format!("m{i}.py"),
                "class C:\n    def run(self):\n        pass\n".to_owned(),
            )
        })
        .collect();
    files.push(("main.py".into(), "def go(x):\n    x.run()\n".into()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let graph = project(&refs);
    let runs: Vec<_> = graph
        .edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && node(&e.source) == "main.py#go")
        .collect();
    assert_eq!(runs.len(), 3);
    assert!(
        runs.iter()
            .all(|e| e.resolution == Resolution::Candidates && e.candidate_count == 3)
    );
    assert!(runs.iter().all(|e| e.confidence == Confidence::Low));

    let many: Vec<(String, String)> = (0..12)
        .map(|i| (format!("n{i}.py"), "def run():\n    pass\n".to_owned()))
        .chain(std::iter::once((
            "main.py".to_owned(),
            "def go(x):\n    x.run()\n".to_owned(),
        )))
        .collect();
    let refs: Vec<(&str, &str)> = many.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let graph = project(&refs);
    let e = graph
        .edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls)
        .unwrap();
    assert_eq!(e.resolution, Resolution::Unresolved);
    assert!(e.evidence.contains("too ambiguous"));
}

#[test]
fn reexport_cycles_terminate() {
    let graph = project(&[
        ("a.ts", "export * from \"./b\";\n"),
        ("b.ts", "export * from \"./a\";\n"),
        ("c.ts", "import { x } from \"./a\";\nx();\n"),
    ]);
    let e = graph
        .edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls)
        .unwrap();
    assert_eq!(e.resolution, Resolution::Unresolved);
}

#[test]
fn output_is_deterministic() {
    let files = [
        (
            "x.ts",
            "import { y } from \"./y\";\nexport function x() { y(); }\n",
        ),
        (
            "y.ts",
            "import { x } from \"./x\";\nexport function y() { x(); }\n",
        ),
    ];
    let a = project(&files);
    let mut reversed = files;
    reversed.reverse();
    let b = project(&reversed);
    assert_eq!(render(&a), render(&b));
    assert_eq!(a.dependencies, b.dependencies);
    let _ = PathBuf::new();
}

#[test]
fn subset_resolution_matches_the_full_result_for_included_files() {
    let files = [
        ("a.py", "from b import g\n\ndef f():\n    g()\n    h()\n"),
        ("b.py", "def g():\n    pass\n\ndef h():\n    pass\n"),
        ("c.py", "import b\n\ndef k():\n    b.h()\n"),
    ];
    let full = project(&files);
    let parsed: Vec<ParsedFile> = files
        .iter()
        .map(|(p, t)| {
            parse_file(
                Path::new(p),
                Language::Python,
                &SourceText::from_bytes(t.as_bytes()),
            )
            .unwrap()
        })
        .collect();
    let layout = Layout::discover(files.iter().map(|(p, _)| Path::new(*p)), |_| None);
    let include: HashSet<PathBuf> = [PathBuf::from("a.py")].into();
    let subset = resolve_subset(&parsed, &layout, &include);
    let expected: Vec<_> = full
        .edges
        .iter()
        .filter(|e| e.source.path() == Path::new("a.py"))
        .cloned()
        .collect();
    assert_eq!(subset.edges, expected);
    assert!(
        subset
            .dependencies
            .iter()
            .all(|d| d.consumer.path() == Path::new("a.py"))
    );
}
