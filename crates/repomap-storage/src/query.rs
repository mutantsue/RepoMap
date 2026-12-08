//! Read access to the contents of a snapshot.

use std::path::PathBuf;

use repomap_core::{
    Confidence, ContentHash, EdgeId, EdgeKind, EntityId, EntityKind, Language, Resolution,
    SnapshotId, Span, SymbolKind, VersionId,
};
use rusqlite::Connection;

use crate::error::{Error, Result};
use crate::history::members;
use crate::paths;

/// An entity version as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEntity {
    /// Entity id (stable across snapshots).
    pub id: EntityId,
    /// Version id.
    pub version: VersionId,
    /// Identity key.
    pub key: String,
    /// Entity kind.
    pub kind: EntityKind,
    /// Language.
    pub language: Option<Language>,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// Symbol kind.
    pub symbol_kind: Option<SymbolKind>,
    /// Project-relative path.
    pub path: Option<PathBuf>,
    /// Containing entity.
    pub parent: Option<EntityId>,
    /// Source range.
    pub span: Option<Span>,
    /// Raw content hash (files).
    pub content_hash: Option<ContentHash>,
    /// Declaration fingerprint (symbols).
    pub decl_fingerprint: Option<ContentHash>,
    /// Body fingerprint (symbols).
    pub body_fingerprint: Option<ContentHash>,
    /// Metrics as stored (JSON), if any.
    pub metrics: Option<String>,
}

/// An edge version as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEdge {
    /// Edge id (stable across snapshots).
    pub id: EdgeId,
    /// Relationship kind.
    pub kind: EdgeKind,
    /// Source entity.
    pub source: EntityId,
    /// Destination entity, if any.
    pub target: Option<EntityId>,
    /// Destination key for external and unresolved targets.
    pub target_key: Option<String>,
    /// Resolution state.
    pub resolution: Resolution,
    /// Confidence grade.
    pub confidence: Confidence,
    /// Evidence text.
    pub evidence: String,
    /// Alternatives for candidate edges.
    pub candidate_count: u32,
    /// Observation line, if recorded.
    pub site_line: Option<u32>,
}

/// Everything visible in one snapshot.
#[derive(Debug, Clone, Default)]
pub struct SnapshotGraph {
    /// Entities, ordered by id.
    pub entities: Vec<StoredEntity>,
    /// Edges, ordered by id.
    pub edges: Vec<StoredEdge>,
}

fn parse_enum<T>(text: &str, parse: impl Fn(&str) -> Option<T>, what: &str) -> Result<T> {
    parse(text).ok_or_else(|| Error::Corrupt(format!("unknown {what} {text:?}")))
}

/// Loads the entities and edges of `snapshot`.
pub fn load_graph(conn: &Connection, snapshot: SnapshotId) -> Result<SnapshotGraph> {
    let members = members(conn, snapshot)?;
    let mut graph = SnapshotGraph::default();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT v.entity_id, v.key, e.kind, e.language, v.name, v.qualified_name,
                    v.symbol_kind, p.raw, v.parent_entity_id, v.start_byte, v.end_byte,
                    v.start_line, v.end_line, v.content_hash, v.decl_fingerprint,
                    v.body_fingerprint, v.metrics
             FROM entity_versions v
             JOIN entities e ON e.id = v.entity_id
             LEFT JOIN paths p ON p.id = v.path_id
             WHERE v.id = ?1",
        )?;
        for &version in &members.entities {
            let row = stmt.query_row([version], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<Vec<u8>>>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                    [
                        r.get::<_, Option<u32>>(9)?,
                        r.get::<_, Option<u32>>(10)?,
                        r.get::<_, Option<u32>>(11)?,
                        r.get::<_, Option<u32>>(12)?,
                    ],
                    [
                        r.get::<_, Option<Vec<u8>>>(13)?,
                        r.get::<_, Option<Vec<u8>>>(14)?,
                        r.get::<_, Option<Vec<u8>>>(15)?,
                    ],
                    r.get::<_, Option<String>>(16)?,
                ))
            })?;
            let (
                id,
                key,
                kind,
                language,
                name,
                qualified_name,
                symbol_kind,
                raw,
                parent,
                span,
                hashes,
                metrics,
            ) = row;
            let [content_hash, decl_fingerprint, body_fingerprint] = hashes.map(|h| {
                h.and_then(|b| <[u8; 32]>::try_from(b).ok())
                    .map(ContentHash::from_bytes)
            });
            let span = match span {
                [
                    Some(start_byte),
                    Some(end_byte),
                    Some(start_line),
                    Some(end_line),
                ] => Some(Span {
                    start_byte,
                    end_byte,
                    start_line,
                    end_line,
                }),
                _ => None,
            };
            graph.entities.push(StoredEntity {
                id: EntityId::new(id),
                version: VersionId::new(version),
                key,
                kind: parse_enum(&kind, EntityKind::parse, "entity kind")?,
                language: language.as_deref().and_then(Language::parse),
                name,
                qualified_name,
                symbol_kind: symbol_kind
                    .as_deref()
                    .map(|k| parse_enum(k, SymbolKind::parse, "symbol kind"))
                    .transpose()?,
                path: raw.map(|r| paths::raw_to_path(&r)),
                parent: parent.map(EntityId::new),
                span,
                content_hash,
                decl_fingerprint,
                body_fingerprint,
                metrics,
            });
        }
    }
    {
        let mut stmt = conn.prepare_cached(
            "SELECT e.id, e.kind, e.src_entity_id, e.dst_entity_id, e.dst_key, v.resolution,
                    v.confidence, v.evidence, v.candidate_count, v.site_line
             FROM edge_versions v JOIN edges e ON e.id = v.edge_id
             WHERE v.id = ?1",
        )?;
        for &version in &members.edges {
            let row = stmt.query_row([version], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, u32>(8)?,
                    r.get::<_, Option<u32>>(9)?,
                ))
            })?;
            let (id, kind, src, dst, dst_key, resolution, confidence, evidence, count, line) = row;
            graph.edges.push(StoredEdge {
                id: EdgeId::new(id),
                kind: parse_enum(&kind, EdgeKind::parse, "edge kind")?,
                source: EntityId::new(src),
                target: dst.map(EntityId::new),
                target_key: dst_key,
                resolution: parse_enum(&resolution, Resolution::parse, "resolution")?,
                confidence: parse_enum(&confidence, Confidence::parse, "confidence")?,
                evidence,
                candidate_count: count,
                site_line: line,
            });
        }
    }
    graph.entities.sort_by_key(|e| e.id);
    graph.edges.sort_by_key(|e| e.id);
    Ok(graph)
}
