//! Read-only Git access through `gix`, built without network transports.
//!
//! RepoMap never writes to a repository: it reads `HEAD`, the commit graph,
//! the index and working tree status, trees and blobs of past commits, and
//! Git's rename detection between two commits.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gix::bstr::{BStr, ByteSlice};
use repomap_storage::WorktreeState;

/// A Git failure, reported with the operation that failed.
#[derive(Debug, thiserror::Error)]
#[error("git: {0}")]
pub struct GitError(pub String);

fn err(context: &str, e: impl std::fmt::Display) -> GitError {
    GitError(format!("{context}: {e}"))
}

/// Result alias for Git operations.
pub type Result<T> = std::result::Result<T, GitError>;

/// A commit and its place in the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    /// Full object id (hex).
    pub oid: String,
    /// Parent commit ids, first parent first.
    pub parents: Vec<String>,
    /// First line of the message.
    pub summary: String,
    /// Committer time, seconds since the epoch.
    pub time: i64,
    /// The commit sits on the boundary of a shallow clone: its parents are
    /// not in the repository, so, as Git does, it is reported without
    /// parents and history ends here.
    pub shallow: bool,
}

/// A file renamed or moved between two commits, as Git detects it.
#[derive(Debug, Clone, PartialEq)]
pub struct RenameHint {
    /// Path before, relative to the project root.
    pub from: PathBuf,
    /// Path after, relative to the project root.
    pub to: PathBuf,
    /// Content similarity in `0.0..=1.0`; 1.0 for identical content.
    pub similarity: f32,
}

/// A repository that contains a project root.
pub struct GitRepo {
    repo: gix::Repository,
    /// Project root relative to the work tree, with `/` separators; empty
    /// when the project is the whole repository.
    prefix: String,
}

impl std::fmt::Debug for GitRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitRepo")
            .field("git_dir", &self.repo.git_dir())
            .field("prefix", &self.prefix)
            .finish()
    }
}

fn to_path(rel: &str) -> PathBuf {
    rel.split('/').collect()
}

impl GitRepo {
    /// Finds the repository whose work tree contains `root`. Returns `None`
    /// when `root` is not inside a Git work tree (bare repositories are not
    /// projects).
    pub fn discover(root: &Path) -> Result<Option<Self>> {
        let root = dunce(root);
        if !root.ancestors().any(|dir| dir.join(".git").exists()) {
            return Ok(None);
        }
        let repo = gix::discover(&root).map_err(|e| err("open repository", e))?;
        let Some(workdir) = repo.workdir() else {
            return Ok(None);
        };
        let workdir = dunce(workdir);
        let Ok(rel) = root.strip_prefix(&workdir) else {
            return Ok(None);
        };
        let prefix = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        Ok(Some(Self { repo, prefix }))
    }

    /// Hash algorithm of the repository's object format.
    pub fn object_format(&self) -> &'static str {
        match self.repo.object_hash() {
            gix::hash::Kind::Sha1 => "sha1",
            gix::hash::Kind::Sha256 => "sha256",
            _ => "unknown",
        }
    }

    /// Maps a repository-relative path to one relative to the project root.
    fn project_path(&self, rela: &BStr) -> Option<PathBuf> {
        let rela = rela.to_str().ok()?;
        if self.prefix.is_empty() {
            return Some(to_path(rela));
        }
        let rest = rela.strip_prefix(&self.prefix)?.strip_prefix('/')?;
        Some(to_path(rest))
    }

    fn info(&self, commit: &gix::Commit<'_>) -> Result<CommitInfo> {
        let message = commit
            .message()
            .map_err(|e| err("read commit message", e))?;
        let shallow = self
            .repo
            .shallow_commits()
            .map_err(|e| err("read shallow boundary", e))?
            .is_some_and(|boundary| boundary.contains(&commit.id));
        Ok(CommitInfo {
            oid: commit.id.to_string(),
            parents: if shallow {
                Vec::new()
            } else {
                commit.parent_ids().map(|p| p.to_string()).collect()
            },
            shallow,
            summary: message.summary().to_str_lossy().into_owned(),
            time: commit
                .time()
                .map_err(|e| err("read commit time", e))?
                .seconds,
        })
    }

    /// The commit `HEAD` points to; `None` on an unborn branch.
    pub fn head(&self) -> Result<Option<CommitInfo>> {
        let mut head = self.repo.head().map_err(|e| err("read HEAD", e))?;
        if head.is_unborn() {
            return Ok(None);
        }
        let commit = head.peel_to_commit().map_err(|e| err("peel HEAD", e))?;
        self.info(&commit).map(Some)
    }

    /// Resolves a revision (`HEAD~2`, a branch, a tag, an id prefix) to a
    /// commit.
    pub fn commit(&self, spec: &str) -> Result<CommitInfo> {
        let id = self
            .repo
            .rev_parse_single(spec)
            .map_err(|e| err(&format!("resolve `{spec}`"), e))?;
        let commit = id
            .object()
            .map_err(|e| err("read object", e))?
            .peel_to_commit()
            .map_err(|e| err(&format!("`{spec}` is not a commit"), e))?;
        self.info(&commit)
    }

    /// Commits reachable from `spec`, newest first, at most `limit`.
    pub fn log(&self, spec: &str, limit: usize) -> Result<Vec<CommitInfo>> {
        let start = self.commit(spec)?;
        let id = gix::ObjectId::from_hex(start.oid.as_bytes()).map_err(|e| err("parse id", e))?;
        let walk = self
            .repo
            .rev_walk([id])
            .sorting(gix::revision::walk::Sorting::ByCommitTime(
                Default::default(),
            ))
            .all()
            .map_err(|e| err("walk commits", e))?;
        let mut out = Vec::new();
        for info in walk.take(limit) {
            let info = info.map_err(|e| err("walk commits", e))?;
            let commit = info.object().map_err(|e| err("read commit", e))?;
            out.push(self.info(&commit)?);
        }
        Ok(out)
    }

    /// Working tree state against `HEAD`, for paths inside the project.
    /// A path changed in both the index and the working tree is reported
    /// once, as unstaged; deletions and untracked files take precedence.
    pub fn status(&self) -> Result<Vec<(PathBuf, WorktreeState)>> {
        use gix::status::index_worktree::Item as Worktree;
        use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};

        fn rank(state: WorktreeState) -> u8 {
            match state {
                WorktreeState::Staged => 0,
                WorktreeState::Unstaged => 1,
                WorktreeState::Deleted => 2,
                WorktreeState::Untracked => 3,
            }
        }
        let mut out: BTreeMap<PathBuf, WorktreeState> = BTreeMap::new();
        let mut put = |path: Option<PathBuf>, state: WorktreeState| {
            if let Some(path) = path {
                let slot = out.entry(path).or_insert(state);
                if rank(state) > rank(*slot) {
                    *slot = state;
                }
            }
        };
        let iter = self
            .repo
            .status(gix::progress::Discard)
            .map_err(|e| err("status", e))?
            .untracked_files(gix::status::UntrackedFiles::Files)
            .index_worktree_rewrites(None)
            .into_iter(None)
            .map_err(|e| err("status", e))?;
        for item in iter {
            let item = item.map_err(|e| err("status", e))?;
            match item {
                gix::status::Item::TreeIndex(change) => {
                    let state = match change {
                        gix::diff::index::ChangeRef::Deletion { .. } => WorktreeState::Deleted,
                        _ => WorktreeState::Staged,
                    };
                    put(self.project_path(change.location()), state);
                }
                gix::status::Item::IndexWorktree(Worktree::Modification {
                    rela_path,
                    status,
                    ..
                }) => {
                    let state = match status {
                        EntryStatus::Change(Change::Removed) => WorktreeState::Deleted,
                        EntryStatus::NeedsUpdate(_) | EntryStatus::IntentToAdd => continue,
                        _ => WorktreeState::Unstaged,
                    };
                    put(self.project_path(rela_path.as_bstr()), state);
                }
                gix::status::Item::IndexWorktree(Worktree::DirectoryContents { entry, .. }) => {
                    if entry.status == gix::dir::entry::Status::Untracked {
                        put(
                            self.project_path(entry.rela_path.as_bstr()),
                            WorktreeState::Untracked,
                        );
                    }
                }
                gix::status::Item::IndexWorktree(Worktree::Rewrite { .. }) => {}
            }
        }
        Ok(out.into_iter().collect())
    }

    fn tree(&self, oid: &str) -> Result<gix::Tree<'_>> {
        let id = gix::ObjectId::from_hex(oid.as_bytes()).map_err(|e| err("parse id", e))?;
        self.repo
            .find_commit(id)
            .map_err(|e| err("find commit", e))?
            .tree()
            .map_err(|e| err("read tree", e))
    }

    /// Regular files of a commit inside the project, with their paths
    /// relative to the project root, in path order. Symbolic links and
    /// submodules are skipped.
    pub fn files(&self, oid: &str) -> Result<Vec<(PathBuf, gix::ObjectId)>> {
        let tree = self.tree(oid)?;
        let mut recorder = gix::traverse::tree::Recorder::default();
        tree.traverse()
            .breadthfirst(&mut recorder)
            .map_err(|e| err("walk tree", e))?;
        let mut out: Vec<(PathBuf, gix::ObjectId)> = recorder
            .records
            .into_iter()
            .filter(|e| e.mode.is_blob())
            .filter_map(|e| Some((self.project_path(e.filepath.as_bstr())?, e.oid)))
            .collect();
        out.sort();
        Ok(out)
    }

    /// The content of a project file at a commit, if the commit has it.
    pub fn blob_at(&self, oid: &str, path: &Path) -> Result<Option<Vec<u8>>> {
        let tree = self.tree(oid)?;
        let mut full = PathBuf::new();
        if !self.prefix.is_empty() {
            full.extend(self.prefix.split('/'));
        }
        full.push(path);
        let Some(entry) = tree
            .lookup_entry_by_path(&full)
            .map_err(|e| err("look up path", e))?
        else {
            return Ok(None);
        };
        if !entry.mode().is_blob() {
            return Ok(None);
        }
        self.blob(entry.object_id()).map(Some)
    }

    /// The content of a blob.
    pub fn blob(&self, id: gix::ObjectId) -> Result<Vec<u8>> {
        let mut blob = self.repo.find_blob(id).map_err(|e| err("read blob", e))?;
        Ok(blob.take_data())
    }

    /// Project files a commit changed relative to its first parent (all of
    /// its files for a root commit), in path order. Renames are not
    /// tracked: a moved file shows as a deletion and an addition.
    pub fn changed_files(&self, oid: &str) -> Result<Vec<PathBuf>> {
        let commit = self.commit(oid)?;
        let new = self.tree(&commit.oid)?;
        let old = match commit.parents.first() {
            Some(parent) => Some(self.tree(parent)?),
            None => None,
        };
        let changes = self
            .repo
            .diff_tree_to_tree(old.as_ref(), &new, gix::diff::Options::default())
            .map_err(|e| err("diff trees", e))?;
        let mut out: Vec<PathBuf> = changes
            .iter()
            .filter(|c| c.entry_mode().is_blob())
            .filter_map(|c| self.project_path(c.location()))
            .collect();
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Files Git sees as renamed between two commits (its default
    /// similarity threshold applies), inside the project.
    pub fn renames(&self, from: &str, to: &str) -> Result<Vec<RenameHint>> {
        let old = self.tree(from)?;
        let new = self.tree(to)?;
        let changes = self
            .repo
            .diff_tree_to_tree(&old, &new, None)
            .map_err(|e| err("diff trees", e))?;
        let mut out = Vec::new();
        for change in changes {
            if let gix::object::tree::diff::ChangeDetached::Rewrite {
                source_location,
                location,
                similarity,
                copy: false,
                entry_mode,
                ..
            } = change
                && entry_mode.is_blob()
                && let (Some(from), Some(to)) = (
                    self.project_path(source_location.as_bstr()),
                    self.project_path(location.as_bstr()),
                )
            {
                out.push(RenameHint {
                    from,
                    to,
                    similarity: similarity.map_or(1.0, |s| s.fraction()),
                });
            }
        }
        out.sort_by(|a, b| a.from.cmp(&b.from).then_with(|| a.to.cmp(&b.to)));
        Ok(out)
    }
}

/// Canonical path without Windows verbatim prefixes.
fn dunce(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        let text = canonical.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            if !rest.starts_with("UNC\\") {
                return PathBuf::from(rest);
            }
        }
    }
    canonical
}

#[cfg(test)]
mod tests;
