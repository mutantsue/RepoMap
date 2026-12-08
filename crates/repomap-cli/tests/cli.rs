//! CLI contract tests: output shapes, stdout/stderr separation, exit codes.
//!
//! Every test runs with isolated data and configuration directories.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::Value;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

struct Env {
    _dir: tempfile::TempDir,
    data: PathBuf,
    config: PathBuf,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let config = dir.path().join("config");
        Self {
            _dir: dir,
            data,
            config,
        }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("repomap").unwrap();
        cmd.env("REPOMAP_DATA_DIR", &self.data)
            .env("REPOMAP_CONFIG_DIR", &self.config);
        cmd
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self
            .cmd()
            .args(args)
            .args(["--format", "json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).expect("stdout is pure JSON")
    }
}

fn path_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().replace('\\', "/"))
        .collect()
}

#[test]
fn scan_fixture_produces_identical_logical_results() {
    let env = Env::new();
    let json = env.json(&[
        "scan",
        fixture("basic").to_str().unwrap(),
        "--list",
        "--show-skipped",
    ]);

    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["command"], "scan");
    assert_eq!(json["truncated"], false);
    let data = &json["data"];
    assert_eq!(
        path_list(&data["file_list"]),
        vec![
            ".repomapignore",
            "README.md",
            "app/__init__.py",
            "app/api.py",
            "app/service.py",
            "src/auth.rs",
            "src/main.rs",
            "web/index.ts",
            "web/util.ts",
        ]
    );
    assert_eq!(data["files"], 9);
    assert_eq!(data["languages"]["python"], 3);
    assert_eq!(data["languages"]["rust"], 2);
    assert_eq!(data["languages"]["typescript"], 2);
    assert_eq!(data["skipped"]["secret"], 1);
    assert_eq!(data["skipped"]["binary"], 1);

    let skipped: Vec<(String, String)> = data["skipped_list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["path"].as_str().unwrap().replace('\\', "/"),
                s["reason"].as_str().unwrap().into(),
            )
        })
        .collect();
    assert!(skipped.contains(&("keys/server.key".into(), "secret".into())));
    assert!(skipped.contains(&("assets/logo.png".into(), "binary".into())));
}

#[test]
fn scan_writes_nothing() {
    let env = Env::new();
    env.cmd()
        .args(["scan", fixture("basic").to_str().unwrap()])
        .assert()
        .success();
    assert!(!env.data.exists(), "scan must not create index data");
}

#[test]
fn text_output_keeps_diagnostics_off_stdout() {
    let env = Env::new();
    let output = env
        .cmd()
        .args(["scan", fixture("basic").to_str().unwrap(), "-v"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("Files:  9"));
    assert!(
        !stdout.contains("keys/server.key"),
        "skipped paths are diagnostics"
    );
    assert!(
        stderr.contains("info[secret-file] keys/server.key") || stderr.contains("keys\\server.key")
    );
}

#[test]
fn output_option_writes_to_file() {
    let env = Env::new();
    let out = env.data.parent().unwrap().join("scan.json");
    env.cmd()
        .args([
            "scan",
            fixture("basic").to_str().unwrap(),
            "--format",
            "json",
            "--output",
        ])
        .arg(&out)
        .assert()
        .success()
        .stdout("");
    let json: Value = serde_json::from_slice(&std::fs::read(out).unwrap()).unwrap();
    assert_eq!(json["data"]["files"], 9);
}

#[test]
fn info_reports_unindexed_project() {
    let env = Env::new();
    let json = env.json(&["info", fixture("basic").to_str().unwrap()]);
    assert_eq!(json["command"], "info");
    assert_eq!(json["data"]["indexed"], false);
    assert_eq!(json["data"]["snapshots"], 0);
}

#[test]
fn doctor_is_healthy() {
    let env = Env::new();
    let json = env.json(&["doctor"]);
    let checks = json["data"]["checks"].as_array().unwrap();
    assert!(checks.iter().all(|c| c["status"] != "fail"), "{checks:?}");
}

#[test]
fn cache_clear_requires_yes_when_not_interactive() {
    let env = Env::new();
    env.cmd()
        .args(["cache", "clear", fixture("basic").to_str().unwrap()])
        .write_stdin("")
        .assert()
        .code(2);
    let json = env.json(&[
        "cache",
        "clear",
        fixture("basic").to_str().unwrap(),
        "--yes",
    ]);
    assert_eq!(json["data"]["existed"], false);
}

#[test]
fn usage_errors_exit_with_2() {
    let env = Env::new();
    env.cmd().args(["scan", "--no-such-flag"]).assert().code(2);
    env.cmd()
        .args(["info", "/definitely/not/here"])
        .assert()
        .code(2);
    env.cmd().assert().code(2);
}

#[test]
fn invalid_configuration_is_a_usage_error() {
    let env = Env::new();
    let config = env.data.parent().unwrap().join("bad.toml");
    std::fs::write(&config, "[privacy]\nnetwork_access = true\n").unwrap();
    let output = env
        .cmd()
        .args(["scan", fixture("basic").to_str().unwrap(), "--config"])
        .arg(&config)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("network_access"));
}

#[test]
fn index_publishes_snapshots_and_reuses_unchanged_versions() {
    let env = Env::new();
    let root = fixture("basic");
    let root = root.to_str().unwrap();
    let first = env.json(&["index", root]);
    assert_eq!(first["command"], "index");
    let data = &first["data"];
    assert_eq!(data["files"], 9);
    assert_eq!(data["parsed"], 7);
    assert_eq!(data["snapshot"], 1);
    assert!(data["entities"]["added"].as_u64().unwrap() > 9);
    assert!(data["resolution"]["resolved"].as_u64().unwrap() > 0);

    let second = env.json(&["index", root]);
    let data = &second["data"];
    assert_eq!(data["snapshot"], 2);
    assert_eq!(data["parents"], serde_json::json!([1]));
    assert_eq!(data["entities"]["added"], 0);
    assert_eq!(data["edges"]["added"], 0);

    let list = env.json(&["snapshot", "list", root]);
    let snapshots = list["data"]["snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0]["id"], 2);
    assert_eq!(snapshots[0]["parents"], serde_json::json!([1]));
    assert_eq!(snapshots[0]["status"], "complete");

    let info = env.json(&["info", root]);
    assert_eq!(info["data"]["snapshots"], 2);
}

#[test]
fn graph_lifts_symbol_edges_to_files_and_modules() {
    let env = Env::new();
    let root = fixture("basic");
    let root = root.to_str().unwrap();
    env.json(&["index", root]);
    let graph = env.json(&["graph", root]);
    let edges = graph["data"]["edges"].as_array().unwrap();
    let pairs: Vec<(String, String)> = edges
        .iter()
        .map(|e| {
            (
                e["source"].as_str().unwrap().to_owned(),
                e["target"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(
        pairs.contains(&("src/main.rs".into(), "src/auth.rs".into())),
        "{pairs:?}"
    );
    assert!(
        pairs.contains(&("app/api.py".into(), "app/service.py".into())),
        "{pairs:?}"
    );
    assert!(
        pairs.contains(&("web/index.ts".into(), "web/util.ts".into())),
        "{pairs:?}"
    );
    assert_eq!(graph["truncated"], false);

    let focused = env.json(&[
        "graph", root, "--level", "module", "--focus", "web", "--depth", "1",
    ]);
    let nodes: Vec<&str> = focused["data"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert_eq!(nodes, vec!["web"]);

    let symbols = env.json(&[
        "graph",
        root,
        "--level",
        "symbol",
        "--focus",
        "app/api.py",
        "--depth",
        "0",
    ]);
    let nodes = symbols["data"]["nodes"].as_array().unwrap();
    assert!(
        nodes
            .iter()
            .all(|n| n["id"].as_str().unwrap().starts_with("app/api.py")),
        "{nodes:?}"
    );
    let symbol = nodes
        .iter()
        .find(|n| n["kind"] == "symbol")
        .expect("symbol nodes");
    assert!(symbol["id"].as_str().unwrap().contains('#'));
    assert!(symbol["line"].is_u64());
    assert!(symbol["symbol_kind"].is_string());
    let file = nodes.iter().find(|n| n["kind"] == "file").unwrap();
    assert!(file.get("line").is_none(), "file nodes keep the old shape");

    let limited = env
        .cmd()
        .args(["graph", root, "--max-nodes", "2", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(
        limited.status.code(),
        Some(3),
        "truncated results exit with 3"
    );
    let value: Value = serde_json::from_slice(&limited.stdout).unwrap();
    assert_eq!(value["truncated"], true);
    assert_eq!(value["data"]["nodes"].as_array().unwrap().len(), 2);
}

#[test]
fn graph_and_snapshots_require_an_index() {
    let env = Env::new();
    let root = fixture("basic");
    for args in [vec!["graph"], vec!["snapshot", "list"]] {
        let output = env.cmd().args(&args).arg(&root).output().unwrap();
        assert_eq!(output.status.code(), Some(5), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("not been indexed"));
    }
}

#[test]
fn index_never_writes_into_the_project() {
    let env = Env::new();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("a.py"),
        "def f():\n    g()\n\ndef g():\n    pass\n",
    )
    .unwrap();
    env.json(&["index", dir.path().to_str().unwrap()]);
    let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(entries.len(), 1);
}

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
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
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn index_records_git_state_and_analyzes_past_commits() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::write(root.join("a.py"), "def a():\n    return 1\n").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "one"]);
    std::fs::write(root.join("b.py"), "def b():\n    return 2\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "two"]);
    let path = root.to_str().unwrap();

    let current = env.json(&["index", path]);
    assert_eq!(current["data"]["kind"], "git_commit");
    assert_eq!(current["data"]["current"], true);

    let past = env.json(&["index", path, "--rev", "HEAD~1"]);
    assert_eq!(past["data"]["kind"], "git_commit");
    assert_eq!(past["data"]["current"], false);
    assert_eq!(past["data"]["files"], 1);

    let list = env.json(&["snapshot", "list", path]);
    let rows = list["data"]["snapshots"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["on_demand"], true);
    assert_eq!(rows[1]["on_demand"], false);

    std::fs::write(root.join("c.py"), "x = 1\n").unwrap();
    let worktree = env.json(&["update", path]);
    assert_eq!(worktree["data"]["kind"], "worktree");
    assert_eq!(worktree["data"]["worktree_changes"], 1);

    env.cmd()
        .args(["index", path, "--rev", "does-not-exist"])
        .assert()
        .code(2);
}

#[test]
fn retention_pinning_and_gc() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let config = src.path().join("retention.toml");
    std::fs::write(
        &config,
        "[history]\nretention_days = 0\nmax_local_snapshots = 2\n",
    )
    .unwrap();
    let path = root.to_str().unwrap();
    let config = config.to_str().unwrap();
    let index = |i: usize| {
        std::fs::write(root.join("a.py"), format!("def a():\n    return {i}\n")).unwrap();
        env.json(&["index", path, "--config", config])
    };
    let first = index(1);
    let first_id = first["data"]["snapshot"].as_i64().unwrap();
    env.cmd()
        .args(["snapshot", "pin", path, &format!("snap:{first_id}")])
        .assert()
        .success();
    index(2);
    index(3);
    let fourth = index(4);
    // snap:2 falls out of the newest two; snap:1 is pinned.
    assert_eq!(fourth["data"]["retention_removed"], serde_json::json!([2]));

    let list = env.json(&["snapshot", "list", path]);
    let ids: Vec<i64> = list["data"]["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [4, 3, 1]);

    // Unpinning is confirmed; without a terminal it needs --yes.
    env.cmd()
        .args(["snapshot", "unpin", path, "1"])
        .assert()
        .code(2);
    env.cmd()
        .args(["snapshot", "unpin", path, "1", "--yes"])
        .assert()
        .success();
    let preview = env.json(&["snapshot", "gc", path, "--config", config, "--dry-run"]);
    assert_eq!(preview["data"]["dry_run"], true);
    assert_eq!(preview["data"]["removed"], serde_json::json!([1]));
    let gc = env.json(&["snapshot", "gc", path, "--config", config]);
    assert_eq!(gc["data"]["removed"], serde_json::json!([1]));
    assert_eq!(gc["data"]["compacted"], true);
    env.cmd()
        .args(["snapshot", "pin", path, "snap:99"])
        .assert()
        .code(2);
    env.cmd()
        .args(["snapshot", "pin", path, "snap:x"])
        .assert()
        .code(2);
}

#[test]
fn diff_and_history_against_head() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::write(root.join("util.py"), "def helper(x):\n    return x\n").unwrap();
    std::fs::write(
        root.join("main.py"),
        "from util import helper\n\n\ndef run():\n    return helper(1)\n",
    )
    .unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "one"]);
    let path = root.to_str().unwrap();
    env.json(&["index", path]);

    std::fs::write(
        root.join("util.py"),
        "def helper(x, y=0):\n    return x + y\n",
    )
    .unwrap();
    let report = env.json(&["diff", path, "--to", "WORKTREE"]);
    let entry = &report["data"]["diffs"][0];
    assert_eq!(entry["from"]["revision"], "HEAD");
    assert_eq!(entry["to"]["kind"], "worktree");
    let symbols = entry["symbols"].as_array().unwrap();
    let helper = symbols
        .iter()
        .find(|s| s["qualified_name"] == "helper")
        .unwrap();
    assert_eq!(helper["change"], "modified");
    assert_eq!(helper["signature_changed"], true);

    let text = env
        .cmd()
        .args(["diff", path, "--from", "HEAD", "--to", "WORKTREE"])
        .output()
        .unwrap();
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("helper"), "{text}");

    let history = env.json(&["history", path, "--symbol", "helper"]);
    assert_eq!(history["data"]["qualified_name"], "helper");
    assert!(history["data"]["entries"].as_array().unwrap().len() >= 2);

    env.cmd()
        .args(["history", path, "--symbol", "missing"])
        .assert()
        .code(2);
}

#[test]
fn impact_and_cycles() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::write(
        root.join("a.py"),
        "from b import fb\n\n\ndef fa():\n    return fb()\n",
    )
    .unwrap();
    std::fs::write(
        root.join("b.py"),
        "from a import fa\n\n\ndef fb():\n    return 1\n",
    )
    .unwrap();
    std::fs::write(
        root.join("c.py"),
        "from a import fa\n\n\ndef fc():\n    return fa()\n",
    )
    .unwrap();
    let path = root.to_str().unwrap();
    env.json(&["index", path]);

    let report = env.json(&["impact", path, "--symbol", "fb"]);
    let direct = report["data"]["direct"].as_array().unwrap();
    assert!(direct.iter().any(|e| e["qualified_name"] == "fa"));
    let indirect = report["data"]["indirect"].as_array().unwrap();
    let fc = indirect
        .iter()
        .find(|e| e["qualified_name"] == "fc")
        .unwrap();
    assert_eq!(fc["depth"], 2);
    assert_eq!(fc["evidence"][0]["kind"], "CALLS");

    // A depth limit that cuts the result exits with 3.
    env.cmd()
        .args(["impact", path, "--symbol", "fb", "--depth", "1"])
        .assert()
        .code(3);
    env.cmd().args(["impact", path]).assert().code(2);
    env.cmd()
        .args(["impact", path, "--file", "missing.py"])
        .assert()
        .code(2);

    let cycles = env.json(&["cycles", path]);
    let groups = cycles["data"]["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["nodes"], serde_json::json!(["a.py", "b.py"]));
    let only_calls = env.json(&["cycles", path, "--kind", "calls"]);
    assert_eq!(only_calls["data"]["groups"].as_array().unwrap().len(), 0);
}

#[test]
fn flow_paths_and_flow_diff() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::write(
        root.join("m.py"),
        "def leaf():\n    return 1\n\n\ndef mid():\n    return leaf()\n\n\ndef top():\n    return mid()\n",
    )
    .unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "one"]);
    let path = root.to_str().unwrap();
    env.json(&["index", path]);

    let flow = env.json(&["flow", path, "--symbol", "top"]);
    let nodes: Vec<&str> = flow["data"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["qualified_name"].as_str().unwrap())
        .collect();
    assert_eq!(nodes, ["top", "mid", "leaf"]);
    let text = env
        .cmd()
        .args(["flow", path, "--symbol", "top"])
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("\n  mid") && text.contains("\n    leaf"),
        "{text}"
    );

    let callers = env.json(&["flow", path, "--symbol", "leaf", "--direction", "callers"]);
    assert_eq!(callers["data"]["direction"], "incoming");

    let paths = env.json(&["flow", path, "--from-symbol", "top", "--to-symbol", "leaf"]);
    assert_eq!(paths["data"]["paths"][0]["length"], 2);
    env.cmd()
        .args(["flow", path, "--symbol", "top", "--depth", "1"])
        .assert()
        .code(3);
    env.cmd().args(["flow", path]).assert().code(2);

    std::fs::write(
        root.join("m.py"),
        "def leaf():\n    return 1\n\n\ndef mid():\n    return 2\n\n\ndef top():\n    return mid()\n",
    )
    .unwrap();
    let diff = env.json(&["flow-diff", path, "--symbol", "top"]);
    assert_eq!(diff["data"]["from"]["revision"], "HEAD");
    assert_eq!(diff["data"]["removed_edges"][0]["target_name"], "leaf");
    assert_eq!(diff["data"]["removed_nodes"][0]["qualified_name"], "leaf");
}

#[test]
fn search_names_and_code() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::write(
        root.join("auth.py"),
        "class AuthService:\n    def login(self):\n        return 'token'\n",
    )
    .unwrap();
    let path = root.to_str().unwrap();
    env.json(&["index", path]);

    let hits = env.json(&["search", path, "--query", "service"]);
    assert_eq!(hits["data"]["results"][0]["qualified_name"], "AuthService");
    assert_eq!(hits["data"]["results"][0]["line"], 1);
    let methods = env.json(&["search", path, "--query", "log", "--kind", "method"]);
    assert_eq!(methods["data"]["total"], 1);
    let code = env.json(&["search", path, "--query", "token", "--code"]);
    assert_eq!(code["data"]["matches"][0]["line"], 3);
    env.cmd()
        .args(["search", path, "--query", "x", "--code", "--kind", "file"])
        .assert()
        .code(2);
}

#[test]
fn context_bundles() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::write(
        root.join("app.py"),
        "def helper():\n    return 1\n\n\ndef main():\n    secret = \"hunter2hunter2\"\n    return helper()\n",
    )
    .unwrap();
    let path = root.to_str().unwrap();
    env.json(&["index", path]);

    let output = env
        .cmd()
        .args(["context", path, "--symbol", "main", "--include-flow"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let markdown = String::from_utf8(output.stdout).unwrap();
    assert!(markdown.starts_with("# Context: main"), "{markdown}");
    assert!(markdown.contains("```mermaid"));
    assert!(!markdown.contains("hunter2hunter2"));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("secrets-redacted"), "{stderr}");

    let json = env.json(&[
        "context",
        path,
        "--symbol",
        "main",
        "--preview",
        "--budget",
        "500",
    ]);
    assert_eq!(json["data"]["preview"], true);
    assert_eq!(json["data"]["max_tokens"], 500);
    assert!(json["data"]["sections"][1].get("content").is_none());

    let mermaid = env
        .cmd()
        .args(["context", path, "--symbol", "main", "--style", "mermaid"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8(mermaid.stdout)
            .unwrap()
            .starts_with("flowchart LR")
    );
    env.cmd().args(["context", path]).assert().code(2);
}

#[test]
fn watch_streams_json_lines_and_stops_on_timeout() {
    let env = Env::new();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("app.py"), "def run():\n    return 1\n").unwrap();
    let output = env
        .cmd()
        .args(["watch", project.path().to_str().unwrap()])
        .args(["--format", "json", "--timeout", "3"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON envelope per line"))
        .collect();
    assert!(events.iter().all(|e| e["command"] == "watch"));
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| e["data"]["event"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.first(), Some(&"started"));
    assert!(kinds.contains(&"updated"), "{kinds:?}");
    let updated = events
        .iter()
        .find(|e| e["data"]["event"] == "updated")
        .unwrap();
    assert_eq!(updated["data"]["report"]["files"], 1);
}

#[test]
fn shallow_clones_end_history_at_the_boundary() {
    let env = Env::new();
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q"]);
    for i in 0..3 {
        std::fs::write(
            origin.join("a.py"),
            format!("def f():\n    return {i}\n\n\ndef g():\n    return f()\n"),
        )
        .unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-q", "-m", &format!("change {i}")]);
    }
    // `--no-local` makes Git honor `--depth` for a clone from a path.
    git(
        dir.path(),
        &[
            "clone",
            "-q",
            "--no-local",
            "--depth",
            "1",
            "origin",
            "shallow",
        ],
    );
    let path = dir.path().join("shallow");
    let path = path.to_str().unwrap();
    env.json(&["index", path]);

    let data = &env.json(&["metrics", path])["data"];
    assert_eq!(data["history"]["truncated"], true);
    assert_eq!(data["history"]["commits"], 0);
    assert!(
        data["history_note"]
            .as_str()
            .unwrap()
            .contains("shallow clone"),
        "{data}"
    );
    env.cmd()
        .args(["export", path, "--to", "csv", "--what", "functions"])
        .assert()
        .success();
    env.json(&["diff", path, "--from", "HEAD", "--to", "WORKTREE"]);
}

#[test]
fn metrics_reports_complexity_without_git() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::write(
        root.join("a.py"),
        "def fa(x):\n    if x:\n        return 1\n    return 2\n\n\ndef fb():\n    return fa(1)\n",
    )
    .unwrap();
    let path = root.to_str().unwrap();
    env.json(&["index", path]);

    let report = env.json(&["metrics", path, "--limit", "1"]);
    let data = &report["data"];
    assert_eq!(data["summary"]["functions"], 2);
    let functions = data["functions"].as_array().unwrap();
    assert_eq!(functions.len(), 1);
    assert_eq!(functions[0]["qualified_name"], "fa");
    assert_eq!(functions[0]["complexity"], 2);
    assert_eq!(functions[0]["fan_in"], 1);
    assert!(data["history"].is_null());
    assert!(data["history_note"].as_str().unwrap().contains("Git"));

    let output = env.cmd().args(["metrics", path]).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Most complex functions"), "{text}");
    assert!(
        text.contains("Hotspots: not inside a Git work tree"),
        "{text}"
    );
}

#[test]
fn export_writes_documents_and_open_plans_editor_commands() {
    let env = Env::new();
    let src = tempfile::tempdir().unwrap();
    let root = src.path();
    std::fs::create_dir_all(root.join("app")).unwrap();
    std::fs::write(
        root.join("app/a.py"),
        "from app.b import fb\n\n\ndef fa(x):\n    if x:\n        return fb()\n    return 0\n",
    )
    .unwrap();
    std::fs::write(root.join("app/b.py"), "def fb():\n    return 1\n").unwrap();
    let path = root.to_str().unwrap();
    env.json(&["index", path]);

    // Text output is the document itself, ready to redirect.
    let output = env
        .cmd()
        .args(["export", path, "--to", "mermaid"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("flowchart TD\n"), "{text}");
    assert!(text.contains("[\"app/a.py\"]"));

    let target = root.join("functions.csv");
    let output = env
        .cmd()
        .args([
            "export",
            path,
            "--what",
            "functions",
            "--to",
            "csv",
            "--output",
        ])
        .arg(&target)
        .output()
        .unwrap();
    assert!(output.status.success());
    let csv = std::fs::read_to_string(&target).unwrap();
    assert!(csv.starts_with("path,line,function,"));
    assert!(csv.contains("app/a.py,4,fa,function,4,2,1,0,1,"), "{csv}");

    let report = env.json(&["export", path, "--to", "graphml", "--level", "module"]);
    assert_eq!(report["data"]["format"], "graphml");
    assert!(
        report["data"]["content"]
            .as_str()
            .unwrap()
            .contains("<graphml")
    );

    // Tables cannot be written as diagrams.
    let output = env
        .cmd()
        .args(["export", path, "--what", "files", "--to", "dot"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");

    let report = env.json(&[
        "open",
        path,
        "--symbol",
        "fa",
        "--editor",
        "code",
        "--dry-run",
    ]);
    let launch = &report["data"]["launch"];
    assert_eq!(launch["program"], "code");
    assert_eq!(launch["args"][0], "--goto");
    assert!(launch["args"][1].as_str().unwrap().ends_with("a.py:4:1"));
    assert_eq!(report["data"]["started"], false);
    assert_eq!(report["data"]["path"], "app/a.py");

    let output = env
        .cmd()
        .args(["open", path, "--file", "../outside.txt", "--dry-run"])
        .output()
        .unwrap();
    assert!(!output.status.success());
}
