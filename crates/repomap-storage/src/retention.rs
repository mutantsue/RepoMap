//! Pinning, retention, and garbage collection.
//!
//! Removing a snapshot never breaks another one: its children are re-linked
//! to its parents with fresh deltas, and a child left without any parent
//! gets a checkpoint, so every remaining snapshot stays reconstructible.
//! Versions still referenced by a delta, a checkpoint, or a lineage link
//! are kept.

use std::collections::HashSet;

use repomap_core::{CancellationToken, SnapshotId};
use rusqlite::{Connection, Transaction, params};

use crate::db::now_millis;
use crate::error::{Error, Result};
use crate::history::{self, Members};
use crate::project::Writer;

/// What retention keeps. A snapshot is kept when any rule keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Keep snapshots created within this many days.
    pub keep_days: u32,
    /// Keep the newest this many snapshots.
    pub keep_count: u32,
    /// After applying the rules above, remove more of the oldest
    /// unprotected snapshots while the database uses more than this.
    pub max_bytes: Option<u64>,
}

/// Outcome of a garbage collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Whether nothing was changed (a preview).
    pub dry_run: bool,
    /// Removed snapshots, oldest first.
    pub removed: Vec<i64>,
    /// Pinned snapshots that a rule would otherwise have removed.
    pub protected_pinned: Vec<i64>,
    /// Snapshots re-linked to the parents of a removed snapshot.
    pub relinked: Vec<i64>,
    /// Snapshots that received a checkpoint to stay reconstructible.
    pub checkpoints_added: Vec<i64>,
    /// Entity and edge versions deleted.
    pub versions_deleted: u64,
    /// Bytes in use before.
    pub bytes_before: u64,
    /// Bytes in use after (before the file is compacted).
    pub bytes_after: u64,
}

/// Bytes the database uses, excluding free pages.
pub fn used_bytes(conn: &Connection) -> Result<u64> {
    let (pages, free, size): (i64, i64, i64) = conn.query_row(
        "SELECT (SELECT page_count FROM pragma_page_count()),
                (SELECT freelist_count FROM pragma_freelist_count()),
                (SELECT page_size FROM pragma_page_size())",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok(u64::try_from((pages - free).max(0) * size).unwrap_or(0))
}

pub(crate) fn insert_checkpoint(
    tx: &Transaction<'_>,
    snapshot: i64,
    members: &Members,
) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO checkpoints (snapshot_id, created_at, item_count) VALUES (?1, ?2, ?3)",
        params![
            snapshot,
            now_millis(),
            (members.entities.len() + members.edges.len()) as i64
        ],
    )?;
    tx.execute(
        "DELETE FROM checkpoint_members WHERE snapshot_id = ?1",
        [snapshot],
    )?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO checkpoint_members (snapshot_id, item_kind, version_id) VALUES (?1, ?2, ?3)",
    )?;
    for version in &members.entities {
        insert.execute(params![snapshot, "entity", version])?;
    }
    for version in &members.edges {
        insert.execute(params![snapshot, "edge", version])?;
    }
    Ok(())
}

fn insert_delta(
    tx: &Transaction<'_>,
    child: i64,
    parent: i64,
    now: &Members,
    then: &Members,
) -> Result<()> {
    let mut insert = tx.prepare_cached(
        "INSERT OR REPLACE INTO snapshot_deltas (snapshot_id, parent_id, item_kind, version_id, op)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (kind, now, then) in [
        ("entity", &now.entities, &then.entities),
        ("edge", &now.edges, &then.edges),
    ] {
        for version in now.difference(then) {
            insert.execute(params![child, parent, kind, version, "add"])?;
        }
        for version in then.difference(now) {
            insert.execute(params![child, parent, kind, version, "remove"])?;
        }
    }
    Ok(())
}

fn has_checkpoint(tx: &Transaction<'_>, snapshot: i64) -> Result<bool> {
    Ok(tx
        .prepare_cached("SELECT 1 FROM checkpoints WHERE snapshot_id = ?1")?
        .exists([snapshot])?)
}

/// Removes one snapshot, re-linking its children so that they stay
/// reconstructible.
fn remove_snapshot(tx: &Transaction<'_>, snapshot: i64, report: &mut GcReport) -> Result<()> {
    let id = SnapshotId::new(snapshot);
    let grandparents = history::parents(tx, id)?;
    let children: Vec<i64> = tx
        .prepare(
            "SELECT snapshot_id FROM snapshot_parents WHERE parent_id = ?1 ORDER BY snapshot_id",
        )?
        .query_map([snapshot], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for child in children {
        let child_id = SnapshotId::new(child);
        let child_members = history::members(tx, child_id)?;
        let mut parents: Vec<SnapshotId> = Vec::new();
        for parent in history::parents(tx, child_id)? {
            if parent == id {
                for grandparent in &grandparents {
                    if !parents.contains(grandparent) {
                        parents.push(*grandparent);
                    }
                }
            } else if !parents.contains(&parent) {
                parents.push(parent);
            }
        }
        let existing: HashSet<SnapshotId> = history::parents(tx, child_id)?.into_iter().collect();
        tx.execute(
            "DELETE FROM snapshot_parents WHERE snapshot_id = ?1",
            [child],
        )?;
        tx.execute(
            "DELETE FROM snapshot_deltas WHERE snapshot_id = ?1 AND parent_id = ?2",
            params![child, snapshot],
        )?;
        for (ordinal, parent) in parents.iter().enumerate() {
            tx.execute(
                "INSERT INTO snapshot_parents (snapshot_id, parent_id, ordinal) VALUES (?1, ?2, ?3)",
                params![child, parent.get(), ordinal as i64],
            )?;
            if !existing.contains(parent) {
                let then = history::members(tx, *parent)?;
                insert_delta(tx, child, parent.get(), &child_members, &then)?;
                report.relinked.push(child);
            }
        }
        if parents.is_empty() && !has_checkpoint(tx, child)? {
            insert_checkpoint(tx, child, &child_members)?;
            report.checkpoints_added.push(child);
        }
    }
    tx.execute(
        "DELETE FROM snapshot_deltas WHERE parent_id = ?1",
        [snapshot],
    )?;
    tx.execute("DELETE FROM snapshots WHERE id = ?1", [snapshot])?;
    report.removed.push(snapshot);
    Ok(())
}

/// Deletes versions, edges, and entities nothing refers to any more.
/// Returns the number of versions deleted.
pub(crate) fn delete_orphans(tx: &Transaction<'_>) -> Result<u64> {
    let mut deleted = 0;
    deleted += tx.execute(
        "DELETE FROM entity_versions WHERE
           NOT EXISTS (SELECT 1 FROM snapshot_deltas d WHERE d.item_kind = 'entity' AND d.version_id = entity_versions.id)
           AND NOT EXISTS (SELECT 1 FROM checkpoint_members c WHERE c.item_kind = 'entity' AND c.version_id = entity_versions.id)
           AND NOT EXISTS (SELECT 1 FROM lineage_links l WHERE l.from_version_id = entity_versions.id)
           AND NOT EXISTS (SELECT 1 FROM lineage_links l WHERE l.to_version_id = entity_versions.id)",
        [],
    )? as u64;
    deleted += tx.execute(
        "DELETE FROM edge_versions WHERE
           NOT EXISTS (SELECT 1 FROM snapshot_deltas d WHERE d.item_kind = 'edge' AND d.version_id = edge_versions.id)
           AND NOT EXISTS (SELECT 1 FROM checkpoint_members c WHERE c.item_kind = 'edge' AND c.version_id = edge_versions.id)",
        [],
    )? as u64;
    tx.execute(
        "DELETE FROM edges WHERE NOT EXISTS (SELECT 1 FROM edge_versions v WHERE v.edge_id = edges.id)",
        [],
    )?;
    tx.execute(
        "DELETE FROM entities WHERE NOT EXISTS (SELECT 1 FROM entity_versions v WHERE v.entity_id = entities.id)
           AND NOT EXISTS (SELECT 1 FROM edges WHERE edges.src_entity_id = entities.id OR edges.dst_entity_id = entities.id)",
        [],
    )?;
    Ok(deleted)
}

impl Writer {
    /// Pins or unpins a complete snapshot. A pinned snapshot gets a
    /// checkpoint, so it stays cheap to reconstruct. Returns `false` when no
    /// complete snapshot has that id.
    pub fn set_pinned(&mut self, snapshot: SnapshotId, pinned: bool) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let changed = tx.execute(
            "UPDATE snapshots SET pinned = ?2 WHERE id = ?1 AND status = 'complete'",
            params![snapshot.get(), pinned],
        )?;
        if changed > 0 && pinned && !has_checkpoint(&tx, snapshot.get())? {
            let members = history::members(&tx, snapshot)?;
            insert_checkpoint(&tx, snapshot.get(), &members)?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Removes one snapshot explicitly. Pinned snapshots and the current
    /// snapshot are refused unless `force` is set; the current snapshot is
    /// always refused.
    pub fn remove_snapshot(&mut self, snapshot: SnapshotId, force: bool) -> Result<GcReport> {
        let tx = self.conn.transaction()?;
        let pinned: Option<bool> = tx
            .query_row(
                "SELECT pinned FROM snapshots WHERE id = ?1 AND status = 'complete'",
                [snapshot.get()],
                |r| r.get(0),
            )
            .ok();
        let Some(pinned) = pinned else {
            return Err(Error::InvalidInput(format!(
                "no complete snapshot {snapshot}"
            )));
        };
        if history::current_snapshot(&tx)? == Some(snapshot) {
            return Err(Error::InvalidInput(format!(
                "snapshot {snapshot} is current and cannot be removed"
            )));
        }
        if pinned && !force {
            return Err(Error::InvalidInput(format!(
                "snapshot {snapshot} is pinned; unpin it first"
            )));
        }
        let mut report = GcReport {
            bytes_before: used_bytes(&tx)?,
            ..GcReport::default()
        };
        remove_snapshot(&tx, snapshot.get(), &mut report)?;
        report.versions_deleted = delete_orphans(&tx)?;
        crate::cache::prune_parsed(&tx)?;
        report.bytes_after = used_bytes(&tx)?;
        tx.commit()?;
        Ok(report)
    }

    /// Applies a retention policy. Pinned snapshots and the current snapshot
    /// are never removed. With `dry_run`, the same work runs in a
    /// transaction that is rolled back, so the report is exact.
    pub fn collect_garbage(
        &mut self,
        policy: RetentionPolicy,
        dry_run: bool,
        cancel: &CancellationToken,
    ) -> Result<GcReport> {
        let now = now_millis();
        let tx = self.conn.transaction()?;
        let mut report = GcReport {
            dry_run,
            bytes_before: used_bytes(&tx)?,
            ..GcReport::default()
        };
        let current = history::current_snapshot(&tx)?;
        // Newest first.
        let rows = history::list_snapshots(&tx, true)?;
        let cutoff = now - i64::from(policy.keep_days) * 86_400_000;
        let mut removable: Vec<i64> = Vec::new();
        let mut spare: Vec<i64> = Vec::new();
        for (rank, row) in rows.iter().enumerate() {
            let kept_by_rule = rank < policy.keep_count as usize || row.created_at >= cutoff;
            let protected = Some(row.id) == current;
            if protected {
                continue;
            }
            if row.pinned {
                if !kept_by_rule {
                    report.protected_pinned.push(row.id.get());
                }
                continue;
            }
            if kept_by_rule {
                spare.push(row.id.get());
            } else {
                removable.push(row.id.get());
            }
        }
        // Oldest first.
        removable.reverse();
        spare.reverse();
        report.protected_pinned.reverse();
        for snapshot in removable {
            cancel.check().map_err(|_| Error::Cancelled)?;
            remove_snapshot(&tx, snapshot, &mut report)?;
        }
        report.versions_deleted += delete_orphans(&tx)?;
        if let Some(limit) = policy.max_bytes {
            for snapshot in spare {
                if used_bytes(&tx)? <= limit {
                    break;
                }
                cancel.check().map_err(|_| Error::Cancelled)?;
                remove_snapshot(&tx, snapshot, &mut report)?;
                report.versions_deleted += delete_orphans(&tx)?;
            }
        }
        crate::cache::prune_parsed(&tx)?;
        report.bytes_after = used_bytes(&tx)?;
        if dry_run {
            tx.rollback()?;
        } else {
            tx.commit()?;
        }
        Ok(report)
    }

    /// Rewrites the database file to return free pages to the file system.
    pub fn compact(&mut self) -> Result<()> {
        self.conn.execute_batch("VACUUM")?;
        Ok(())
    }
}
