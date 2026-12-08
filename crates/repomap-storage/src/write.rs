//! Writing and publishing snapshots.
//!
//! A snapshot is written in three steps:
//!
//! 1. A `staging` snapshot row is committed, so a crash leaves a marker that
//!    [`Writer::cleanup_incomplete`] removes on the next run.
//! 2. Versions, deltas against every parent, the checkpoint, dependencies,
//!    file states, search documents, and the status change to `complete` are
//!    written in one transaction. Readers never see a partial snapshot.
//! 3. On cancellation or error the transaction is rolled back and the
//!    staging row is removed (cancelled) or marked `failed`.
//!
//! An entity whose key and digest match its version in a parent reuses that
//! version, so unchanged code costs nothing per snapshot; only changed
//! versions appear in deltas.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use repomap_core::hash::Hasher;
use repomap_core::{CancellationToken, ContentHash, Severity, SnapshotId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::db::now_millis;
use crate::error::{Error, Result};
use crate::history::{self, Members};
use crate::paths;
use crate::project::Writer;
use crate::records::{
    EdgeRecord, EdgeTarget, EntityRecord, NewSnapshot, RunRecord, SnapshotContent,
};

/// How often cancellation is checked while writing records.
const CANCEL_CHECK_EVERY: usize = 512;

/// Options for writing a snapshot.
#[derive(Debug, Clone, Copy)]
pub struct WriteOptions {
    /// Snapshots whose id is a multiple of this keep their checkpoint after
    /// a newer snapshot is published.
    pub checkpoint_interval: u32,
    /// Version of the lineage algorithm that produced `lineage`.
    pub lineage_algorithm: u32,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            checkpoint_interval: 20,
            lineage_algorithm: 1,
        }
    }
}

/// Per-kind change counts against the first parent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeltaCounts {
    /// Versions added.
    pub added: u64,
    /// Versions removed.
    pub removed: u64,
    /// Versions carried over unchanged.
    pub unchanged: u64,
}

/// Result of publishing a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishOutcome {
    /// The published snapshot.
    pub snapshot: SnapshotId,
    /// Its publication generation.
    pub generation: i64,
    /// The analysis run row.
    pub run_id: i64,
    /// Entity changes against the first parent.
    pub entities: DeltaCounts,
    /// Edge changes against the first parent.
    pub edges: DeltaCounts,
    /// A parent whose checkpoint was dropped because it is no longer current.
    pub checkpoint_dropped: Option<SnapshotId>,
}

/// Identity and digest of a version visible in a parent.
struct ParentVersion {
    entity_id: i64,
    version_id: i64,
    digest: [u8; 32],
}

impl Writer {
    /// Removes staging, failed, and cancelled snapshots left by interrupted
    /// runs, then deletes versions no snapshot references. Returns the
    /// number of snapshots removed.
    pub fn cleanup_incomplete(&mut self) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let removed = tx.execute("DELETE FROM snapshots WHERE status <> 'complete'", [])?;
        if removed > 0 {
            delete_orphans(&tx)?;
            crate::cache::prune_parsed(&tx)?;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Writes and publishes a snapshot. See the module documentation.
    pub fn write_snapshot(
        &mut self,
        snapshot: &NewSnapshot,
        content: &SnapshotContent,
        run: &RunRecord,
        options: WriteOptions,
        cancel: &CancellationToken,
    ) -> Result<PublishOutcome> {
        validate(content)?;
        for parent in snapshot.parents.iter().chain(&snapshot.lineage_base) {
            let status: Option<String> = self
                .conn
                .query_row(
                    "SELECT status FROM snapshots WHERE id = ?1",
                    [parent.get()],
                    |r| r.get(0),
                )
                .optional()?;
            if status.as_deref() != Some("complete") {
                return Err(Error::InvalidInput(format!(
                    "parent {parent} is not a complete snapshot"
                )));
            }
        }

        let snapshot_id = {
            let tx = self.conn.transaction()?;
            tx.execute(
                "INSERT INTO snapshots (kind, git_commit_oid, input_hash, created_at, status,
                                        generation, config_hash, parser_versions,
                                        resolver_versions, has_source, label, checkout)
                 VALUES (?1, ?2, ?3, ?4, 'staging', 0, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    snapshot.kind.as_str(),
                    snapshot.git_commit_oid,
                    snapshot.input_hash.as_bytes().as_slice(),
                    now_millis(),
                    snapshot.config_hash,
                    snapshot.parser_versions,
                    snapshot.resolver_versions,
                    snapshot.has_source,
                    snapshot.label,
                    snapshot.checkout,
                ],
            )?;
            let id = tx.last_insert_rowid();
            for (ordinal, parent) in snapshot.parents.iter().enumerate() {
                tx.execute(
                    "INSERT INTO snapshot_parents (snapshot_id, parent_id, ordinal) VALUES (?1, ?2, ?3)",
                    params![id, parent.get(), ordinal as i64],
                )?;
            }
            tx.commit()?;
            id
        };

        let result = (|| {
            let tx = self.conn.transaction()?;
            let outcome = write_staged(&tx, snapshot_id, snapshot, content, run, options, cancel)?;
            cancel.check().map_err(|_| Error::Cancelled)?;
            tx.commit()?;
            Ok(outcome)
        })();

        match result {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                // The big transaction rolled back; discard or mark the marker.
                let sql = if matches!(error, Error::Cancelled) {
                    "DELETE FROM snapshots WHERE id = ?1"
                } else {
                    "UPDATE snapshots SET status = 'failed' WHERE id = ?1"
                };
                self.conn.execute(sql, [snapshot_id])?;
                Err(error)
            }
        }
    }

    /// Sets or clears a snapshot's pin.
    pub fn set_pinned(&mut self, snapshot: SnapshotId, pinned: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE snapshots SET pinned = ?2 WHERE id = ?1 AND status = 'complete'",
            params![snapshot.get(), pinned],
        )?;
        Ok(changed > 0)
    }
}

fn validate(content: &SnapshotContent) -> Result<()> {
    let mut keys = HashSet::with_capacity(content.entities.len());
    for entity in &content.entities {
        if !keys.insert(entity.key.as_str()) {
            return Err(Error::InvalidInput(format!(
                "duplicate entity key {}",
                entity.key
            )));
        }
    }
    for entity in &content.entities {
        if let Some(parent) = &entity.parent
            && !keys.contains(parent.as_str())
        {
            return Err(Error::InvalidInput(format!(
                "entity {} has unknown parent {parent}",
                entity.key
            )));
        }
    }
    let mut identities = HashSet::with_capacity(content.edges.len());
    for edge in &content.edges {
        if !keys.contains(edge.source.as_str()) {
            return Err(Error::InvalidInput(format!(
                "edge source {} is not an entity",
                edge.source
            )));
        }
        if let EdgeTarget::Entity(target) = &edge.target
            && !keys.contains(target.as_str())
        {
            return Err(Error::InvalidInput(format!(
                "edge target {target} is not an entity"
            )));
        }
        if !identities.insert((edge.kind, edge.source.as_str(), &edge.target)) {
            return Err(Error::InvalidInput(format!(
                "duplicate edge {} {} -> {:?}",
                edge.kind, edge.source, edge.target
            )));
        }
    }
    for dependency in &content.dependencies {
        if !keys.contains(dependency.consumer.as_str()) {
            return Err(Error::InvalidInput(format!(
                "dependency consumer {} is not an entity",
                dependency.consumer
            )));
        }
    }
    Ok(())
}

fn hash_opt(hasher: &mut Hasher, hash: Option<&ContentHash>) {
    match hash {
        Some(h) => hasher.part(h.as_bytes()),
        None => hasher.part(b""),
    };
}

fn entity_digest(entity: &EntityRecord) -> [u8; 32] {
    let mut h = Hasher::new();
    h.part(entity.kind.as_str().as_bytes())
        .part(entity.language.map_or("", |l| l.as_str()).as_bytes())
        .part(entity.name.as_bytes())
        .part(entity.qualified_name.as_bytes())
        .part(entity.symbol_kind.map_or("", |k| k.as_str()).as_bytes())
        .part(
            &entity
                .path
                .as_deref()
                .map(paths::path_to_raw)
                .unwrap_or_default(),
        )
        .part(entity.parent.as_deref().unwrap_or("").as_bytes());
    match entity.span {
        Some(s) => {
            for n in [s.start_byte, s.end_byte, s.start_line, s.end_line] {
                h.part(&n.to_le_bytes());
            }
        }
        None => {
            h.part(b"");
        }
    }
    hash_opt(&mut h, entity.content_hash.as_ref());
    hash_opt(&mut h, entity.decl_fingerprint.as_ref());
    hash_opt(&mut h, entity.body_fingerprint.as_ref());
    hash_opt(&mut h, entity.interface_fingerprint.as_ref());
    h.part(&[entity.level.number()])
        .part(entity.metrics.as_deref().unwrap_or("").as_bytes());
    *h.finish().as_bytes()
}

fn edge_digest(edge: &EdgeRecord) -> [u8; 32] {
    let mut h = Hasher::new();
    h.part(edge.resolution.as_str().as_bytes())
        .part(edge.confidence.as_str().as_bytes())
        .part(edge.evidence.as_bytes())
        .part(&edge.candidate_count.to_le_bytes());
    match &edge.site {
        Some((path, s)) => {
            h.part(&paths::path_to_raw(path));
            for n in [s.start_byte, s.end_byte, s.start_line] {
                h.part(&n.to_le_bytes());
            }
        }
        None => {
            h.part(b"");
        }
    }
    *h.finish().as_bytes()
}

struct PathCache<'t> {
    tx: &'t Transaction<'t>,
    ids: HashMap<PathBuf, i64>,
}

impl PathCache<'_> {
    fn id(&mut self, path: &Path) -> Result<i64> {
        if let Some(&id) = self.ids.get(path) {
            return Ok(id);
        }
        let id = paths::intern(self.tx, path)?;
        self.ids.insert(path.to_path_buf(), id);
        Ok(id)
    }
}

/// Entity versions of a parent snapshot keyed by identity key.
fn parent_entities(conn: &Connection, members: &Members) -> Result<HashMap<String, ParentVersion>> {
    let mut stmt =
        conn.prepare_cached("SELECT entity_id, key, digest FROM entity_versions WHERE id = ?1")?;
    let mut out = HashMap::with_capacity(members.entities.len());
    for &version_id in &members.entities {
        let (entity_id, key, digest): (i64, String, Vec<u8>) =
            stmt.query_row([version_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        out.insert(
            key,
            ParentVersion {
                entity_id,
                version_id,
                digest: digest.try_into().unwrap_or([0; 32]),
            },
        );
    }
    Ok(out)
}

/// Edge versions of a parent snapshot keyed by edge id.
fn parent_edges(conn: &Connection, members: &Members) -> Result<HashMap<i64, (i64, [u8; 32])>> {
    let mut stmt =
        conn.prepare_cached("SELECT edge_id, digest FROM edge_versions WHERE id = ?1")?;
    let mut out = HashMap::with_capacity(members.edges.len());
    for &version_id in &members.edges {
        let (edge_id, digest): (i64, Vec<u8>) =
            stmt.query_row([version_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        out.insert(edge_id, (version_id, digest.try_into().unwrap_or([0; 32])));
    }
    Ok(out)
}

fn check(cancel: &CancellationToken, index: usize) -> Result<()> {
    if index.is_multiple_of(CANCEL_CHECK_EVERY) {
        cancel.check().map_err(|_| Error::Cancelled)?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn write_staged(
    tx: &Transaction<'_>,
    snapshot_id: i64,
    snapshot: &NewSnapshot,
    content: &SnapshotContent,
    run: &RunRecord,
    options: WriteOptions,
    cancel: &CancellationToken,
) -> Result<PublishOutcome> {
    let mut paths = PathCache {
        tx,
        ids: HashMap::new(),
    };

    // Parent state.
    let parent_members: Vec<Members> = snapshot
        .parents
        .iter()
        .map(|p| history::members(tx, *p))
        .collect::<Result<_>>()?;
    let mut known_entities: HashMap<String, ParentVersion> = HashMap::new();
    let mut known_edges: HashMap<i64, (i64, [u8; 32])> = HashMap::new();
    let lineage_base = snapshot.lineage_base.or(snapshot.parents.first().copied());
    if let Some(base) = lineage_base.filter(|b| !snapshot.parents.contains(b)) {
        known_entities.extend(parent_entities(tx, &history::members(tx, base)?)?);
    }
    // Later parents first so the first parent wins on conflicts.
    for members in parent_members.iter().rev() {
        known_entities.extend(parent_entities(tx, members)?);
        known_edges.extend(parent_edges(tx, members)?);
    }

    // Entities: assign ids first so parents can be referenced by id.
    let mut entity_ids: HashMap<&str, i64> = HashMap::with_capacity(content.entities.len());
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO entities (kind, language, first_snapshot_id) VALUES (?1, ?2, ?3)",
        )?;
        for (i, entity) in content.entities.iter().enumerate() {
            check(cancel, i)?;
            let inherited = known_entities.get(&entity.key).or_else(|| {
                content
                    .aliases
                    .get(&entity.key)
                    .and_then(|old| known_entities.get(old))
            });
            let id = match inherited {
                Some(parent) => parent.entity_id,
                None => {
                    insert.execute(params![
                        entity.kind.as_str(),
                        entity.language.map(|l| l.as_str()),
                        snapshot_id
                    ])?;
                    tx.last_insert_rowid()
                }
            };
            entity_ids.insert(entity.key.as_str(), id);
        }
    }

    let mut members = Members::default();
    let mut version_of: HashMap<&str, i64> = HashMap::with_capacity(content.entities.len());
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO entity_versions (entity_id, key, digest, name, qualified_name, symbol_kind,
                                          path_id, parent_entity_id, start_byte, end_byte,
                                          start_line, end_line, content_hash, decl_fingerprint,
                                          body_fingerprint, interface_fingerprint,
                                          analysis_level, metrics)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        )?;
        for (i, entity) in content.entities.iter().enumerate() {
            check(cancel, i)?;
            let digest = entity_digest(entity);
            let version = match known_entities.get(&entity.key) {
                Some(parent) if parent.digest == digest => parent.version_id,
                _ => {
                    let path_id = entity.path.as_deref().map(|p| paths.id(p)).transpose()?;
                    let parent_id = entity
                        .parent
                        .as_deref()
                        .and_then(|k| entity_ids.get(k))
                        .copied();
                    let span = entity.span;
                    insert.execute(params![
                        entity_ids[entity.key.as_str()],
                        entity.key,
                        digest.as_slice(),
                        entity.name,
                        entity.qualified_name,
                        entity.symbol_kind.map(|k| k.as_str()),
                        path_id,
                        parent_id,
                        span.map(|s| s.start_byte),
                        span.map(|s| s.end_byte),
                        span.map(|s| s.start_line),
                        span.map(|s| s.end_line),
                        entity.content_hash.map(|h| h.as_bytes().to_vec()),
                        entity.decl_fingerprint.map(|h| h.as_bytes().to_vec()),
                        entity.body_fingerprint.map(|h| h.as_bytes().to_vec()),
                        entity.interface_fingerprint.map(|h| h.as_bytes().to_vec()),
                        entity.level.number(),
                        entity.metrics,
                    ])?;
                    tx.last_insert_rowid()
                }
            };
            members.entities.insert(version);
            version_of.insert(entity.key.as_str(), version);
        }
    }

    // Edges.
    {
        let mut find = tx.prepare_cached(
            "SELECT id FROM edges WHERE kind = ?1 AND src_entity_id = ?2
               AND IFNULL(dst_entity_id, -1) = IFNULL(?3, -1) AND IFNULL(dst_key, '') = IFNULL(?4, '')",
        )?;
        let mut insert_edge = tx.prepare_cached(
            "INSERT INTO edges (kind, src_entity_id, dst_entity_id, dst_key) VALUES (?1, ?2, ?3, ?4)",
        )?;
        let mut insert_version = tx.prepare_cached(
            "INSERT INTO edge_versions (edge_id, digest, resolution, confidence, site_path_id,
                                        site_start_byte, site_end_byte, site_line, evidence,
                                        candidate_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for (i, edge) in content.edges.iter().enumerate() {
            check(cancel, i)?;
            let src = entity_ids[edge.source.as_str()];
            let (dst, dst_key) = match &edge.target {
                EdgeTarget::Entity(key) => (Some(entity_ids[key.as_str()]), None),
                EdgeTarget::Key(key) => (None, Some(key.as_str())),
            };
            let edge_id = match find
                .query_row(params![edge.kind.as_str(), src, dst, dst_key], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()?
            {
                Some(id) => id,
                None => {
                    insert_edge.execute(params![edge.kind.as_str(), src, dst, dst_key])?;
                    tx.last_insert_rowid()
                }
            };
            let digest = edge_digest(edge);
            let version = match known_edges.get(&edge_id) {
                Some((version, d)) if *d == digest => *version,
                _ => {
                    let site_path = edge.site.as_ref().map(|(p, _)| paths.id(p)).transpose()?;
                    let span = edge.site.as_ref().map(|(_, s)| *s);
                    insert_version.execute(params![
                        edge_id,
                        digest.as_slice(),
                        edge.resolution.as_str(),
                        edge.confidence.as_str(),
                        site_path,
                        span.map(|s| s.start_byte),
                        span.map(|s| s.end_byte),
                        span.map(|s| s.start_line),
                        edge.evidence,
                        edge.candidate_count,
                    ])?;
                    tx.last_insert_rowid()
                }
            };
            members.edges.insert(version);
        }
    }

    // Deltas against every parent.
    let mut counts = (DeltaCounts::default(), DeltaCounts::default());
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO snapshot_deltas (snapshot_id, parent_id, item_kind, version_id, op)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (index, (parent, before)) in snapshot.parents.iter().zip(&parent_members).enumerate() {
            for (kind, now, then) in [
                ("entity", &members.entities, &before.entities),
                ("edge", &members.edges, &before.edges),
            ] {
                let mut added = 0;
                let mut removed = 0;
                for version in now.difference(then) {
                    insert.execute(params![snapshot_id, parent.get(), kind, version, "add"])?;
                    added += 1;
                }
                for version in then.difference(now) {
                    insert.execute(params![snapshot_id, parent.get(), kind, version, "remove"])?;
                    removed += 1;
                }
                if index == 0 {
                    let c = DeltaCounts {
                        added,
                        removed,
                        unchanged: now.intersection(then).count() as u64,
                    };
                    if kind == "entity" {
                        counts.0 = c
                    } else {
                        counts.1 = c
                    }
                }
            }
        }
        if snapshot.parents.is_empty() {
            counts.0.added = members.entities.len() as u64;
            counts.1.added = members.edges.len() as u64;
        }
    }

    // Checkpoint for the new (current) snapshot.
    tx.execute(
        "INSERT INTO checkpoints (snapshot_id, created_at, item_count) VALUES (?1, ?2, ?3)",
        params![
            snapshot_id,
            now_millis(),
            (members.entities.len() + members.edges.len()) as i64
        ],
    )?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO checkpoint_members (snapshot_id, item_kind, version_id) VALUES (?1, ?2, ?3)",
        )?;
        for version in &members.entities {
            insert.execute(params![snapshot_id, "entity", version])?;
        }
        for version in &members.edges {
            insert.execute(params![snapshot_id, "edge", version])?;
        }
    }
    // The first parent is no longer current: drop its checkpoint unless it
    // is a root, pinned, or on the checkpoint interval.
    let mut checkpoint_dropped = None;
    if let Some(parent) = snapshot.parents.first() {
        let (pinned, has_parents): (bool, bool) = tx.query_row(
            "SELECT pinned, EXISTS (SELECT 1 FROM snapshot_parents WHERE snapshot_id = ?1)
             FROM snapshots WHERE id = ?1",
            [parent.get()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let interval = i64::from(options.checkpoint_interval.max(1));
        if !pinned && has_parents && parent.get() % interval != 0 {
            let dropped = tx.execute(
                "DELETE FROM checkpoints WHERE snapshot_id = ?1",
                [parent.get()],
            )?;
            if dropped > 0 {
                checkpoint_dropped = Some(*parent);
            }
        }
    }

    // Lineage against the base (normally the first parent).
    if let Some(parent) = lineage_base {
        let mut insert = tx.prepare_cached(
            "INSERT INTO lineage_links (from_version_id, to_version_id, from_snapshot_id,
                                        to_snapshot_id, relation, confidence, algorithm_version,
                                        evidence)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        let mut candidate = tx.prepare_cached(
            "INSERT OR IGNORE INTO lineage_candidates (link_id, candidate_version_id, score)
             VALUES (?1, ?2, ?3)",
        )?;
        for link in &content.lineage {
            let from = link
                .from
                .as_deref()
                .and_then(|k| known_entities.get(k))
                .map(|v| v.version_id);
            let to = link.to.as_deref().and_then(|k| version_of.get(k)).copied();
            if from.is_none() && to.is_none() {
                continue;
            }
            insert.execute(params![
                from,
                to,
                parent.get(),
                snapshot_id,
                link.relation.as_str(),
                link.confidence.as_str(),
                options.lineage_algorithm,
                link.evidence
            ])?;
            let link_id = tx.last_insert_rowid();
            for (key, score) in &link.candidates {
                if let Some(version) = version_of.get(key.as_str()) {
                    candidate.execute(params![link_id, version, score])?;
                }
            }
        }
    }

    // Resolution dependencies.
    {
        let mut insert = tx.prepare_cached(
            "INSERT OR IGNORE INTO resolution_dependencies (consumer_version_id, input_kind, input_key, snapshot_id)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (i, dependency) in content.dependencies.iter().enumerate() {
            check(cancel, i)?;
            insert.execute(params![
                version_of[dependency.consumer.as_str()],
                dependency.kind.as_str(),
                dependency.key,
                snapshot_id
            ])?;
        }
    }

    // File and worktree states.
    {
        let mut insert = tx.prepare_cached(
            "INSERT OR REPLACE INTO file_states (snapshot_id, path_id, size, mtime_ns, content_hash)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for file in &content.files {
            let path_id = paths.id(&file.path)?;
            insert.execute(params![
                snapshot_id,
                path_id,
                i64::try_from(file.size).unwrap_or(i64::MAX),
                file.mtime_ns,
                file.content_hash.as_bytes().as_slice()
            ])?;
        }
        let mut insert = tx.prepare_cached(
            "INSERT OR IGNORE INTO worktree_states (snapshot_id, path_id, state) VALUES (?1, ?2, ?3)",
        )?;
        for (path, state) in &snapshot.worktree {
            let path_id = paths.id(path)?;
            insert.execute(params![snapshot_id, path_id, state.as_str()])?;
        }
    }

    // Run and diagnostics.
    tx.execute(
        "INSERT INTO analysis_runs (snapshot_id, kind, started_at, finished_at, status,
                                    files_scanned, files_parsed, engine_version, config_hash)
         VALUES (?1, ?2, ?3, ?4, 'complete', ?5, ?6, ?7, ?8)",
        params![
            snapshot_id,
            run.kind.as_str(),
            run.started_at,
            now_millis(),
            i64::try_from(run.files_scanned).unwrap_or(i64::MAX),
            i64::try_from(run.files_parsed).unwrap_or(i64::MAX),
            repomap_core::VERSION,
            snapshot.config_hash,
        ],
    )?;
    let run_id = tx.last_insert_rowid();
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO diagnostics (run_id, severity, code, path_id, message) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for diagnostic in &run.diagnostics {
            let path_id = diagnostic
                .path
                .as_deref()
                .map(|p| paths.id(p))
                .transpose()?;
            let severity = match diagnostic.severity {
                Severity::Info => "info",
                Severity::Warning => "warning",
                Severity::Error => "error",
            };
            insert.execute(params![
                run_id,
                severity,
                diagnostic.code,
                path_id,
                diagnostic.message
            ])?;
        }
    }

    // Validation against stored state before publishing.
    let stored: i64 = tx.query_row(
        "SELECT COUNT(*) FROM checkpoint_members WHERE snapshot_id = ?1",
        [snapshot_id],
        |r| r.get(0),
    )?;
    if stored as usize != members.entities.len() + members.edges.len() {
        return Err(Error::Corrupt(
            "checkpoint size mismatch while staging".to_owned(),
        ));
    }
    cancel.check().map_err(|_| Error::Cancelled)?;

    // Publish.
    let generation: i64 = tx.query_row(
        "SELECT IFNULL(MAX(generation), 0) + 1 FROM snapshots",
        [],
        |r| r.get(0),
    )?;
    tx.execute(
        "UPDATE snapshots SET status = 'complete', generation = ?2 WHERE id = ?1",
        params![snapshot_id, generation],
    )?;
    if snapshot.checkout {
        rebuild_search(tx, snapshot_id, generation, &members)?;
    }

    Ok(PublishOutcome {
        snapshot: SnapshotId::new(snapshot_id),
        generation,
        run_id,
        entities: counts.0,
        edges: counts.1,
        checkpoint_dropped,
    })
}

/// Replaces the search documents with the entities of `snapshot`.
fn rebuild_search(
    tx: &Transaction<'_>,
    snapshot: i64,
    generation: i64,
    members: &Members,
) -> Result<()> {
    tx.execute("DELETE FROM search_docs", [])?;
    let mut select = tx.prepare_cached(
        "SELECT v.entity_id, v.name, v.qualified_name, IFNULL(p.display, ''),
                IFNULL(v.symbol_kind, e.kind)
         FROM entity_versions v
         JOIN entities e ON e.id = v.entity_id
         LEFT JOIN paths p ON p.id = v.path_id
         WHERE v.id = ?1",
    )?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO search_docs (name, qualified_name, path, kind, entity_id) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for version in &members.entities {
        let (entity, name, qualified, path, kind): (i64, String, String, String, String) =
            select.query_row([version], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        insert.execute(params![name, qualified, path, kind, entity])?;
    }
    tx.execute(
        "UPDATE search_state SET generation = ?1, snapshot_id = ?2 WHERE id = 1",
        params![generation, snapshot],
    )?;
    Ok(())
}

/// Deletes versions, entities, and edges no snapshot references.
fn delete_orphans(tx: &Transaction<'_>) -> Result<()> {
    for kind in ["entity", "edge"] {
        let table = if kind == "entity" {
            "entity_versions"
        } else {
            "edge_versions"
        };
        tx.execute(
            &format!(
                "DELETE FROM {table} WHERE
                   NOT EXISTS (SELECT 1 FROM snapshot_deltas d WHERE d.item_kind = '{kind}' AND d.version_id = {table}.id)
                   AND NOT EXISTS (SELECT 1 FROM checkpoint_members c WHERE c.item_kind = '{kind}' AND c.version_id = {table}.id)"
            ),
            [],
        )?;
    }
    tx.execute(
        "DELETE FROM edges WHERE NOT EXISTS (SELECT 1 FROM edge_versions v WHERE v.edge_id = edges.id)",
        [],
    )?;
    tx.execute(
        "DELETE FROM entities WHERE NOT EXISTS (SELECT 1 FROM entity_versions v WHERE v.entity_id = entities.id)
           AND NOT EXISTS (SELECT 1 FROM edges WHERE edges.src_entity_id = entities.id OR edges.dst_entity_id = entities.id)",
        [],
    )?;
    Ok(())
}
