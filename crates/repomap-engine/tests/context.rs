//! AI context bundles end to end (FR-14).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;

use repomap_core::{AppDirs, CancellationToken, Config};
use repomap_engine::context::{self, SectionKind, Style};
use repomap_engine::{ContextBundle, ContextRequest, Engine, ErrorKind, Target};

const SERVICE: &str = "\
def load(path):
    token = \"ghp_abcdefghijklmnopqrstuvwxyz0123456789\"
    return fetch(path, token)


def fetch(path, token):
    return open(path).read()
";
const API: &str = "from service import load\n\n\ndef handler(path):\n    return load(path)\n";
const TEST: &str = "from api import handler\n\n\ndef test_handler():\n    assert handler('x')\n";

struct Project {
    src: tempfile::TempDir,
    _data: tempfile::TempDir,
    engine: Engine,
}

fn project() -> Project {
    let src = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    for (rel, text) in [
        ("service.py", SERVICE),
        ("api.py", API),
        ("tests/test_api.py", TEST),
    ] {
        let path = src.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
    engine
        .index(
            src.path(),
            &Config::default(),
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap();
    Project {
        src,
        _data: data,
        engine,
    }
}

fn request(target: Target) -> ContextRequest {
    ContextRequest {
        target,
        max_tokens: 4000,
        include_flow: false,
        include_history: false,
        include_tests: true,
        depth: 2,
        preview: false,
    }
}

impl Project {
    fn root(&self) -> &Path {
        self.src.path()
    }

    fn context(&self, request: &ContextRequest) -> ContextBundle {
        self.engine.context(self.root(), request).unwrap()
    }
}

fn section<'a>(
    bundle: &'a ContextBundle,
    kind: SectionKind,
    name: &str,
) -> Option<&'a context::Section> {
    bundle
        .sections
        .iter()
        .find(|s| s.kind == kind && s.entity.as_ref().is_some_and(|e| e.qualified_name == name))
}

#[test]
fn bundle_has_target_neighbours_and_tests_without_secrets() {
    let p = project();
    let bundle = p.context(&request(Target::Symbol("load".into())));
    assert_eq!(bundle.sections[0].kind, SectionKind::Overview);
    let target = section(&bundle, SectionKind::Target, "load").unwrap();
    assert_eq!(target.lines, Some((1, 3)));
    assert_eq!(target.language, Some("python"));
    assert!(target.content.contains("return fetch(path, token)"));
    assert!(section(&bundle, SectionKind::Callee, "fetch").is_some());
    assert!(section(&bundle, SectionKind::Caller, "handler").is_some());
    assert!(section(&bundle, SectionKind::Test, "test_handler").is_some());

    // The secret never leaves, and the bundle says where it was.
    let all: String = bundle.sections.iter().map(|s| s.content.as_str()).collect();
    assert!(!all.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
    assert!(all.contains("[REDACTED:github-token]"));
    assert_eq!(bundle.redactions.len(), 1);
    assert_eq!(
        (
            bundle.redactions[0].path.as_str(),
            bundle.redactions[0].line
        ),
        ("service.py", 2)
    );
    assert!(bundle.used_tokens <= bundle.max_tokens);

    let markdown = context::render(&bundle, Style::Markdown);
    assert!(markdown.starts_with("# Context: load (service.py:1)"));
    assert!(markdown.contains("```python\ndef load(path):"));
    assert!(markdown.contains("## Redacted"));
}

#[test]
fn budget_omits_the_least_relevant_and_preview_matches() {
    let p = project();
    let mut small = request(Target::Symbol("load".into()));
    small.max_tokens = 120;
    let bundle = p.context(&small);
    assert!(bundle.used_tokens <= 120, "{}", bundle.used_tokens);
    assert!(
        section(&bundle, SectionKind::Target, "load").is_some(),
        "the target comes first"
    );
    assert!(!bundle.omitted.is_empty());
    assert!(bundle.omitted.iter().all(|o| o.reason == "budget"));

    small.preview = true;
    let preview = p.context(&small);
    assert!(preview.preview);
    assert!(preview.sections.iter().all(|s| s.content.is_empty()));
    let plan = |b: &ContextBundle| {
        b.sections
            .iter()
            .map(|s| (s.title.clone(), s.tokens))
            .collect::<Vec<_>>()
    };
    assert_eq!(plan(&preview), plan(&bundle));
    assert_eq!(preview.used_tokens, bundle.used_tokens);

    // A target larger than the whole budget is shortened, not dropped.
    let mut tiny = request(Target::File("service.py".into()));
    tiny.preview = true;
    let plan = p.context(&tiny);
    let size = |kind| {
        plan.sections
            .iter()
            .find(|s| s.kind == kind)
            .unwrap()
            .tokens
    };
    let (overview, whole) = (size(SectionKind::Overview), size(SectionKind::Target));
    tiny.preview = false;
    tiny.max_tokens = overview + whole - 10;
    let shortened = p.context(&tiny);
    let target = shortened
        .sections
        .iter()
        .find(|s| s.kind == SectionKind::Target)
        .unwrap();
    assert!(target.truncated);
    assert!(target.content.ends_with("shortened to fit the budget"));
    assert!(shortened.used_tokens <= tiny.max_tokens);
}

#[test]
fn flow_diagram_history_and_file_targets() {
    let p = project();
    let mut full = request(Target::Symbol("handler".into()));
    full.include_flow = true;
    full.include_history = true;
    let bundle = p.context(&full);
    let flow = bundle
        .sections
        .iter()
        .find(|s| s.kind == SectionKind::Flow)
        .unwrap();
    assert!(
        flow.content.contains("handler calls:\n- load\n  - fetch"),
        "{}",
        flow.content
    );
    let diagram = bundle.mermaid.as_deref().unwrap();
    assert!(diagram.starts_with("flowchart LR"));
    assert!(diagram.contains("[\"handler\"]") && diagram.contains("[\"fetch\"]"));
    assert_eq!(context::render(&bundle, Style::Mermaid), diagram);
    assert!(
        bundle
            .sections
            .iter()
            .any(|s| s.kind == SectionKind::History)
    );

    let file = p.context(&request(Target::File("api.py".into())));
    assert_eq!(file.target.kind, "file");
    let target = file
        .sections
        .iter()
        .find(|s| s.kind == SectionKind::Target)
        .unwrap();
    assert!(target.content.contains("def handler(path):"));

    let missing = p
        .engine
        .context(p.root(), &request(Target::Symbol("nope".into())));
    assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
}

#[test]
fn changed_sources_are_never_shown_as_the_snapshot() {
    let p = project();
    fs::write(
        p.root().join("api.py"),
        "def handler(path):\n    return 'edited'\n",
    )
    .unwrap();
    let bundle = p.context(&request(Target::Symbol("load".into())));
    assert!(section(&bundle, SectionKind::Caller, "handler").is_none());
    assert!(
        bundle
            .omitted
            .iter()
            .any(|o| o.title.starts_with("handler") && o.reason == "changed-since-snapshot"),
        "{:?}",
        bundle.omitted
    );
}
