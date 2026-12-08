//! AT-15 security suite, run through the real binary.
//!
//! * Every command leaves the analyzed sources byte-for-byte and
//!   timestamp-for-timestamp unchanged, and writes nothing into the project.
//! * Followed symbolic links cannot pull files from outside the project
//!   into the index (Unix only, where unprivileged links are available).
//! * Secret files are never indexed or searchable, and secrets inside
//!   indexed source are redacted from AI context bundles.
//!
//! CI also runs this suite with networking disabled, which shows that no
//! command needs the network.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use assert_cmd::Command;
use serde_json::Value;

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("repomap").unwrap();
        cmd.env("REPOMAP_DATA_DIR", self.dir.path().join("data"))
            .env("REPOMAP_CONFIG_DIR", self.dir.path().join("config"))
            .env_remove("VISUAL")
            .env_remove("EDITOR");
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
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Every entry under `root`: files with their bytes and modification time,
/// directories by name only. Directory timestamps are left out because
/// Windows reports them from a lazily updated cache in the parent
/// directory; the entry set still catches anything created or deleted.
fn state(root: &Path) -> BTreeMap<PathBuf, Option<(Vec<u8>, SystemTime)>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if meta.is_dir() {
                stack.push(path);
                out.insert(rel, None);
            } else {
                let modified = fs::metadata(&path).unwrap().modified().unwrap();
                out.insert(rel, Some((fs::read(&path).unwrap(), modified)));
            }
        }
    }
    out
}

fn fixture_copy(env: &Env) -> PathBuf {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/basic");
    let root = env.dir.path().join("project");
    copy_tree(&fixture, &root);
    root
}

#[test]
fn every_command_leaves_sources_untouched() {
    let env = Env::new();
    let root = fixture_copy(&env);
    let p = root.to_str().unwrap();
    let before = state(&root);

    let commands: &[&[&str]] = &[
        &["scan", p, "--list", "--show-skipped"],
        &["info", p],
        &["index", p],
        &["update", p],
        &["graph", p],
        &["graph", p, "--level", "symbol"],
        &["snapshot", "list", p, "--all"],
        &["search", p, "--query", "auth"],
        &["search", p, "--query", "trim", "--code"],
        &["impact", p, "--file", "src/auth.rs"],
        &["cycles", p],
        &[
            "flow",
            p,
            "--symbol",
            "AuthService::login",
            "--direction",
            "callees",
        ],
        &["context", p, "--symbol", "AuthService::login"],
        &["metrics", p],
        &["export", p, "--to", "json"],
        &["export", p, "--to", "mermaid"],
        &["export", p, "--to", "csv", "--what", "functions"],
        &[
            "open",
            p,
            "--file",
            "app/api.py",
            "--line",
            "4",
            "--dry-run",
            "--editor",
            "code",
        ],
        &["snapshot", "gc", p, "--dry-run"],
        &["doctor"],
        &["cache", "clear", p, "--yes"],
    ];
    for args in commands {
        let output = env.cmd().args(*args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(state(&root), before, "{args:?} changed the project");
    }
}

#[test]
fn secret_files_are_never_indexed_or_searchable() {
    let env = Env::new();
    let root = fixture_copy(&env);
    fs::write(root.join(".env"), "API_TOKEN=tok_live_abcdef123456\n").unwrap();
    let p = root.to_str().unwrap();
    env.json(&["index", p]);

    let scan = env.json(&["scan", p, "--list", "--show-skipped"]);
    let skipped: Vec<(String, String)> = scan["data"]["skipped_list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["path"].as_str().unwrap().replace('\\', "/"),
                s["reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(
        skipped.contains(&(".env".into(), "secret".into())),
        "{skipped:?}"
    );
    assert!(skipped.contains(&("keys/server.key".into(), "secret".into())));

    let control = env.json(&["search", p, "--query", "formatName", "--code"]);
    assert!(!control["data"]["matches"].as_array().unwrap().is_empty());
    for query in ["tok_live_abcdef123456", "PRIVATE KEY", "server.key", ".env"] {
        let names = env.json(&["search", p, "--query", query]);
        assert_eq!(names["data"]["total"], 0, "{query} matched a name");
        let code = env.json(&["search", p, "--query", query, "--code"]);
        assert_eq!(
            code["data"]["matches"],
            Value::Array(Vec::new()),
            "{query} matched code"
        );
    }
}

#[test]
fn secrets_inside_source_are_redacted_from_context() {
    let env = Env::new();
    let root = env.dir.path().join("project");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("client.py"),
        "API_KEY = \"sk_live_0123456789abcdef0123\"\n\n\ndef connect():\n    password = \"correct-horse-battery\"\n    return API_KEY\n",
    )
    .unwrap();
    let p = root.to_str().unwrap();
    env.json(&["index", p]);
    let output = env
        .cmd()
        .args(["context", p, "--symbol", "connect"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let bundle = String::from_utf8(output.stdout).unwrap();
    assert!(bundle.contains("def connect"), "{bundle}");
    assert!(!bundle.contains("correct-horse-battery"), "{bundle}");
}

#[cfg(unix)]
#[test]
fn followed_links_cannot_escape_the_project() {
    use std::os::unix::fs::symlink;

    let env = Env::new();
    let outside = env.dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("stolen.py"),
        "def stolen_secret():\n    pass\n",
    )
    .unwrap();
    let root = env.dir.path().join("project");
    fs::create_dir_all(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/inside.py"), "def inside():\n    pass\n").unwrap();
    fs::write(
        root.join("repomap.toml"),
        "[scan]\nfollow_symlinks = true\n",
    )
    .unwrap();
    symlink(&outside, root.join("escape_dir")).unwrap();
    symlink(outside.join("stolen.py"), root.join("pkg/escape.py")).unwrap();
    symlink(root.join("pkg/inside.py"), root.join("pkg/alias.py")).unwrap();
    let p = root.to_str().unwrap();

    env.json(&["index", p]);
    let scan = env.json(&["scan", p, "--list", "--show-skipped"]);
    let reasons: BTreeMap<String, String> = scan["data"]["skipped_list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["path"].as_str().unwrap().to_owned(),
                s["reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(reasons["escape_dir"], "symlink-escape", "{reasons:?}");
    assert_eq!(reasons["pkg/escape.py"], "symlink-escape", "{reasons:?}");

    let found = env.json(&["search", p, "--query", "stolen_secret"]);
    assert_eq!(found["data"]["total"], 0);
    let found = env.json(&["search", p, "--query", "inside"]);
    assert!(found["data"]["total"].as_u64().unwrap() >= 1);

    let refused = env
        .cmd()
        .args([
            "open",
            p,
            "--file",
            "pkg/escape.py",
            "--dry-run",
            "--editor",
            "code",
        ])
        .output()
        .unwrap();
    assert!(
        !refused.status.success(),
        "opening a link that leaves the project"
    );
}
