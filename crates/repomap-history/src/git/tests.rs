#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str], time: u32) {
    let date = format!("{} +0000", 1_700_000_000 + time);
    let status = Command::new("git")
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
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn write(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"], 0);
    write(dir.path(), "app/src/a.py", "def a():\n    return 1\n");
    write(dir.path(), "app/src/b.py", "def b():\n    return 2\n");
    write(dir.path(), "README.md", "outside the project\n");
    git(dir.path(), &["add", "-A"], 0);
    git(dir.path(), &["commit", "-q", "-m", "first"], 1);
    dir
}

#[test]
fn plain_directories_are_not_repositories() {
    let dir = tempfile::tempdir().unwrap();
    assert!(GitRepo::discover(dir.path()).unwrap().is_none());
}

#[test]
fn head_files_and_prefix() {
    let dir = repo();
    let repo = GitRepo::discover(&dir.path().join("app")).unwrap().unwrap();
    let head = repo.head().unwrap().unwrap();
    assert_eq!(head.summary, "first");
    assert!(head.parents.is_empty());
    let files: Vec<PathBuf> = repo
        .files(&head.oid)
        .unwrap()
        .into_iter()
        .map(|f| f.0)
        .collect();
    assert_eq!(files, [to_path("src/a.py"), to_path("src/b.py")]);
    let (_, id) = repo.files(&head.oid).unwrap()[0];
    assert_eq!(repo.blob(id).unwrap(), b"def a():\n    return 1\n");
    assert_eq!(
        repo.blob_at(&head.oid, &to_path("src/b.py"))
            .unwrap()
            .unwrap(),
        b"def b():\n    return 2\n"
    );
    assert_eq!(
        repo.blob_at(&head.oid, &to_path("src/none.py")).unwrap(),
        None
    );
}

#[test]
fn unborn_head() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"], 0);
    let repo = GitRepo::discover(dir.path()).unwrap().unwrap();
    assert_eq!(repo.head().unwrap(), None);
}

#[test]
fn merges_keep_both_parents_and_log_walks_the_graph() {
    let dir = repo();
    let root = dir.path();
    git(root, &["checkout", "-q", "-b", "side"], 2);
    write(root, "app/src/c.py", "def c():\n    return 3\n");
    git(root, &["add", "-A"], 2);
    git(root, &["commit", "-q", "-m", "side"], 3);
    git(root, &["checkout", "-q", "main"], 4);
    write(root, "app/src/d.py", "def d():\n    return 4\n");
    git(root, &["add", "-A"], 4);
    git(root, &["commit", "-q", "-m", "main"], 5);
    git(root, &["merge", "-q", "--no-ff", "-m", "merge", "side"], 6);

    let repo = GitRepo::discover(root).unwrap().unwrap();
    let head = repo.head().unwrap().unwrap();
    assert_eq!(head.summary, "merge");
    assert_eq!(head.parents.len(), 2);
    let main = repo.commit("HEAD^1").unwrap();
    let side = repo.commit("side").unwrap();
    assert_eq!(head.parents, [main.oid.clone(), side.oid.clone()]);
    let log: Vec<String> = repo
        .log("HEAD", 10)
        .unwrap()
        .into_iter()
        .map(|c| c.summary)
        .collect();
    assert_eq!(log, ["merge", "main", "side", "first"]);
    assert!(repo.commit("no-such-branch").is_err());
}

#[test]
fn status_reports_staged_unstaged_untracked_and_deleted() {
    let dir = repo();
    let root = dir.path();
    write(root, "app/src/a.py", "def a():\n    return 10\n");
    write(root, "app/src/new.py", "x = 1\n");
    write(root, "app/src/staged.py", "y = 2\n");
    git(root, &["add", "app/src/staged.py"], 2);
    fs::remove_file(root.join("app/src/b.py")).unwrap();
    write(root, "README.md", "changed outside the project\n");

    let repo = GitRepo::discover(&root.join("app")).unwrap().unwrap();
    let status = repo.status().unwrap();
    assert_eq!(
        status,
        [
            (to_path("src/a.py"), WorktreeState::Unstaged),
            (to_path("src/b.py"), WorktreeState::Deleted),
            (to_path("src/new.py"), WorktreeState::Untracked),
            (to_path("src/staged.py"), WorktreeState::Staged),
        ]
    );
}

#[test]
fn clean_tree_has_empty_status() {
    let dir = repo();
    let repo = GitRepo::discover(dir.path()).unwrap().unwrap();
    assert!(repo.status().unwrap().is_empty());
}

#[test]
fn renames_include_edited_files() {
    let dir = repo();
    let root = dir.path();
    let body: String = (0..40)
        .map(|i| format!("def f{i}():\n    return {i}\n"))
        .collect();
    write(root, "app/src/big.py", &body);
    git(root, &["add", "-A"], 2);
    git(root, &["commit", "-q", "-m", "big"], 3);
    let before = GitRepo::discover(root)
        .unwrap()
        .unwrap()
        .head()
        .unwrap()
        .unwrap();
    fs::create_dir_all(root.join("app/lib")).unwrap();
    git(root, &["mv", "app/src/big.py", "app/lib/big.py"], 4);
    write(
        root,
        "app/lib/big.py",
        &format!("{body}def extra():\n    return 0\n"),
    );
    git(root, &["mv", "app/src/a.py", "app/src/aa.py"], 4);
    git(root, &["add", "-A"], 4);
    git(root, &["commit", "-q", "-m", "move"], 5);

    let repo = GitRepo::discover(&root.join("app")).unwrap().unwrap();
    let after = repo.head().unwrap().unwrap();
    let hints = repo.renames(&before.oid, &after.oid).unwrap();
    assert_eq!(hints.len(), 2, "{hints:?}");
    assert_eq!(hints[0].from, to_path("src/a.py"));
    assert_eq!(hints[0].to, to_path("src/aa.py"));
    assert!((hints[0].similarity - 1.0).abs() < f32::EPSILON);
    assert_eq!(hints[1].from, to_path("src/big.py"));
    assert_eq!(hints[1].to, to_path("lib/big.py"));
    assert!(hints[1].similarity > 0.5 && hints[1].similarity < 1.0);
}

#[test]
fn changed_files_compare_with_the_first_parent() {
    let dir = repo();
    let root = dir.path();
    let repo = GitRepo::discover(&root.join("app")).unwrap().unwrap();
    let first = repo.head().unwrap().unwrap();
    assert_eq!(
        repo.changed_files(&first.oid).unwrap(),
        [to_path("src/a.py"), to_path("src/b.py")]
    );
    write(root, "app/src/b.py", "def b():\n    return 3\n");
    write(root, "app/src/c.py", "def c():\n    return 4\n");
    write(root, "README.md", "edited outside the project\n");
    git(root, &["add", "-A"], 2);
    git(root, &["commit", "-q", "-m", "second"], 3);
    let second = repo.head().unwrap().unwrap();
    assert_eq!(
        repo.changed_files(&second.oid).unwrap(),
        [to_path("src/b.py"), to_path("src/c.py")]
    );
}
