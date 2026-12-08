//! Snapshot listing and reconstruction from checkpoints and deltas.

use std::collections::{HashMap, HashSet, VecDeque};

use repomap_core::{SnapshotId, SnapshotKind, SnapshotStatus};
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};

/// One row of the snapshot DAG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    /// Snapshot id.
    pub id: SnapshotId,
    /// Snapshot kind.
    pub kind: SnapshotKind,
    /// Commit, for Git snapshots.
    pub git_commit_oid: Option<String>,
    /// Creation time in milliseconds since the epoch.
    pub created_at: i64,
    /// Completion status.
    pub status: SnapshotStatus,
    /// Whether retention keeps this snapshot unconditionally.
    pub pinned: bool,
    /// Publication generation (0 while staging).
    pub generation: i64,
    /// Parent snapshots, first parent first.
    pub parents: Vec<SnapshotId>,
    /// Whether this snapshot has a checkpoint.
    pub checkpoint: bool,
    /// Optional user label.
    pub label: Option<String>,
    /// Whether the snapshot describes the checkout (not analyzed on demand).
    pub checkout: bool,
}

/// Version ids visible in one snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Members {
    /// Entity version ids.
    pub entities: HashSet<i64>,
    /// Edge version ids.
    pub edges: HashSet<i64>,
}

impl Members {
    fn set_mut(&mut self, item_kind: &str) -> &mut HashSet<i64> {
        if item_kind == "entity" {
            &mut self.entities
        } else {
            &mut self.edges
        }
    }
}

/// Lists snapshots, newest first. With `complete_only`, staging, failed, and
/// cancelled snapshots are hidden.
pub fn list_snapshots(conn: &Connection, complete_only: bool) -> Result<Vec<SnapshotRow>> {
    let sql = if complete_only {
        "SELECT s.id, s.kind, s.git_commit_oid, s.created_at, s.status, s.pinned, s.generation,
                s.label, EXISTS (SELECT 1 FROM checkpoints c WHERE c.snapshot_id = s.id),
                s.checkout
         FROM snapshots s WHERE s.status = 'complete' ORDER BY s.id DESC"
    } else {
        "SELECT s.id, s.kind, s.git_commit_oid, s.created_at, s.status, s.pinned, s.generation,
                s.label, EXISTS (SELECT 1 FROM checkpoints c WHERE c.snapshot_id = s.id),
                s.checkout
         FROM snapshots s ORDER BY s.id DESC"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, bool>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, bool>(8)?,
            r.get::<_, bool>(9)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, kind, oid, created_at, status, pinned, generation, label, checkpoint, checkout) =
            row?;
        let id = SnapshotId::new(id);
        out.push(SnapshotRow {
            id,
            kind: SnapshotKind::parse(&kind)
                .ok_or_else(|| Error::Corrupt(format!("unknown snapshot kind {kind:?}")))?,
            git_commit_oid: oid,
            created_at,
            status: SnapshotStatus::parse(&status)
                .ok_or_else(|| Error::Corrupt(format!("unknown snapshot status {status:?}")))?,
            pinned,
            generation,
            parents: parents(conn, id)?,
            checkpoint,
            label,
            checkout,
        });
    }
    Ok(out)
}

/// Parents of a snapshot, first parent first.
pub fn parents(conn: &Connection, snapshot: SnapshotId) -> Result<Vec<SnapshotId>> {
    let mut stmt = conn.prepare_cached(
        "SELECT parent_id FROM snapshot_parents WHERE snapshot_id = ?1 ORDER BY ordinal",
    )?;
    let ids = stmt
        .query_map([snapshot.get()], |r| r.get::<_, i64>(0))?
        .map(|r| r.map(SnapshotId::new))
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// The most recently published complete snapshot.
pub fn current_snapshot(conn: &Connection) -> Result<Option<SnapshotId>> {
    let id = conn
        .query_row(
            "SELECT id FROM snapshots WHERE status = 'complete' AND checkout = 1 ORDER BY generation DESC LIMIT 1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    Ok(id.map(SnapshotId::new))
}

fn has_checkpoint(conn: &Connection, snapshot: i64) -> Result<bool> {
    let mut stmt = conn.prepare_cached("SELECT 1 FROM checkpoints WHERE snapshot_id = ?1")?;
    Ok(stmt.exists([snapshot])?)
}

/// Reconstructs the version ids visible in `snapshot`: the nearest ancestor
/// checkpoint (breadth-first, first parents preferred) plus the deltas along
/// the path from it.
pub fn members(conn: &Connection, snapshot: SnapshotId) -> Result<Members> {
    let start = snapshot.get();
    // `next[parent] = child` along the discovered path back to `start`.
    let mut next: HashMap<i64, i64> = HashMap::new();
    let mut seen = HashSet::from([start]);
    let mut queue = VecDeque::from([start]);
    let mut checkpoint = None;
    while let Some(current) = queue.pop_front() {
        if has_checkpoint(conn, current)? {
            checkpoint = Some(current);
            break;
        }
        for parent in parents(conn, SnapshotId::new(current))? {
            if seen.insert(parent.get()) {
                next.insert(parent.get(), current);
                queue.push_back(parent.get());
            }
        }
    }
    let checkpoint = checkpoint
        .ok_or_else(|| Error::Corrupt(format!("no checkpoint reachable from snapshot {start}")))?;

    let mut members = Members::default();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT item_kind, version_id FROM checkpoint_members WHERE snapshot_id = ?1",
        )?;
        let rows = stmt.query_map([checkpoint], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (kind, version) = row?;
            members.set_mut(&kind).insert(version);
        }
    }
    let mut stmt = conn.prepare_cached(
        "SELECT item_kind, version_id, op FROM snapshot_deltas
         WHERE snapshot_id = ?1 AND parent_id = ?2",
    )?;
    let mut current = checkpoint;
    while current != start {
        let child = *next
            .get(&current)
            .ok_or_else(|| Error::Corrupt("broken reconstruction path".to_owned()))?;
        let rows = stmt.query_map(params![child, current], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (kind, version, op) = row?;
            let set = members.set_mut(&kind);
            if op == "add" {
                set.insert(version);
            } else {
                set.remove(&version);
            }
        }
        current = child;
    }
    Ok(members)
}

/// The newest complete snapshot of a Git commit, analyzed from the
/// checkout or on demand. Worktree snapshots are not returned.
pub fn commit_snapshot(conn: &Connection, oid: &str) -> Result<Option<SnapshotId>> {
    let id = conn
        .query_row(
            "SELECT id FROM snapshots
             WHERE status = 'complete' AND kind = 'git_commit' AND git_commit_oid = ?1
             ORDER BY generation DESC LIMIT 1",
            [oid],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    Ok(id.map(SnapshotId::new))
}
