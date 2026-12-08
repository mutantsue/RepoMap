//! Git integration: commit and worktree snapshots, the snapshot DAG across
//! branches and merges (AT-06), uncommitted changes (AT-07), and commits
//! analyzed on demand from Git objects.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::process::Command;

use repomap_core::{AppDirs, CancellationToken, Config, ProjectId, SnapshotKind};
use repomap_engine::{Engine, IndexReport};
use repomap_storage::{ProjectStore, current_snapshot, list_snapshots, load_graph};

fn git(dir: &Path, args: &[&str], time: u32) -> String {
    let date = format!("{} +0000", 1_700_000_000 + time);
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
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A helper with enough lines for Git's similarity-based rename detection.
const UTIL: &str = "def helper():\n    # one\n    # two\n    # three\n    # four\n    # five\n    # six\n    return 1\n";

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

struct Fixture {
    src: tempfile::TempDir,
    _data: tempfile::TempDir,
    engine: Engine,
    config: Config,
    cancel: CancellationToken,
}

impl Fixture {
    fn new() -> Self {
        let src = tempfile::tempdir().unwrap();
        let root = src.path();
        git(root, &["init", "-q"], 0);
        write(
            root,
            "app.py",
            "from util import helper\n\n\ndef main():\n    return helper()\n",
        );
        write(root, "util.py", UTIL);
        git(root, &["add", "-A"], 0);
        git(root, &["commit", "-q", "-m", "first"], 1);
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
        Self {
            src,
            _data: data,
            engine,
            config: Config::default(),
            cancel: CancellationToken::new(),
        }
    }

    fn root(&self) -> &Path {
        self.src.path()
    }

    fn index(&self) -> IndexReport {
        self.engine
            .index(self.root(), &self.config, &self.cancel, &|_| {})
            .unwrap()
    }

    fn commit(&self, rev: &str) -> IndexReport {
        self.engine
            .index_commit(self.root(), rev, &self.config, &self.cancel, &|_| {})
            .unwrap()
    }

    fn conn(&self) -> rusqlite::Connection {
        let info = self.engine.info(self.root()).unwrap();
        let id: ProjectId = info.project_id.unwrap().parse().unwrap();
        ProjectStore::new(self.engine.dirs(), id)
            .open_reader()
            .unwrap()
    }

    fn names(&self, snapshot: i64) -> Vec<String> {
        let graph = load_graph(&self.conn(), repomap_core::SnapshotId::new(snapshot)).unwrap();
        let mut names: Vec<String> = graph
            .entities
            .into_iter()
            .filter(|e| e.kind == repomap_core::EntityKind::Symbol)
            .map(|e| e.qualified_name)
            .collect();
        names.sort();
        names
    }
}

#[test]
fn clean_checkout_is_a_commit_snapshot_and_changes_make_a_worktree_snapshot() {
    let f = Fixture::new();
    let head = git(f.root(), &["rev-parse", "HEAD"], 0);
    let first = f.index();
    assert_eq!(first.kind, SnapshotKind::GitCommit);
    assert_eq!(first.git_commit.as_deref(), Some(head.as_str()));
    assert_eq!(first.worktree_changes, 0);

    // Uncommitted changes: a worktree snapshot on top of HEAD (AT-07).
    write(
        f.root(),
        "util.py",
        "def helper():\n    return 2\n\n\ndef extra():\n    return 3\n",
    );
    write(f.root(), "new.py", "def fresh():\n    return 0\n");
    let second = f.index();
    assert_eq!(second.kind, SnapshotKind::Worktree);
    assert_eq!(second.git_commit.as_deref(), Some(head.as_str()));
    assert_eq!(second.worktree_changes, 2);
    assert_eq!(second.parents, [first.snapshot]);
    let states: Vec<(String, String)> = f
        .conn()
        .prepare(
            "SELECT p.display, w.state FROM worktree_states w JOIN paths p ON p.id = w.path_id
             WHERE w.snapshot_id = ?1 ORDER BY p.display",
        )
        .unwrap()
        .query_map([second.snapshot], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        states,
        [
            ("new.py".into(), "untracked".into()),
            ("util.py".into(), "unstaged".into())
        ]
    );
    // HEAD and WORKTREE stay separately queryable.
    assert_eq!(f.names(first.snapshot), ["helper", "main"]);
    assert_eq!(
        f.names(second.snapshot),
        ["extra", "fresh", "helper", "main"]
    );
}

#[test]
fn branches_and_merges_form_a_snapshot_dag() {
    let f = Fixture::new();
    let root = f.root();
    let base = f.index();

    git(root, &["checkout", "-q", "-b", "side"], 2);
    write(root, "side.py", "def side():\n    return 's'\n");
    git(root, &["add", "-A"], 2);
    git(root, &["commit", "-q", "-m", "side"], 3);
    let side = f.index();
    assert_eq!(side.parents, [base.snapshot]);

    git(root, &["checkout", "-q", "main"], 4);
    let back = f.index();
    // Same commit as `base`: the new snapshot follows the current one.
    assert_eq!(back.git_commit, base.git_commit);
    write(root, "main_only.py", "def mainline():\n    return 'm'\n");
    git(root, &["add", "-A"], 4);
    git(root, &["commit", "-q", "-m", "main"], 5);
    let main = f.index();
    assert_eq!(main.parents, [back.snapshot]);

    git(root, &["merge", "-q", "--no-ff", "-m", "merge", "side"], 6);
    let merge = f.index();
    assert_eq!(merge.kind, SnapshotKind::GitCommit);
    assert_eq!(merge.parents, [main.snapshot, side.snapshot]);

    // Each graph is reconstructed independently (AT-06).
    assert_eq!(f.names(side.snapshot), ["helper", "main", "side"]);
    assert_eq!(f.names(main.snapshot), ["helper", "main", "mainline"]);
    assert_eq!(
        f.names(merge.snapshot),
        ["helper", "main", "mainline", "side"]
    );
}

#[test]
fn past_commits_are_analyzed_from_objects_without_becoming_current() {
    let f = Fixture::new();
    let root = f.root();
    git(root, &["mv", "util.py", "tools.py"], 2);
    write(
        root,
        "app.py",
        "from tools import helper\n\n\ndef main():\n    return helper()\n",
    );
    git(root, &["add", "-A"], 2);
    git(root, &["commit", "-q", "-m", "rename"], 3);
    let current = f.index();

    // Uncommitted junk in the work tree must not leak into a past commit.
    write(root, "scratch.py", "def scratch():\n    pass\n");
    let past = f.commit("HEAD~1");
    assert_eq!(past.kind, SnapshotKind::GitCommit);
    assert!(!past.current);
    assert!(past.parents.is_empty());
    assert_eq!(f.names(past.snapshot), ["helper", "main"]);
    let conn = f.conn();
    assert_eq!(
        current_snapshot(&conn).unwrap().unwrap().get(),
        current.snapshot
    );
    let rows = list_snapshots(&conn, true).unwrap();
    assert!(
        rows.iter()
            .any(|r| r.id.get() == past.snapshot && !r.checkout)
    );

    // The old commit shares identities with the current snapshot.
    let ids = |snapshot: i64| {
        load_graph(&conn, repomap_core::SnapshotId::new(snapshot))
            .unwrap()
            .entities
            .into_iter()
            .filter(|e| e.qualified_name == "helper")
            .map(|e| e.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(past.snapshot), ids(current.snapshot));

    // Checking out the analyzed commit links to its snapshot.
    fs::remove_file(root.join("scratch.py")).unwrap();
    git(root, &["checkout", "-q", "-b", "again", "HEAD~1"], 4);
    let again = f.index();
    assert_eq!(again.kind, SnapshotKind::GitCommit);
    assert_eq!(again.parents, [past.snapshot]);

    // A child commit links to its analyzed parent, and Git's rename
    // detection is lineage evidence for an edited, moved file.
    fs::create_dir_all(root.join("lib")).unwrap();
    git(root, &["mv", "util.py", "lib/util.py"], 5);
    write(
        root,
        "lib/util.py",
        &format!("{UTIL}\n\n# A comment that changes the file.\n"),
    );
    git(root, &["commit", "-q", "-am", "move"], 6);
    let moved = f.index();
    assert_eq!(moved.parents, [again.snapshot]);
    assert_eq!(moved.lineage.get("MOVED"), Some(&2), "{:?}", moved.lineage);
    let evidence: String = f
        .conn()
        .query_row(
            "SELECT evidence FROM lineage_links WHERE to_snapshot_id = ?1 AND relation = 'MOVED'
             ORDER BY id LIMIT 1",
            [moved.snapshot],
            |r| r.get(0),
        )
        .unwrap();
    assert!(evidence.starts_with("git rename"), "{evidence}");
    assert_eq!(ids(moved.snapshot), ids(past.snapshot));

    let err = f
        .engine
        .index_commit(root, "no-such-rev", &f.config, &f.cancel, &|_| {})
        .unwrap_err();
    assert_eq!(err.kind(), repomap_engine::ErrorKind::Usage);
}

#[test]
fn projects_without_git_are_local() {
    let src = tempfile::tempdir().unwrap();
    write(src.path(), "a.py", "def a():\n    pass\n");
    let data = tempfile::tempdir().unwrap();
    let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));
    let report = engine
        .index(
            src.path(),
            &Config::default(),
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap();
    assert_eq!(report.kind, SnapshotKind::Local);
    assert_eq!(report.git_commit, None);
    let err = engine
        .index_commit(
            src.path(),
            "HEAD",
            &Config::default(),
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap_err();
    assert_eq!(err.kind(), repomap_engine::ErrorKind::Usage);
}
