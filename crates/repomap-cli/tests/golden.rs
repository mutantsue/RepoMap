//! AT-13: the same fixture gives the same logical results on every
//! platform.
//!
//! The fixture is indexed through the binary and its graph, functions,
//! and search results are rendered without ids, timestamps, hashes, byte
//! offsets, or absolute paths. The rendering must equal the committed
//! golden file byte for byte, and CI runs this test on Linux, macOS, and
//! Windows.
//!
//! After an intended change, regenerate the file with
//! `REPOMAP_BLESS=1 cargo test -p repomap-cli --test golden` and review
//! the diff.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write as _;
use std::path::Path;

use assert_cmd::Command;
use serde_json::Value;

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("repomap").unwrap();
        cmd.env("REPOMAP_DATA_DIR", self.dir.path().join("data"))
            .env("REPOMAP_CONFIG_DIR", self.dir.path().join("config"));
        cmd
    }

    fn stdout(&self, args: &[&str]) -> String {
        let output = self.cmd().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut all = args.to_vec();
        all.extend(["--format", "json"]);
        serde_json::from_str(&self.stdout(&all)).unwrap()
    }
}

fn kinds(edge: &Value) -> String {
    edge["kinds"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, n)| format!("{k}={n}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn render_graph(out: &mut String, graph: &Value) {
    let data = &graph["data"];
    let _ = writeln!(out, "## graph --level {}", data["level"].as_str().unwrap());
    for node in data["nodes"].as_array().unwrap() {
        let _ = writeln!(
            out,
            "node {} {} files={} symbols={}",
            node["id"].as_str().unwrap(),
            node["kind"].as_str().unwrap(),
            node["files"],
            node["symbols"]
        );
    }
    for edge in data["edges"].as_array().unwrap() {
        let _ = writeln!(
            out,
            "edge {} -> {} {} candidates={}",
            edge["source"].as_str().unwrap(),
            edge["target"].as_str().unwrap(),
            kinds(edge),
            edge["candidates"]
        );
    }
    let _ = writeln!(
        out,
        "unresolved={} external={}\n",
        data["unresolved"], data["external"]
    );
}

#[test]
fn fixture_results_match_the_golden_file() {
    let env = Env {
        dir: tempfile::tempdir().unwrap(),
    };
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest.join("../../tests/fixtures/basic");
    let p = fixture.to_str().unwrap();

    let index = env.json(&["index", p]);
    let mut out = String::from("# Normalized logical results for tests/fixtures/basic (AT-13)\n\n");
    let data = &index["data"];
    let r = &data["resolution"];
    let _ = writeln!(
        out,
        "## index\nfiles={} parsed={} entities={} relationships={}\nresolved={} candidates={} unresolved={} external={}\n",
        data["files"],
        data["parsed"],
        data["entities"]["added"],
        data["edges"]["added"],
        r["resolved"],
        r["candidates"],
        r["unresolved"],
        r["external"]
    );
    for level in ["symbol", "file", "module"] {
        render_graph(&mut out, &env.json(&["graph", p, "--level", level]));
    }

    out.push_str("## export --what functions\n");
    // CSV follows RFC 4180 (CRLF records) on every platform; the golden
    // file itself stays LF.
    let csv = env.stdout(&["export", p, "--to", "csv", "--what", "functions"]);
    let records: Vec<&str> = csv.trim_end_matches('\n').split('\n').collect();
    assert!(
        records.iter().all(|r| r.ends_with('\r')),
        "CSV records end in CRLF"
    );
    out.push_str(&csv.replace("\r\n", "\n"));

    for query in ["login", "format"] {
        let found = env.json(&["search", p, "--query", query]);
        let _ = writeln!(out, "\n## search {query}");
        for hit in found["data"]["results"].as_array().unwrap() {
            let _ = writeln!(
                out,
                "{} {} {}:{}",
                hit["kind"].as_str().unwrap(),
                hit["qualified_name"].as_str().unwrap(),
                hit["path"].as_str().unwrap(),
                hit["line"]
            );
        }
    }

    // Path separators are normalized by the CLI itself; only the trailing
    // newline is settled here.
    let out = format!("{}\n", out.trim_end());
    let golden = manifest.join("../../tests/golden/basic.txt");
    if std::env::var_os("REPOMAP_BLESS").is_some() {
        std::fs::create_dir_all(golden.parent().unwrap()).unwrap();
        std::fs::write(&golden, &out).unwrap();
    }
    let expected = std::fs::read_to_string(&golden).expect("golden file exists");
    if out != expected {
        let first = out
            .lines()
            .zip(expected.lines())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| out.lines().count().min(expected.lines().count()));
        panic!(
            "logical results differ from tests/golden/basic.txt at line {}\n--- actual ---\n{out}",
            first + 1
        );
    }
}
