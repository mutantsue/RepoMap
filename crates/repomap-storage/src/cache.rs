//! Parse cache and per-snapshot inputs used by incremental analysis.

use std::collections::HashMap;
use std::path::PathBuf;

use repomap_core::{Confidence, ContentHash, EdgeKind, Language, Resolution, SnapshotId, Span};
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};
use crate::history::members;
use crate::paths;
use crate::records::{DependencyRecord, EdgeRecord, EdgeTarget, FileStateRecord, InputKind};

/// Configuration and version fingerprints of a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInputs {
    /// Configuration fingerprint.
    pub config_hash: String,
    /// Extractor versions (JSON).
    pub parser_versions: String,
    /// Resolver versions (JSON).
    pub resolver_versions: String,
}

/// Reads a cached extraction result.
pub fn get_parsed(
    conn: &Connection,
    hash: &ContentHash,
    language: Language,
    version: u32,
) -> Result<Option<Vec<u8>>> {
    let mut stmt = conn.prepare_cached(
        "SELECT data FROM parse_cache WHERE content_hash = ?1 AND language = ?2 AND extractor_version = ?3",
    )?;
    Ok(stmt
        .query_row(
            params![hash.as_bytes().as_slice(), language.as_str(), version],
            |r| r.get(0),
        )
        .optional()?)
}

/// Stores extraction results in one transaction.
pub fn put_parsed(
    conn: &mut Connection,
    entries: &[(ContentHash, Language, u32, Vec<u8>)],
) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT OR REPLACE INTO parse_cache (content_hash, language, extractor_version, data)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for (hash, language, version, data) in entries {
            stmt.execute(params![
                hash.as_bytes().as_slice(),
                language.as_str(),
                version,
                data
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Deletes cache entries whose content no snapshot references. Returns the
/// number of entries removed.
pub fn prune_parsed(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM parse_cache WHERE NOT EXISTS
           (SELECT 1 FROM file_states f WHERE f.content_hash = parse_cache.content_hash)",
        [],
    )?)
}

/// Configuration and version fingerprints of `snapshot`.
pub fn snapshot_inputs(conn: &Connection, snapshot: SnapshotId) -> Result<SnapshotInputs> {
    Ok(conn.query_row(
        "SELECT config_hash, parser_versions, resolver_versions FROM snapshots WHERE id = ?1",
        [snapshot.get()],
        |r| {
            Ok(SnapshotInputs {
                config_hash: r.get(0)?,
                parser_versions: r.get(1)?,
                resolver_versions: r.get(2)?,
            })
        },
    )?)
}

/// File states of `snapshot`, keyed by path.
pub fn file_states(
    conn: &Connection,
    snapshot: SnapshotId,
) -> Result<HashMap<PathBuf, FileStateRecord>> {
    let mut stmt = conn.prepare(
        "SELECT p.raw, f.size, f.mtime_ns, f.content_hash
         FROM file_states f JOIN paths p ON p.id = f.path_id WHERE f.snapshot_id = ?1",
    )?;
    let rows = stmt.query_map([snapshot.get()], |r| {
        Ok((
            r.get::<_, Vec<u8>>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<i64>>(2)?,
            r.get::<_, Vec<u8>>(3)?,
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (raw, size, mtime_ns, hash) = row?;
        let path = paths::raw_to_path(&raw);
        let hash: [u8; 32] = hash
            .try_into()
            .map_err(|_| Error::Corrupt("content hash is not 32 bytes".to_owned()))?;
        out.insert(
            path.clone(),
            FileStateRecord {
                path,
                size: u64::try_from(size).unwrap_or(0),
                mtime_ns,
                content_hash: ContentHash::from_bytes(hash),
            },
        );
    }
    Ok(out)
}

/// Resolution dependencies of `snapshot`, with each consumer's file.
pub fn dependencies(
    conn: &Connection,
    snapshot: SnapshotId,
) -> Result<Vec<(DependencyRecord, Option<PathBuf>)>> {
    let mut stmt = conn.prepare(
        "SELECT v.key, p.raw, d.input_kind, d.input_key
         FROM resolution_dependencies d
         JOIN entity_versions v ON v.id = d.consumer_version_id
         LEFT JOIN paths p ON p.id = v.path_id
         WHERE d.snapshot_id = ?1",
    )?;
    let rows = stmt.query_map([snapshot.get()], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<Vec<u8>>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (consumer, raw, kind, key) = row?;
        let kind = match kind.as_str() {
            "name" => InputKind::Name,
            "module" => InputKind::Module,
            "file" => InputKind::File,
            "config" => InputKind::Config,
            other => return Err(Error::Corrupt(format!("unknown input kind {other:?}"))),
        };
        out.push((
            DependencyRecord {
                consumer,
                kind,
                key,
            },
            raw.map(|r| paths::raw_to_path(&r)),
        ));
    }
    Ok(out)
}

/// Edges of `snapshot` as write records (keys instead of ids), with the
/// path of each source entity.
pub fn edge_records(
    conn: &Connection,
    snapshot: SnapshotId,
) -> Result<Vec<(EdgeRecord, Option<PathBuf>)>> {
    let members = members(conn, snapshot)?;
    // Entity id → (key, path) for the snapshot's entity versions.
    let mut entity_keys: HashMap<i64, (String, Option<PathBuf>)> = HashMap::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT v.entity_id, v.key, p.raw FROM entity_versions v
             LEFT JOIN paths p ON p.id = v.path_id WHERE v.id = ?1",
        )?;
        for &version in &members.entities {
            let (id, key, raw): (i64, String, Option<Vec<u8>>) =
                stmt.query_row([version], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            entity_keys.insert(id, (key, raw.map(|r| paths::raw_to_path(&r))));
        }
    }
    let mut stmt = conn.prepare_cached(
        "SELECT e.kind, e.src_entity_id, e.dst_entity_id, e.dst_key, v.resolution, v.confidence,
                v.evidence, v.candidate_count, site.raw, v.site_start_byte, v.site_end_byte,
                v.site_line
         FROM edge_versions v
         JOIN edges e ON e.id = v.edge_id
         LEFT JOIN paths site ON site.id = v.site_path_id
         WHERE v.id = ?1",
    )?;
    let mut out = Vec::with_capacity(members.edges.len());
    for &version in &members.edges {
        let row = stmt.query_row([version], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, u32>(7)?,
                r.get::<_, Option<Vec<u8>>>(8)?,
                [
                    r.get::<_, Option<u32>>(9)?,
                    r.get::<_, Option<u32>>(10)?,
                    r.get::<_, Option<u32>>(11)?,
                ],
            ))
        })?;
        let (kind, src, dst, dst_key, resolution, confidence, evidence, count, site, span) = row;
        let corrupt = |what: &str| Error::Corrupt(format!("edge version {version}: {what}"));
        let (source, source_path) = entity_keys
            .get(&src)
            .cloned()
            .ok_or_else(|| corrupt("source not in snapshot"))?;
        let target = match (dst, dst_key) {
            (Some(dst), _) => EdgeTarget::Entity(
                entity_keys
                    .get(&dst)
                    .map(|(k, _)| k.clone())
                    .ok_or_else(|| corrupt("target not in snapshot"))?,
            ),
            (None, Some(key)) => EdgeTarget::Key(key),
            (None, None) => return Err(corrupt("no target")),
        };
        let site = match (site, span) {
            (Some(raw), [Some(start_byte), Some(end_byte), Some(start_line)]) => Some((
                paths::raw_to_path(&raw),
                Span {
                    start_byte,
                    end_byte,
                    start_line,
                    end_line: start_line,
                },
            )),
            _ => None,
        };
        out.push((
            EdgeRecord {
                kind: EdgeKind::parse(&kind).ok_or_else(|| corrupt("kind"))?,
                source,
                target,
                resolution: Resolution::parse(&resolution).ok_or_else(|| corrupt("resolution"))?,
                confidence: Confidence::parse(&confidence).ok_or_else(|| corrupt("confidence"))?,
                evidence,
                candidate_count: count,
                site,
            },
            source_path,
        ));
    }
    Ok(out)
}
