//! Crash recovery: killing `repomap index` at any moment must leave the
//! previous snapshot intact and every command usable.
//!
//! A synthetic project large enough to take a few seconds to index is
//! indexed once. Then, for a series of increasing delays, a fresh full
//! index is started and killed (SIGKILL on Unix, `TerminateProcess` on
//! Windows), so the kills land in scanning, parsing, resolving, and the
//! final write. After every kill the current snapshot must still be
//! complete and searchable, and `update` must succeed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::{Command as Process, Stdio};
use std::thread;
use std::time::Duration;

use assert_cmd::Command;
use repomap_bench::{Spec, Synthetic};
use serde_json::Value;

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn configure<C: CommandEnv>(&self, cmd: &mut C) {
        cmd.set("REPOMAP_DATA_DIR", self.dir.path().join("data"));
        cmd.set("REPOMAP_CONFIG_DIR", self.dir.path().join("config"));
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut cmd = Command::cargo_bin("repomap").unwrap();
        self.configure(&mut cmd);
        let output = cmd.args(args).args(["--format", "json"]).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

trait CommandEnv {
    fn set(&mut self, key: &str, value: std::path::PathBuf);
}

impl CommandEnv for Command {
    fn set(&mut self, key: &str, value: std::path::PathBuf) {
        self.env(key, value);
    }
}

impl CommandEnv for Process {
    fn set(&mut self, key: &str, value: std::path::PathBuf) {
        self.env(key, value);
    }
}

fn snapshot_ids(list: &Value) -> Vec<i64> {
    list["data"]["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_i64().unwrap())
        .collect()
}

#[test]
fn killing_index_at_any_point_keeps_the_previous_snapshot() {
    let env = Env {
        dir: tempfile::tempdir().unwrap(),
    };
    let mut project = Synthetic::generate(
        env.dir.path().join("project"),
        &Spec {
            files: 1_200,
            seed: 11,
        },
    )
    .unwrap();
    let root = project.root().canonicalize().unwrap();
    let p = root.to_str().unwrap().to_owned();
    env.json(&["index", &p]);

    let mut interrupted = 0;
    for delay_ms in [0, 10, 40, 100, 200, 350, 600, 900, 1_400, 2_000] {
        let before = snapshot_ids(&env.json(&["snapshot", "list", &p]));
        for _ in 0..3 {
            project.edit_body().unwrap();
        }

        let mut cmd = Process::new(assert_cmd::cargo::cargo_bin!("repomap"));
        env.configure(&mut cmd);
        let mut child = cmd
            .args(["index", &p, "--quiet"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(delay_ms));
        if child.try_wait().unwrap().is_none() {
            interrupted += 1;
        }
        let _ = child.kill();
        child.wait().unwrap();

        // Complete snapshots only grow: the killed run either published
        // one or none, and never damaged an older one.
        let after = snapshot_ids(&env.json(&["snapshot", "list", &p]));
        assert!(
            after.len() == before.len() || after.len() == before.len() + 1,
            "delay {delay_ms} ms: {before:?} -> {after:?}"
        );
        assert!(before.iter().all(|id| after.contains(id)));

        let info = env.json(&["info", &p]);
        assert_eq!(info["data"]["indexed"], true, "delay {delay_ms} ms");
        let found = env.json(&["search", &p, "--query", "Service3"]);
        assert!(
            found["data"]["total"].as_u64().unwrap() >= 1,
            "delay {delay_ms} ms: search lost results"
        );
        let update = env.json(&["update", &p]);
        assert!(update["data"]["snapshot"].as_i64().is_some());
    }
    assert!(
        interrupted >= 3,
        "only {interrupted} kills landed while indexing was running"
    );

    // Interrupted runs are recorded, never left looking current.
    let all = env.json(&["snapshot", "list", &p, "--all"]);
    for snapshot in all["data"]["snapshots"].as_array().unwrap() {
        let status = snapshot["status"].as_str().unwrap();
        assert!(
            ["complete", "staging", "failed", "cancelled"].contains(&status),
            "{snapshot}"
        );
    }
    let report = env.json(&["index", &p]);
    assert!(report["data"]["files"].as_u64().unwrap() >= 1_200);
}
