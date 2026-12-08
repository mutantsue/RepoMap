//! v0.3 acceptance: incremental analysis, lineage, Git and worktree
//! mapping, diff, history, recovery, and retention (AT-01–07, 10–12, 16).
//! AT-10 is covered in `recovery.rs`, retention details in the storage
//! crate; this suite exercises the user-facing queries end to end.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

use repomap_core::{AppDirs, CancellationToken, Config, SnapshotKind};
use repomap_engine::{DiffRequest, Engine, ErrorKind, IndexReport};
use repomap_history::diff::{Change, SourceState};

struct Project {
    src: tempfile::TempDir,
    _data: tempfile::TempDir,
    engine: Engine,
    config: Config,
    stamp: u64,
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
            stamp: 0,
        }
    }

    fn root(&self) -> &Path {
        self.src.path()
    }

    /// Writes a file with an old, distinct modification time so that
    /// unchanged files are recognized by metadata alone.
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

    fn index(&self) -> IndexReport {
        self.engine
            .index(
                self.root(),
                &self.config,
                &CancellationToken::new(),
                &|_| {},
            )
            .unwrap()
    }

    fn update(&self) -> IndexReport {
        self.engine
            .update(
                self.root(),
                &self.config,
                &CancellationToken::new(),
                &|_| {},
            )
            .unwrap()
    }

    fn diff(&self, from: Option<&str>, to: Option<&str>) -> repomap_engine::DiffReport {
        let request = DiffRequest {
            from: from.map(str::to_owned),
            to: to.map(str::to_owned),
            parents: false,
        };
        self.engine
            .diff(
                self.root(),
                &self.config,
                &request,
                &CancellationToken::new(),
            )
            .unwrap()
    }
}

const SERVICE: &str = "def load(path):\n    return open(path).read()\n\n\ndef save(path, text):\n    return len(text)\n";
const API: &str = "from service import load\n\n\ndef handler(path):\n    return load(path)\n";
const OTHER: &str = "def unrelated():\n    return 42\n";

fn base() -> Project {
    let mut p = Project::new();
    p.write("service.py", SERVICE);
    p.write("api.py", API);
    p.write("other.py", OTHER);
    p
}

#[test]
fn at01_body_edit_reparses_only_the_changed_file() {
    let mut p = base();
    p.git(&["init", "-q"]);
    p.git(&["add", "-A"]);
    p.git(&["commit", "-q", "-m", "base"]);
    p.index();
    p.write(
        "service.py",
        &SERVICE.replace("open(path).read()", "open(path).read().strip()"),
    );
    let second = p.update();
    let stats = second.incremental.unwrap();
    assert_eq!(stats.reparsed, 1, "{stats:?}");
    assert_eq!(stats.cached, 2);
    assert_eq!(stats.escalation, None);

    // Default range: HEAD against the analyzed worktree; the old source
    // comes from the commit, so changed lines can be attributed.
    let report = p.diff(None, Some(&format!("snap:{}", second.snapshot)));
    let d = &report.diffs[0].diff;
    let load = d
        .symbols
        .iter()
        .find(|s| s.qualified_name == "load")
        .unwrap();
    assert_eq!(load.change, Change::Modified);
    assert!(load.body_changed && !load.signature_changed);
    assert_eq!(load.changed_lines, [(2, 2)]);
    // Only the new `.strip()` call appears; callers of `load` still
    // resolve to the same symbol.
    assert!(
        d.edges
            .iter()
            .all(|e| e.source == "load" && e.change == Change::Added),
        "{:?}",
        d.edges
    );
    assert!(!d.edges.iter().any(|e| e.source == "handler"));
    let file = d
        .files
        .iter()
        .find(|f| f.path == Path::new("service.py"))
        .unwrap();
    assert_eq!(file.source, SourceState::Compared);
}

#[test]
fn at02_at05_signature_change_and_deleted_declaration() {
    let mut p = base();
    let first = p.index();
    // Remove `load`: the caller's reference becomes unresolved.
    p.write(
        "service.py",
        "def save(path, text):\n    return len(text)\n",
    );
    let second = p.update();
    let d = &p
        .diff(
            Some(&format!("snap:{}", first.snapshot)),
            Some(&format!("snap:{}", second.snapshot)),
        )
        .diffs[0]
        .diff;
    assert!(
        d.symbols
            .iter()
            .any(|s| s.qualified_name == "load" && s.change == Change::Removed)
    );
    assert!(
        d.edges
            .iter()
            .any(|e| e.change == Change::Removed && e.target == "load")
    );
    assert!(
        d.edges
            .iter()
            .any(|e| e.change == Change::Added && e.source == "handler" && e.target != "load")
    );

    // Bring it back with a new signature: the reference resolves again.
    p.write("service.py", "def load(path, mode):\n    return open(path, mode).read()\n\n\ndef save(path, text):\n    return len(text)\n");
    let third = p.update();
    let d = &p
        .diff(
            Some(&format!("snap:{}", first.snapshot)),
            Some(&format!("snap:{}", third.snapshot)),
        )
        .diffs[0]
        .diff;
    let load = d
        .symbols
        .iter()
        .find(|s| s.qualified_name == "load")
        .unwrap();
    assert!(load.signature_changed);
    assert!(
        !d.edges.iter().any(|e| e.source == "handler"),
        "{:?}",
        d.edges
    );
}

#[test]
fn at03_at04_move_keeps_history_and_copy_is_added() {
    let mut p = base();
    p.index();
    fs::create_dir_all(p.root().join("core")).unwrap();
    fs::rename(
        p.root().join("service.py"),
        p.root().join("core/service.py"),
    )
    .unwrap();
    p.write(
        "api.py",
        "from core.service import load\n\n\ndef handler(path):\n    return load(path)\n",
    );
    p.write("copy_of_other.py", OTHER);
    let moved = p.update();
    assert!(
        moved.lineage.get("MOVED").copied().unwrap_or(0) >= 3,
        "{:?}",
        moved.lineage
    );

    let d = &p
        .diff(None, Some(&format!("snap:{}", moved.snapshot)))
        .diffs[0]
        .diff;
    let file = d
        .files
        .iter()
        .find(|f| f.path == Path::new("core/service.py"))
        .unwrap();
    assert_eq!(file.change, Change::Moved);
    assert!(
        d.files
            .iter()
            .any(|f| f.path == Path::new("copy_of_other.py") && f.change == Change::Added)
    );
    assert!(!d.files.iter().any(|f| f.path == Path::new("other.py")));

    let history = p.engine.history(p.root(), "load").unwrap();
    assert_eq!(
        history.paths,
        [
            Path::new("service.py").to_path_buf(),
            Path::new("core/service.py").to_path_buf()
        ]
    );
    let changes: Vec<&str> = history.entries.iter().map(|e| e.change).collect();
    assert_eq!(changes, ["added", "moved"]);

    // An ambiguous name lists candidates and fails as a usage error.
    p.write("dup.py", "def handler():\n    pass\n");
    p.update();
    let err = p.engine.history(p.root(), "handler").unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Usage);
    assert!(err.to_string().contains("id:"), "{err}");
}

#[test]
fn at06_merge_has_a_diff_per_parent() {
    let mut p = base();
    p.git(&["init", "-q"]);
    p.git(&["add", "-A"]);
    p.git(&["commit", "-q", "-m", "base"]);
    p.index();
    p.git(&["checkout", "-q", "-b", "side"]);
    p.write("side.py", "def side():\n    return 1\n");
    p.git(&["add", "-A"]);
    p.git(&["commit", "-q", "-m", "side"]);
    p.index();
    p.git(&["checkout", "-q", "main"]);
    p.write("main.py", "def mainline():\n    return 2\n");
    p.git(&["add", "-A"]);
    p.git(&["commit", "-q", "-m", "main"]);
    p.index();
    p.git(&["merge", "-q", "--no-ff", "-m", "merge", "side"]);
    let merge = p.index();
    assert_eq!(merge.parents.len(), 2);

    let request = DiffRequest {
        from: None,
        to: Some("HEAD".into()),
        parents: true,
    };
    let report = p
        .engine
        .diff(p.root(), &p.config, &request, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.diffs.len(), 2);
    let added = |i: usize| -> Vec<String> {
        report.diffs[i]
            .diff
            .symbols
            .iter()
            .filter(|s| s.change == Change::Added)
            .map(|s| s.qualified_name.clone())
            .collect()
    };
    // Against main the merge adds `side`; against side it adds `mainline`.
    assert_eq!(added(0), ["side"]);
    assert_eq!(added(1), ["mainline"]);
}

#[test]
fn at07_head_versus_worktree_and_on_demand_commits() {
    let mut p = base();
    p.git(&["init", "-q"]);
    p.git(&["add", "-A"]);
    p.git(&["commit", "-q", "-m", "one"]);
    p.write(
        "other.py",
        "def unrelated():\n    return 43\n\n\ndef extra():\n    return 0\n",
    );
    p.git(&["commit", "-q", "-am", "two"]);
    // Nothing indexed yet: both sides are analyzed on demand.
    p.write(
        "api.py",
        &format!("{API}\n\ndef draft():\n    return None\n"),
    );
    let report = p.diff(None, None);
    let entry = &report.diffs[0];
    assert_eq!(entry.from.kind, SnapshotKind::GitCommit);
    assert_eq!(entry.to.kind, SnapshotKind::Worktree);
    let names: Vec<&str> = entry
        .diff
        .symbols
        .iter()
        .map(|s| s.qualified_name.as_str())
        .collect();
    assert_eq!(names, ["draft"]);
    assert_eq!(entry.diff.files[0].source, SourceState::Compared);

    // A commit never analyzed before is read from Git objects.
    let report = p.diff(Some("HEAD~1"), Some("HEAD"));
    let entry = &report.diffs[0];
    assert!(entry.from.analyzed_now);
    let added: Vec<&str> = entry
        .diff
        .symbols
        .iter()
        .filter(|s| s.change == Change::Added)
        .map(|s| s.qualified_name.as_str())
        .collect();
    assert_eq!(added, ["extra"]);
    assert_eq!(entry.diff.files[0].hunks.len(), 1);
}

#[test]
fn at07_at11_history_without_git_and_missing_past_source() {
    let mut p = base();
    let first = p.index();
    p.write("other.py", "def unrelated():\n    return 1\n");
    p.update();
    p.write("other.py", "def unrelated():\n    return 2\n");
    let third = p.update();
    assert_eq!(third.kind, SnapshotKind::Local);

    // Without Git the default base is the target's parent.
    let d = &p
        .diff(None, Some(&format!("snap:{}", third.snapshot)))
        .diffs[0];
    assert_eq!(d.from.snapshot, third.parents[0]);

    // The first version of other.py exists nowhere any more.
    let d = &p
        .diff(
            Some(&format!("snap:{}", first.snapshot)),
            Some(&format!("snap:{}", third.snapshot)),
        )
        .diffs[0]
        .diff;
    assert_eq!(d.files[0].source, SourceState::NotAvailable);
    assert!(d.files[0].hunks.is_empty());
    assert!(
        d.symbols
            .iter()
            .any(|s| s.qualified_name == "unrelated" && s.body_changed)
    );

    let history = p.engine.history(p.root(), "unrelated").unwrap();
    let changes: Vec<&str> = history.entries.iter().map(|e| e.change).collect();
    assert_eq!(changes, ["added", "modified", "modified"]);

    // Git revisions need Git.
    let request = DiffRequest {
        from: Some("HEAD".into()),
        ..DiffRequest::default()
    };
    let err = p
        .engine
        .diff(p.root(), &p.config, &request, &CancellationToken::new())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Usage);
}

#[test]
fn at12_configuration_change_invalidates_safely() {
    let mut p = base();
    p.index();
    p.config.scan.exclude.push("other.py".into());
    let second = p.update();
    let stats = second.incremental.unwrap();
    assert_eq!(stats.deleted, 1);
    assert!(stats.escalation.is_some());
    let d = &p
        .diff(None, Some(&format!("snap:{}", second.snapshot)))
        .diffs[0]
        .diff;
    assert!(
        d.files
            .iter()
            .any(|f| f.path == Path::new("other.py") && f.change == Change::Removed)
    );
}

#[test]
fn at16_pinned_snapshots_survive_retention() {
    let mut p = base();
    let first = p.index();
    p.engine.set_pinned(p.root(), first.snapshot, true).unwrap();
    p.config.history.retention_days = 0;
    p.config.history.max_local_snapshots = 1;
    for i in 0..3 {
        p.write("other.py", &format!("def unrelated():\n    return {i}\n"));
        p.update();
    }
    let ids: Vec<i64> = p
        .engine
        .snapshots(p.root(), false)
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(ids, [4, 1]);
    // The pinned snapshot is still fully queryable.
    let d = &p
        .diff(Some(&format!("snap:{}", first.snapshot)), Some("snap:4"))
        .diffs[0]
        .diff;
    assert_eq!(d.symbol_counts.changed, 1);
}

#[test]
fn commits_list_the_git_dag_with_analyzed_snapshots() {
    let mut p = base();
    assert!(
        p.engine.commits(p.root(), 10).unwrap().is_empty(),
        "no Git yet"
    );
    p.git(&["init", "-q"]);
    assert!(
        p.engine.commits(p.root(), 10).unwrap().is_empty(),
        "no commits yet"
    );
    p.git(&["add", "."]);
    p.git(&["commit", "-q", "-m", "first"]);
    p.write("other.py", "def unrelated():\n    return 43\n");
    p.git(&["commit", "-q", "-am", "second"]);
    p.index();
    let commits = p.engine.commits(p.root(), 10).unwrap();
    let summaries: Vec<_> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, ["second", "first"]);
    assert_eq!(commits[0].parents, [commits[1].oid.clone()]);
    assert!(commits[1].parents.is_empty());
    assert!(commits[0].snapshot.is_some(), "HEAD was analyzed");
    assert!(commits[1].snapshot.is_none(), "older commit not analyzed");
    assert_eq!(p.engine.commits(p.root(), 1).unwrap().len(), 1);
}

#[test]
fn commits_honour_their_own_repomapignore_files() {
    let mut p = base();
    p.write("fixtures/.repomapignore", "internal.py\n");
    p.write("fixtures/internal.py", "def hidden():\n    return 1\n");
    p.write("fixtures/public.py", "def shown():\n    return 2\n");
    p.git(&["init", "-q"]);
    p.git(&["add", "."]);
    p.git(&["commit", "-q", "-m", "first"]);
    // A dirty working tree makes HEAD come from Git objects; only the edited
    // file may differ, never the ignored one.
    p.write("fixtures/public.py", "def shown():\n    return 3\n");
    let report = p.diff(Some("HEAD"), Some("WORKTREE"));
    let entry = &report.diffs[0];
    assert!(entry.from.analyzed_now, "HEAD read from Git objects");
    assert_eq!(entry.to.kind, SnapshotKind::Worktree);
    let paths: Vec<_> = entry.diff.files.iter().map(|f| f.path.as_path()).collect();
    assert_eq!(paths, [Path::new("fixtures/public.py")]);
}
