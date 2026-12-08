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

fn resolved(graph: &ResolvedGraph, kind: EdgeKind, source: &str, target: &str) -> Confidence {
    let e = edge(graph, kind, source, target)
        .unwrap_or_else(|| panic!("no {kind} edge {source} -> {target}:\n{}", render(graph)));
    assert_eq!(e.resolution, Resolution::Resolved, "{e:?}");
    e.confidence
}

#[test]
fn go_project() {
    let graph = project(&[
        ("go.mod", "module example.com/app\n\ngo 1.22\n"),
        (
            "store/store.go",
            "package store\n\ntype Store struct{}\n\nfunc Open() *Store { return &Store{} }\n\nfunc (s *Store) Find(id int) int { return s.lookup(id) }\n",
        ),
        (
            "store/lookup.go",
            "package store\n\nfunc (s *Store) lookup(id int) int { return clamp(id) }\n\nfunc clamp(id int) int { return id }\n",
        ),
        (
            "cmd/main.go",
            "package main\n\nimport (\n\t\"fmt\"\n\t\"example.com/app/store\"\n\t\"example.com/app/missing\"\n)\n\nfunc main() {\n\ts := store.Open()\n\tfmt.Println(s.Find(1))\n\trun(s)\n}\n",
        ),
        (
            "cmd/run.go",
            "package main\n\nimport \"example.com/app/store\"\n\nfunc run(s *store.Store) {}\n",
        ),
    ]);
    insta::assert_snapshot!(render(&graph));
    // Imports reach every file of the package.
    resolved(&graph, EdgeKind::Imports, "cmd/main.go", "store/store.go");
    resolved(&graph, EdgeKind::Imports, "cmd/main.go", "store/lookup.go");
    let missing = edge(
        &graph,
        EdgeKind::Imports,
        "cmd/main.go",
        "unresolved:example.com/app/missing",
    )
    .unwrap();
    assert_eq!(missing.resolution, Resolution::Unresolved);
    let fmt = edge(&graph, EdgeKind::Imports, "cmd/main.go", "external:fmt").unwrap();
    assert_eq!(fmt.resolution, Resolution::External);
    // `pkg.F()` through the import, `run()` from a sibling file.
    assert_eq!(
        resolved(
            &graph,
            EdgeKind::Calls,
            "cmd/main.go#main",
            "store/store.go#Open"
        ),
        Confidence::High
    );
    assert_eq!(
        resolved(
            &graph,
            EdgeKind::Calls,
            "cmd/main.go#main",
            "cmd/run.go#run"
        ),
        Confidence::High
    );
    // Calls on the receiver find methods in other files of the package.
    resolved(
        &graph,
        EdgeKind::Calls,
        "store/store.go#Store.Find",
        "store/lookup.go#Store.lookup",
    );
    resolved(
        &graph,
        EdgeKind::Calls,
        "store/lookup.go#Store.lookup",
        "store/lookup.go#clamp",
    );
    resolved(
        &graph,
        EdgeKind::References,
        "cmd/run.go#run",
        "store/store.go#Store",
    );
}

#[test]
fn java_project() {
    let graph = project(&[
        (
            "src/com/app/store/Store.java",
            "package com.app.store;\n\npublic class Store {\n    public static Store open() { return new Store(); }\n    public User find(String id) { return Users.load(id); }\n}\n",
        ),
        (
            "src/com/app/store/Users.java",
            "package com.app.store;\n\nclass Users {\n    static User load(String id) { return null; }\n}\n",
        ),
        (
            "src/com/app/store/User.java",
            "package com.app.store;\n\npublic class User {}\n",
        ),
        (
            "src/com/app/util/Strings.java",
            "package com.app.util;\n\npublic final class Strings {\n    public static String upper(String s) { return s; }\n}\n",
        ),
        (
            "src/com/app/auth/AuthService.java",
            "package com.app.auth;\n\nimport java.util.List;\nimport com.app.store.Store;\nimport com.app.store.*;\nimport static com.app.util.Strings.upper;\n\npublic class AuthService extends BaseService {\n    private Store store = Store.open();\n    public User login(String name) {\n        check(upper(name));\n        return store.find(name);\n    }\n    void check(String s) { this.audit(); }\n    void audit() {}\n}\n",
        ),
        (
            "src/com/app/auth/BaseService.java",
            "package com.app.auth;\n\npublic abstract class BaseService {}\n",
        ),
    ]);
    insta::assert_snapshot!(render(&graph));
    resolved(
        &graph,
        EdgeKind::Imports,
        "src/com/app/auth/AuthService.java",
        "src/com/app/store/Store.java",
    );
    resolved(
        &graph,
        EdgeKind::Imports,
        "src/com/app/auth/AuthService.java",
        "src/com/app/util/Strings.java",
    );
    let list = edge(
        &graph,
        EdgeKind::Imports,
        "src/com/app/auth/AuthService.java",
        "external:java.util",
    )
    .unwrap();
    assert_eq!(list.resolution, Resolution::External);
    // Same-package superclass, single-type import, static import, wildcard.
    resolved(
        &graph,
        EdgeKind::Inherits,
        "src/com/app/auth/AuthService.java#com.app.auth.AuthService",
        "src/com/app/auth/BaseService.java#com.app.auth.BaseService",
    );
    assert_eq!(
        resolved(
            &graph,
            EdgeKind::Calls,
            "src/com/app/auth/AuthService.java#com.app.auth.AuthService.store",
            "src/com/app/store/Store.java#com.app.store.Store.open",
        ),
        Confidence::High
    );
    resolved(
        &graph,
        EdgeKind::Calls,
        "src/com/app/auth/AuthService.java#com.app.auth.AuthService.login",
        "src/com/app/util/Strings.java#com.app.util.Strings.upper",
    );
    resolved(
        &graph,
        EdgeKind::References,
        "src/com/app/auth/AuthService.java#com.app.auth.AuthService.login",
        "src/com/app/store/User.java#com.app.store.User",
    );
    // An implicit `this` and an explicit one.
    resolved(
        &graph,
        EdgeKind::Calls,
        "src/com/app/auth/AuthService.java#com.app.auth.AuthService.login",
        "src/com/app/auth/AuthService.java#com.app.auth.AuthService.check",
    );
    resolved(
        &graph,
        EdgeKind::Calls,
        "src/com/app/auth/AuthService.java#com.app.auth.AuthService.check",
        "src/com/app/auth/AuthService.java#com.app.auth.AuthService.audit",
    );
    // A package-private class used from its own package.
    resolved(
        &graph,
        EdgeKind::Calls,
        "src/com/app/store/Store.java#com.app.store.Store.find",
        "src/com/app/store/Users.java#com.app.store.Users.load",
    );
}

#[test]
fn csharp_project() {
    let graph = project(&[
        (
            "Store/Users.cs",
            "namespace App.Store;\n\npublic static class Users\n{\n    public static User Find(string id) => null;\n}\n",
        ),
        (
            "Store/User.cs",
            "namespace App.Store\n{\n    public partial class User { public void Touch() { Save(); } }\n}\n",
        ),
        (
            "Store/User.Save.cs",
            "namespace App.Store\n{\n    public partial class User { void Save() {} }\n}\n",
        ),
        (
            "Auth/AuthService.cs",
            "using System;\nusing App.Store;\nusing Db = App.Store.Users;\n\nnamespace App.Auth\n{\n    public class AuthService : ServiceBase, IAuth\n    {\n        public User Login(string name)\n        {\n            Console.WriteLine(name);\n            Check();\n            var u = Db.Find(name);\n            return App.Store.Users.Find(name);\n        }\n        void Check() {}\n    }\n}\n",
        ),
        (
            "Auth/ServiceBase.cs",
            "namespace App.Auth { public abstract class ServiceBase {} public interface IAuth {} }\n",
        ),
    ]);
    insta::assert_snapshot!(render(&graph));
    resolved(
        &graph,
        EdgeKind::Imports,
        "Auth/AuthService.cs",
        "Store/Users.cs",
    );
    resolved(
        &graph,
        EdgeKind::Imports,
        "Auth/AuthService.cs",
        "Store/User.cs",
    );
    resolved(
        &graph,
        EdgeKind::Inherits,
        "Auth/AuthService.cs#App.Auth.AuthService",
        "Auth/ServiceBase.cs#App.Auth.ServiceBase",
    );
    resolved(
        &graph,
        EdgeKind::Implements,
        "Auth/AuthService.cs#App.Auth.AuthService",
        "Auth/ServiceBase.cs#App.Auth.IAuth",
    );
    resolved(
        &graph,
        EdgeKind::References,
        "Auth/AuthService.cs#App.Auth.AuthService.Login",
        "Store/User.cs#App.Store.User",
    );
    // The alias and the fully qualified name reach the same method.
    resolved(
        &graph,
        EdgeKind::Calls,
        "Auth/AuthService.cs#App.Auth.AuthService.Login",
        "Store/Users.cs#App.Store.Users.Find",
    );
    resolved(
        &graph,
        EdgeKind::Calls,
        "Auth/AuthService.cs#App.Auth.AuthService.Login",
        "Auth/AuthService.cs#App.Auth.AuthService.Check",
    );
    // A partial class sees members declared in its other part.
    resolved(
        &graph,
        EdgeKind::Calls,
        "Store/User.cs#App.Store.User.Touch",
        "Store/User.Save.cs#App.Store.User.Save",
    );
    let console = graph
        .edges
        .iter()
        .find(|e| {
            e.kind == EdgeKind::Calls
                && matches!(&e.target, Target::External(n) if n.contains("Console"))
        })
        .expect("Console is external");
    assert_eq!(console.resolution, Resolution::External);
}

#[test]
fn c_and_cpp_projects() {
    let graph = project(&[
        (
            "include/store.h",
            "#ifndef STORE_H\n#define STORE_H\ntypedef struct { int id; } store_t;\nint store_open(store_t *s);\n#endif\n",
        ),
        (
            "src/store.c",
            "#include \"store.h\"\nint store_open(store_t *s) { return s->id; }\n",
        ),
        (
            "src/main.c",
            "#include <stdio.h>\n#include \"store.h\"\n#include \"missing.h\"\nint main(void) {\n    store_t s;\n    printf(\"%d\", store_open(&s));\n    return 0;\n}\n",
        ),
        (
            "lib/util.hpp",
            "namespace util { int parse(const char* s); }\n",
        ),
        (
            "lib/util.cpp",
            "#include \"util.hpp\"\nnamespace util { int parse(const char* s) { return 0; } }\n",
        ),
        (
            "lib/auth.hpp",
            "#include \"util.hpp\"\nnamespace app { class Service { public: int login(const char* n); void check() {} }; }\n",
        ),
        (
            "lib/auth.cpp",
            "#include \"auth.hpp\"\n#include <vector>\nnamespace app {\nint Service::login(const char* n) {\n    check();\n    this->check();\n    std::vector<int> v;\n    return util::parse(n);\n}\n}\n",
        ),
    ]);
    insta::assert_snapshot!(render(&graph));
    resolved(&graph, EdgeKind::Imports, "src/main.c", "include/store.h");
    resolved(&graph, EdgeKind::Imports, "lib/auth.cpp", "lib/auth.hpp");
    let missing = edge(
        &graph,
        EdgeKind::Imports,
        "src/main.c",
        "unresolved:missing.h",
    )
    .unwrap();
    assert_eq!(missing.resolution, Resolution::Unresolved);
    let stdio = edge(&graph, EdgeKind::Imports, "src/main.c", "external:stdio.h").unwrap();
    assert_eq!(stdio.resolution, Resolution::External);
    // A header's declarations are defined in the source next to it.
    resolved(
        &graph,
        EdgeKind::Calls,
        "src/main.c#main",
        "src/store.c#store_open",
    );
    resolved(
        &graph,
        EdgeKind::References,
        "src/main.c#main",
        "include/store.h#store_t",
    );
    // Out-of-class definitions see members declared in the class.
    resolved(
        &graph,
        EdgeKind::Calls,
        "lib/auth.cpp#app::Service::login",
        "lib/auth.hpp#app::Service::check",
    );
    assert_eq!(
        edge(
            &graph,
            EdgeKind::Calls,
            "lib/auth.cpp#app::Service::login",
            "lib/auth.hpp#app::Service::check"
        )
        .map(|e| e.confidence),
        Some(Confidence::High)
    );
    resolved(
        &graph,
        EdgeKind::Calls,
        "lib/auth.cpp#app::Service::login",
        "lib/util.cpp#util::parse",
    );
    let printf = edge(
        &graph,
        EdgeKind::Calls,
        "src/main.c#main",
        "external:builtin:printf",
    )
    .unwrap();
    assert_eq!(printf.resolution, Resolution::External);
}
