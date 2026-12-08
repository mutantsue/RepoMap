//! Code health metrics, change frequency, hotspots, and comparisons.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use repomap_core::{AppDirs, CancellationToken, Config};
use repomap_engine::metrics::Flag;
use repomap_engine::{Engine, MetricsReport, MetricsRequest};

struct Project {
    src: tempfile::TempDir,
    _data: tempfile::TempDir,
    engine: Engine,
    config: Config,
}

impl Project {
    fn new() -> Self {
        let src = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
        Self {
            src,
            _data: data,
            engine,
            config: Config::default(),
        }
    }

    fn root(&self) -> &Path {
        self.src.path()
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.root().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(self.root())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn index(&self) {
        self.engine
            .index(
                self.root(),
                &self.config,
                &CancellationToken::new(),
                &|_| {},
            )
            .unwrap();
    }

    fn metrics(&self, request: &MetricsRequest) -> MetricsReport {
        self.engine
            .metrics(
                self.root(),
                &self.config,
                request,
                &CancellationToken::new(),
            )
            .unwrap()
    }
}

const CORE_V1: &str = "\
def helper(x):
    return x + 1


def big(items, flag):
    total = 0
    for item in items:
        if item and flag:
            total += helper(item)
    return helper(total)
";

const CORE_V2: &str = "\
def helper(x):
    return x + 1


def big(items, flag):
    total = 0
    for item in items:
        if item and flag:
            if item > 10:
                while total < item:
                    total += helper(item)
            elif item < 0:
                total -= 1
    return helper(total)
";

const USER: &str = "\
from core import helper


def use(v):
    return helper(v)
";

fn function<'a>(
    report: &'a MetricsReport,
    name: &str,
) -> &'a repomap_engine::metrics::FunctionMetrics {
    report
        .functions
        .iter()
        .find(|f| f.qualified_name == name)
        .unwrap_or_else(|| panic!("no {name} in {:?}", report.functions))
}

#[test]
fn functions_files_and_hotspots() {
    let mut p = Project::new();
    p.git(&["init", "-q"]);
    p.write("core.py", CORE_V1);
    p.write("lib/user.py", USER);
    p.commit("first");
    p.write("core.py", CORE_V2);
    p.commit("grow big");
    p.write(
        "core.py",
        &format!("{CORE_V2}\n\ndef small():\n    return 0\n"),
    );
    p.commit("add small");
    p.config.metrics.deep_nesting = 4;
    p.config.metrics.complex_function = 6;
    p.index();

    let report = p.metrics(&MetricsRequest::default());
    // 1 + for + if + and + if + while + elif
    let big = function(&report, "big");
    assert_eq!((big.complexity, big.nesting), (7, 4));
    assert_eq!(big.flags, [Flag::Complex, Flag::DeeplyNested]);
    assert_eq!(big.fan_out, 1);
    assert_eq!(report.functions[0].qualified_name, "big");
    let helper = function(&report, "helper");
    assert_eq!(
        (helper.complexity, helper.fan_in, helper.fan_out),
        (1, 2, 0)
    );
    assert_eq!(report.summary.functions, 4);
    assert_eq!(report.summary.max_complexity, 7);
    assert_eq!(report.summary.complex_functions, 1);

    let core = report.files.iter().find(|f| f.path == "core.py").unwrap();
    assert_eq!(
        (core.functions, core.complexity, core.max_complexity),
        (3, 9, 7)
    );
    assert_eq!((core.fan_in, core.fan_out), (1, 0));
    let user = report
        .files
        .iter()
        .find(|f| f.path == "lib/user.py")
        .unwrap();
    assert_eq!((user.fan_in, user.fan_out), (0, 1));

    let history = report.history.as_ref().unwrap();
    assert_eq!(
        (history.commits, history.merges, history.truncated),
        (3, 0, false)
    );
    assert_eq!(report.hotspots[0].path, "core.py");
    assert_eq!(report.hotspots[0].changes, 3);
    assert!((report.hotspots[0].hotspot - 27.0).abs() < f64::EPSILON);
    assert_eq!(report.hotspots[1].path, "lib/user.py");
    assert_eq!(report.hotspots[1].changes, 1);

    let limited = p.metrics(&MetricsRequest {
        history_commits: Some(1),
        scope: Some(PathBuf::from("lib")),
        ..MetricsRequest::default()
    });
    assert_eq!(limited.scope.as_deref(), Some("lib"));
    assert_eq!(limited.summary.files, 1);
    assert_eq!(limited.functions.len(), 1);
    assert!(limited.history.as_ref().unwrap().truncated);
    assert!(limited.hotspots.is_empty(), "{:?}", limited.hotspots);
}

#[test]
fn comparison_with_an_older_commit() {
    let mut p = Project::new();
    p.git(&["init", "-q"]);
    p.write("core.py", CORE_V1);
    p.write("lib/user.py", USER);
    p.commit("first");
    p.write(
        "core.py",
        &format!("{CORE_V2}\n\ndef small():\n    return 0\n"),
    );
    p.commit("second");
    p.config.metrics.history_commits = 0;
    p.index();

    let report = p.metrics(&MetricsRequest {
        compare: Some("HEAD~1".to_owned()),
        ..MetricsRequest::default()
    });
    assert!(report.history.is_none());
    assert!(report.history_note.is_some());
    let comparison = report.comparison.as_ref().unwrap();
    assert!(comparison.base.git_commit.is_some());
    assert_eq!(comparison.summary.functions, 3);
    assert_eq!(comparison.changed, 2, "{:?}", comparison.functions);
    let first = &comparison.functions[0];
    assert_eq!(first.qualified_name, "big");
    assert_eq!((first.before, first.after), (Some(4), Some(7)));
    assert_eq!(first.complexity_change(), 3);
    let small = &comparison.functions[1];
    assert_eq!(
        (small.qualified_name.as_str(), small.before),
        ("small", None)
    );
}

#[test]
fn projects_outside_git_have_no_change_frequency() {
    let p = Project::new();
    p.write("core.py", CORE_V1);
    p.index();
    let report = p.metrics(&MetricsRequest::default());
    assert!(report.history.is_none());
    assert!(report.history_note.as_ref().unwrap().contains("Git"));
    assert!(report.hotspots.is_empty());
    assert_eq!(function(&report, "big").complexity, 4);
}
