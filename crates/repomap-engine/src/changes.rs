//! Revisions, snapshot diffs, and symbol history.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use repomap_core::{AppDirs, CancellationToken, Config, ContentHash, SnapshotId, SnapshotKind};
use repomap_history::GitRepo;
use repomap_history::diff::{FileChange, SnapshotDiff};
use repomap_storage::{ProjectStore, SnapshotGraph, commit_snapshot, list_snapshots, load_graph};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::index::{self, IndexMode, Source};
use crate::project;

/// A revision resolved to a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotRef {
    /// The revision as given (`HEAD`, `WORKTREE`, `snap:3`, ...).
    pub revision: String,
    /// Snapshot id.
    pub snapshot: i64,
    /// Snapshot kind.
    pub kind: SnapshotKind,
    /// Commit, for Git snapshots.
    pub git_commit: Option<String>,
    /// Whether the revision was analyzed for this request (a commit read
    /// from Git objects, or the working tree brought up to date).
    pub analyzed_now: bool,
}

pub(crate) fn reader(dirs: &AppDirs, root: &Path) -> Result<Connection> {
    let Some(id) = project::find_project(dirs, root)? else {
        return Err(repomap_storage::Error::NotIndexed(root.to_path_buf()).into());
    };
    Ok(ProjectStore::new(dirs, id).open_reader()?)
}

fn snapshot_row(conn: &Connection, id: i64) -> Result<Option<(SnapshotKind, Option<String>)>> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT kind, git_commit_oid FROM snapshots WHERE id = ?1 AND status = 'complete'",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(repomap_storage::Error::from)?;
    Ok(row.map(|(kind, oid)| {
        (
            SnapshotKind::parse(&kind).unwrap_or(SnapshotKind::Local),
            oid,
        )
    }))
}

/// Resolves a revision, analyzing it first when it has no snapshot yet.
pub fn resolve(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    revision: &str,
    cancel: &CancellationToken,
) -> Result<SnapshotRef> {
    let quiet = |_| {};
    let make = |snapshot: i64, kind, git_commit, analyzed_now| SnapshotRef {
        revision: revision.to_owned(),
        snapshot,
        kind,
        git_commit,
        analyzed_now,
    };
    if revision.eq_ignore_ascii_case("WORKTREE") {
        let report = index::run(dirs, root, config, IndexMode::Incremental, cancel, &quiet)?;
        return Ok(make(report.snapshot, report.kind, report.git_commit, true));
    }
    if let Some(digits) = revision.strip_prefix("snap:") {
        let id: i64 = digits
            .parse()
            .map_err(|_| Error::Usage(format!("invalid snapshot id `{revision}`")))?;
        let conn = reader(dirs, root)?;
        let Some((kind, oid)) = snapshot_row(&conn, id)? else {
            return Err(Error::Usage(format!("no complete snapshot {revision}")));
        };
        return Ok(make(id, kind, oid, false));
    }
    let git = GitRepo::discover(root)?.ok_or_else(|| {
        Error::Usage(format!(
            "`{revision}` needs Git, but {} is not inside a Git work tree; use WORKTREE or snap:<id>",
            root.display()
        ))
    })?;
    let commit = git
        .commit(revision)
        .map_err(|e| Error::Usage(e.to_string()))?;
    if let Ok(conn) = reader(dirs, root)
        && let Some(id) = commit_snapshot(&conn, &commit.oid)?
    {
        return Ok(make(
            id.get(),
            SnapshotKind::GitCommit,
            Some(commit.oid),
            false,
        ));
    }
    let report = index::run_source(
        dirs,
        root,
        config,
        &Source::Commit(commit.oid),
        cancel,
        &quiet,
    )?;
    Ok(make(report.snapshot, report.kind, report.git_commit, true))
}

/// One base/target comparison.
#[derive(Debug, Clone, Serialize)]
pub struct DiffEntry {
    /// Base.
    pub from: SnapshotRef,
    /// Target.
    pub to: SnapshotRef,
    /// Changes from base to target.
    #[serde(flatten)]
    pub diff: SnapshotDiff,
}

/// Result of `diff`.
#[derive(Debug, Clone, Serialize)]
pub struct DiffReport {
    /// Project root.
    pub root: PathBuf,
    /// One entry, or one per parent of the target with `--parents`.
    pub diffs: Vec<DiffEntry>,
}

/// What to compare.
#[derive(Debug, Clone, Default)]
pub struct DiffRequest {
    /// Base revision; defaults to `HEAD` with Git, else the target's first
    /// parent.
    pub from: Option<String>,
    /// Target revision; defaults to `WORKTREE`.
    pub to: Option<String>,
    /// Compare the target with each of its parents (merges).
    pub parents: bool,
}

/// Reads the text of a file as a snapshot saw it, when still available.
struct SourceReader<'a> {
    root: &'a Path,
    git: Option<&'a GitRepo>,
}

impl SourceReader<'_> {
    fn read(&self, commit: Option<&str>, path: &Path, hash: Option<ContentHash>) -> Option<String> {
        let hash = hash?;
        let decode = |bytes: Vec<u8>| {
            (ContentHash::of(&bytes) == hash)
                .then(|| repomap_core::source::SourceText::from_bytes(&bytes).text)
        };
        if let (Some(git), Some(oid)) = (self.git, commit)
            && let Ok(Some(bytes)) = git.blob_at(oid, path)
            && let Some(text) = decode(bytes)
        {
            return Some(text);
        }
        std::fs::read(self.root.join(path)).ok().and_then(decode)
    }
}

fn hashes(graph: &SnapshotGraph) -> HashMap<PathBuf, Option<ContentHash>> {
    graph
        .entities
        .iter()
        .filter(|e| e.kind == repomap_core::EntityKind::File)
        .filter_map(|e| Some((e.path.clone()?, e.content_hash)))
        .collect()
}

fn compare(
    conn: &Connection,
    reader: &SourceReader<'_>,
    from: SnapshotRef,
    to: SnapshotRef,
) -> Result<DiffEntry> {
    let old = load_graph(conn, SnapshotId::new(from.snapshot))?;
    let new = load_graph(conn, SnapshotId::new(to.snapshot))?;
    let mut diff = repomap_history::diff(&old, &new);
    let (old_hashes, new_hashes) = (hashes(&old), hashes(&new));
    diff.attach_hunks(|file: &FileChange| {
        let old_path = file.old_path.as_ref().unwrap_or(&file.path);
        let before = reader.read(
            from.git_commit.as_deref(),
            old_path,
            old_hashes.get(old_path).copied().flatten(),
        )?;
        let after = reader.read(
            to.git_commit.as_deref(),
            &file.path,
            new_hashes.get(&file.path).copied().flatten(),
        )?;
        Some((before, after))
    });
    Ok(DiffEntry { from, to, diff })
}

/// The base revision of a comparison: as given, else `HEAD` with Git, else
/// the target's first parent.
fn default_base(
    conn: &Connection,
    given: Option<&str>,
    git: bool,
    to: &SnapshotRef,
) -> Result<String> {
    if let Some(rev) = given {
        return Ok(rev.to_owned());
    }
    if git {
        return Ok("HEAD".to_owned());
    }
    match repomap_storage::history::parents(conn, SnapshotId::new(to.snapshot))?.first() {
        Some(parent) => Ok(format!("snap:{}", parent.get())),
        None => Err(Error::Usage(format!(
            "snap:{} has no parent; pass --from",
            to.snapshot
        ))),
    }
}

/// Resolves a base/target pair with the same defaults as `diff`: the
/// target defaults to `WORKTREE`, the base to `HEAD` with Git, else the
/// target's first parent.
pub(crate) fn range(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    from: Option<&str>,
    to: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(SnapshotRef, SnapshotRef)> {
    let git = GitRepo::discover(root).ok().flatten().is_some();
    let to = resolve(dirs, root, config, to.unwrap_or("WORKTREE"), cancel)?;
    let base = default_base(&reader(dirs, root)?, from, git, &to)?;
    let from = resolve(dirs, root, config, &base, cancel)?;
    Ok((from, to))
}

/// Compares two revisions (or a revision with its parents).
pub fn diff(
    dirs: &AppDirs,
    root: &Path,
    config: &Config,
    request: &DiffRequest,
    cancel: &CancellationToken,
) -> Result<DiffReport> {
    let root = project::resolve_root(root)?;
    let git = GitRepo::discover(&root).ok().flatten();
    let to_rev = request.to.as_deref().unwrap_or("WORKTREE");
    let to = resolve(dirs, &root, config, to_rev, cancel)?;
    let conn = reader(dirs, &root)?;
    let parents_of = |id: i64| -> Result<Vec<i64>> {
        Ok(
            repomap_storage::history::parents(&conn, SnapshotId::new(id))?
                .into_iter()
                .map(SnapshotId::get)
                .collect(),
        )
    };
    let mut bases: Vec<SnapshotRef> = Vec::new();
    if request.parents {
        for parent in parents_of(to.snapshot)? {
            bases.push(resolve(
                dirs,
                &root,
                config,
                &format!("snap:{parent}"),
                cancel,
            )?);
        }
        if bases.is_empty() {
            return Err(Error::Usage(format!("snap:{} has no parents", to.snapshot)));
        }
    } else {
        let from_rev = default_base(&conn, request.from.as_deref(), git.is_some(), &to)?;
        bases.push(resolve(dirs, &root, config, &from_rev, cancel)?);
    }
    // Resolving may have analyzed something; read the latest state.
    let conn = reader(dirs, &root)?;
    let source = SourceReader {
        root: &root,
        git: git.as_ref(),
    };
    let diffs = bases
        .into_iter()
        .map(|from| compare(&conn, &source, from, to.clone()))
        .collect::<Result<_>>()?;
    Ok(DiffReport { root, diffs })
}

/// A Git commit and the snapshot that analyzed it, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitEntry {
    /// Full object id.
    pub oid: String,
    /// Parent ids, first parent first.
    pub parents: Vec<String>,
    /// First line of the message.
    pub summary: String,
    /// Committer time, seconds since the epoch.
    pub time: i64,
    /// Snapshot of this commit, when analyzed.
    pub snapshot: Option<i64>,
}

/// Commits reachable from `HEAD`, newest first, at most `limit`. Empty when
/// the project is not in a Git work tree or has no commits yet.
pub fn commits(dirs: &AppDirs, root: &Path, limit: usize) -> Result<Vec<CommitEntry>> {
    let root = project::resolve_root(root)?;
    let Some(git) = GitRepo::discover(&root)? else {
        return Ok(Vec::new());
    };
    if git.head()?.is_none() {
        return Ok(Vec::new());
    }
    let log = git
        .log("HEAD", limit)
        .map_err(|e| Error::Usage(e.to_string()))?;
    let conn = reader(dirs, &root).ok();
    log.into_iter()
        .map(|commit| {
            let snapshot = match &conn {
                Some(conn) => commit_snapshot(conn, &commit.oid)?.map(SnapshotId::get),
                None => None,
            };
            Ok(CommitEntry {
                oid: commit.oid,
                parents: commit.parents,
                summary: commit.summary,
                time: commit.time,
                snapshot,
            })
        })
        .collect()
}

/// A state of a symbol in one snapshot where it differs from the first
/// parent.
#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntry {
    /// Snapshot id.
    pub snapshot: i64,
    /// Snapshot kind.
    pub kind: SnapshotKind,
    /// Commit, for Git snapshots.
    pub git_commit: Option<String>,
    /// Snapshot creation time (milliseconds since the epoch).
    pub created_at: i64,
    /// `added`, `modified`, `renamed`, `moved`, or `removed`.
    pub change: &'static str,
    /// Qualified name in this snapshot (the last known one when removed).
    pub qualified_name: String,
    /// File in this snapshot.
    pub path: Option<PathBuf>,
    /// Line range in this snapshot.
    pub lines: Option<(u32, u32)>,
}

/// A lineage link to another entity (medium-confidence moves, splits,
/// merges, ambiguous matches).
#[derive(Debug, Clone, Serialize)]
pub struct RelatedEntity {
    /// Relation from the earlier to the later entity.
    pub relation: String,
    /// Confidence of the link.
    pub confidence: String,
    /// Evidence recorded with the link.
    pub evidence: String,
    /// `predecessor` or `successor`.
    pub direction: &'static str,
    /// The other entity.
    pub entity: i64,
    /// Its qualified name.
    pub qualified_name: String,
    /// Its file.
    pub path: Option<PathBuf>,
    /// Snapshot the link was recorded in.
    pub snapshot: i64,
}

/// Result of `history`.
#[derive(Debug, Clone, Serialize)]
pub struct HistoryReport {
    /// Entity id.
    pub entity: i64,
    /// Latest qualified name.
    pub qualified_name: String,
    /// Latest file.
    pub path: Option<PathBuf>,
    /// Every name the symbol had, oldest first.
    pub names: Vec<String>,
    /// Every file the symbol lived in, oldest first.
    pub paths: Vec<PathBuf>,
    /// Changes, oldest first.
    pub entries: Vec<HistoryEntry>,
    /// Lineage links to other entities.
    pub related: Vec<RelatedEntity>,
}

/// Finds a symbol by `id:<n>`, qualified name, or name, in any snapshot.
pub fn find_symbol(conn: &Connection, query: &str) -> Result<i64> {
    if let Some(digits) = query.strip_prefix("id:") {
        let id: i64 = digits
            .parse()
            .map_err(|_| Error::Usage(format!("invalid entity id `{query}`")))?;
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM entities WHERE id = ?1 AND kind = 'symbol')",
                [id],
                |r| r.get(0),
            )
            .map_err(repomap_storage::Error::from)?;
        return if exists {
            Ok(id)
        } else {
            Err(Error::Usage(format!("no symbol {query}")))
        };
    }
    let search = |column: &str| -> Result<Vec<(i64, String, String)>> {
        let sql = format!(
            "SELECT v.entity_id, v.qualified_name, IFNULL(p.display, '')
             FROM entity_versions v
             JOIN entities e ON e.id = v.entity_id
             LEFT JOIN paths p ON p.id = v.path_id
             WHERE e.kind = 'symbol' AND v.{column} = ?1
             GROUP BY v.entity_id ORDER BY v.entity_id"
        );
        let mut stmt = conn.prepare(&sql).map_err(repomap_storage::Error::from)?;
        let rows = stmt
            .query_map([query], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(repomap_storage::Error::from)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(repomap_storage::Error::from)?;
        Ok(rows)
    };
    let mut found = search("qualified_name")?;
    if found.is_empty() {
        found = search("name")?;
    }
    match found.as_slice() {
        [] => Err(Error::Usage(format!("no symbol named `{query}`"))),
        [(id, ..)] => Ok(*id),
        several => {
            let list: Vec<String> = several
                .iter()
                .map(|(id, name, path)| format!("  id:{id}  {name}  ({path})"))
                .collect();
            Err(Error::Usage(format!(
                "`{query}` matches {} symbols; pass one of:\n{}",
                several.len(),
                list.join("\n")
            )))
        }
    }
}

struct VersionInfo {
    qualified_name: String,
    path: Option<PathBuf>,
    lines: Option<(u32, u32)>,
}

/// The history of a symbol across all snapshots.
pub fn history(dirs: &AppDirs, root: &Path, symbol: &str) -> Result<HistoryReport> {
    let root = project::resolve_root(root)?;
    let conn = reader(dirs, &root)?;
    let entity = find_symbol(&conn, symbol)?;
    let storage = |e: rusqlite::Error| Error::from(repomap_storage::Error::from(e));

    let mut versions: HashMap<i64, VersionInfo> = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT v.id, v.qualified_name, p.display, v.start_line, v.end_line
                 FROM entity_versions v LEFT JOIN paths p ON p.id = v.path_id
                 WHERE v.entity_id = ?1",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map([entity], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<u32>>(3)?,
                    r.get::<_, Option<u32>>(4)?,
                ))
            })
            .map_err(storage)?;
        for row in rows {
            let (id, qualified_name, path, start, end) = row.map_err(storage)?;
            versions.insert(
                id,
                VersionInfo {
                    qualified_name,
                    path: path.map(|p| p.split('/').collect()),
                    lines: start.zip(end),
                },
            );
        }
    }
    let ids: HashSet<i64> = versions.keys().copied().collect();

    let mut rows = list_snapshots(&conn, true)?;
    rows.sort_by_key(|r| r.id);
    let mut state: HashMap<i64, Option<i64>> = HashMap::new();
    let mut entries = Vec::new();
    let mut last_known: Option<i64> = None;
    for row in &rows {
        let members = repomap_storage::members(&conn, row.id)?;
        let version = members.entities.intersection(&ids).next().copied();
        state.insert(row.id.get(), version);
        let before = row
            .parents
            .first()
            .and_then(|p| state.get(&p.get()).copied().flatten());
        let change = match (before, version) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (Some(a), Some(b)) if a != b => {
                let (a, b) = (&versions[&a], &versions[&b]);
                if a.path != b.path {
                    "moved"
                } else if a.qualified_name != b.qualified_name {
                    "renamed"
                } else {
                    "modified"
                }
            }
            _ => continue,
        };
        let shown = version.or(before).expect("one side present");
        let info = &versions[&shown];
        entries.push(HistoryEntry {
            snapshot: row.id.get(),
            kind: row.kind,
            git_commit: row.git_commit_oid.clone(),
            created_at: row.created_at,
            change,
            qualified_name: info.qualified_name.clone(),
            path: info.path.clone(),
            lines: if version.is_some() { info.lines } else { None },
        });
        if version.is_some() {
            last_known = version;
        }
    }
    let mut names: Vec<String> = Vec::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in &entries {
        if !names.contains(&entry.qualified_name) {
            names.push(entry.qualified_name.clone());
        }
        if let Some(path) = &entry.path
            && !paths.contains(path)
        {
            paths.push(path.clone());
        }
    }
    let latest = last_known
        .or_else(|| versions.keys().max().copied())
        .and_then(|v| versions.get(&v));

    // Lineage links that cross to another entity.
    let mut related = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT l.relation, l.confidence, l.evidence, l.to_snapshot_id,
                        fv.entity_id, tv.entity_id,
                        CASE WHEN fv.entity_id = ?1 THEN tv.qualified_name ELSE fv.qualified_name END,
                        CASE WHEN fv.entity_id = ?1 THEN tp.display ELSE fp.display END
                 FROM lineage_links l
                 LEFT JOIN entity_versions fv ON fv.id = l.from_version_id
                 LEFT JOIN entity_versions tv ON tv.id = l.to_version_id
                 LEFT JOIN paths fp ON fp.id = fv.path_id
                 LEFT JOIN paths tp ON tp.id = tv.path_id
                 WHERE (fv.entity_id = ?1 OR tv.entity_id = ?1)
                   AND fv.entity_id IS NOT NULL AND tv.entity_id IS NOT NULL
                   AND fv.entity_id <> tv.entity_id
                 ORDER BY l.id",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map([entity], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            })
            .map_err(storage)?;
        let mut seen = BTreeSet::new();
        for row in rows {
            let (relation, confidence, evidence, snapshot, from, to, name, path) =
                row.map_err(storage)?;
            let (direction, other) = if from == entity {
                ("successor", to)
            } else {
                ("predecessor", from)
            };
            if !seen.insert((direction, other, relation.clone())) {
                continue;
            }
            related.push(RelatedEntity {
                relation,
                confidence,
                evidence,
                direction,
                entity: other,
                qualified_name: name.unwrap_or_default(),
                path: path.map(|p| p.split('/').collect()),
                snapshot,
            });
        }
    }

    Ok(HistoryReport {
        entity,
        qualified_name: latest.map(|v| v.qualified_name.clone()).unwrap_or_default(),
        path: latest.and_then(|v| v.path.clone()),
        names,
        paths,
        entries,
        related,
    })
}
