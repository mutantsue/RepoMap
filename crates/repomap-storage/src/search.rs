//! Full-text search over the current snapshot's files and symbols.
//!
//! The documents are rebuilt in the same transaction that publishes a
//! snapshot, and `search_state` records which snapshot generation they
//! describe. Readers compare it with the current snapshot to detect a stale
//! index (after a crash or a schema upgrade) instead of serving results
//! for the wrong snapshot.

use repomap_core::{EntityId, SnapshotId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::error::Result;
use crate::history::Members;

/// Which snapshot the search documents describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchState {
    /// Generation of the indexed snapshot (0 when nothing is indexed).
    pub generation: i64,
    /// The indexed snapshot.
    pub snapshot: Option<SnapshotId>,
}

/// Reads the search state.
pub fn search_state(conn: &Connection) -> Result<SearchState> {
    let (generation, snapshot): (i64, Option<i64>) = conn.query_row(
        "SELECT generation, snapshot_id FROM search_state WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(SearchState {
        generation,
        snapshot: snapshot.map(SnapshotId::new),
    })
}

/// Whether the documents describe `snapshot` as it was published.
pub fn search_is_current(conn: &Connection, snapshot: SnapshotId) -> Result<bool> {
    let generation: Option<i64> = conn
        .query_row(
            "SELECT generation FROM snapshots WHERE id = ?1",
            [snapshot.get()],
            |r| r.get(0),
        )
        .optional()?;
    let state = search_state(conn)?;
    Ok(state.snapshot == Some(snapshot) && Some(state.generation) == generation)
}

/// Splits identifiers into lowercase words at `_`, `.`, `::`, `/`, case
/// changes (`AuthService` → `auth service`, `HTTPServer` → `http server`),
/// and letter/digit boundaries.
pub fn identifier_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for part in text.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = part.chars().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let (prev, cur) = (chars[i - 1], chars[i]);
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_lowercase());
            let boundary = (prev.is_lowercase() && cur.is_uppercase())
                || (prev.is_uppercase() && cur.is_uppercase() && next_lower)
                || (prev.is_alphabetic() && cur.is_numeric())
                || (prev.is_numeric() && cur.is_alphabetic());
            if boundary {
                words.push(chars[start..i].iter().collect::<String>().to_lowercase());
                start = i;
            }
        }
        if start < chars.len() {
            words.push(chars[start..].iter().collect::<String>().to_lowercase());
        }
    }
    words.retain(|w| !w.is_empty());
    words
}

/// Builds a safe FTS5 expression from free text: every word becomes a
/// quoted prefix term, and all terms must match in the name, qualified
/// name, path, or identifier words. Returns `None` when nothing is left.
pub fn fts_query(text: &str) -> Option<String> {
    let terms: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{}\"*", t.to_lowercase()))
        .collect();
    if terms.is_empty() {
        return None;
    }
    Some(format!(
        "{{name qualified_name path terms}} : ({})",
        terms.join(" AND ")
    ))
}

/// A search request.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    /// Free text.
    pub text: String,
    /// Only these kinds (`file`, `function`, `class`, ...); all when empty.
    pub kinds: Vec<String>,
    /// Page size.
    pub limit: usize,
    /// Results to skip.
    pub offset: usize,
}

/// One result.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    /// Entity id.
    pub entity: EntityId,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// Display path.
    pub path: String,
    /// `file` or the symbol kind.
    pub kind: String,
    /// Declaration line.
    pub line: Option<u32>,
    /// Relevance (higher is better).
    pub score: f64,
}

/// One page of results.
#[derive(Debug, Clone, Default)]
pub struct SearchPage {
    /// Matches in total.
    pub total: usize,
    /// The requested page.
    pub hits: Vec<SearchHit>,
}

/// Runs a search. Exact name matches rank first, then BM25 relevance with
/// names weighted above identifier words, qualified names, and paths.
pub fn search(conn: &Connection, query: &SearchQuery) -> Result<SearchPage> {
    let Some(expr) = fts_query(&query.text) else {
        return Ok(SearchPage::default());
    };
    let kinds = if query.kinds.is_empty() {
        String::new()
    } else {
        let marks: Vec<String> = (0..query.kinds.len())
            .map(|i| format!("?{}", i + 3))
            .collect();
        format!(" AND kind IN ({})", marks.join(", "))
    };
    let mut values: Vec<rusqlite::types::Value> =
        vec![expr.into(), query.text.to_lowercase().into()];
    values.extend(query.kinds.iter().map(|k| k.clone().into()));

    let total: i64 = conn.query_row(
        &format!("SELECT count(*) FROM search_docs WHERE search_docs MATCH ?1 AND ?2 = ?2{kinds}"),
        rusqlite::params_from_iter(values.iter()),
        |r| r.get(0),
    )?;
    let sql = format!(
        "SELECT entity_id, name, qualified_name, path, kind, line,
                bm25(search_docs, 10.0, 3.0, 2.0, 0.0, 5.0) AS rank
         FROM search_docs
         WHERE search_docs MATCH ?1{kinds}
         ORDER BY (lower(name) = ?2) DESC, (lower(qualified_name) = ?2) DESC, rank, path, name
         LIMIT {} OFFSET {}",
        query.limit.min(i64::MAX as usize),
        query.offset.min(i64::MAX as usize)
    );
    let mut stmt = conn.prepare(&sql)?;
    let hits = stmt
        .query_map(rusqlite::params_from_iter(values.iter()), |r| {
            Ok(SearchHit {
                entity: EntityId::new(r.get(0)?),
                name: r.get(1)?,
                qualified_name: r.get(2)?,
                path: r.get(3)?,
                kind: r.get(4)?,
                line: r
                    .get::<_, Option<i64>>(5)?
                    .and_then(|l| u32::try_from(l).ok()),
                score: -r.get::<_, f64>(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(SearchPage {
        total: usize::try_from(total).unwrap_or(0),
        hits,
    })
}

/// Replaces the search documents with the entities of `snapshot`.
pub(crate) fn rebuild(
    tx: &Transaction<'_>,
    snapshot: i64,
    generation: i64,
    members: &Members,
) -> Result<()> {
    tx.execute("DELETE FROM search_docs", [])?;
    let mut select = tx.prepare_cached(
        "SELECT v.entity_id, v.name, v.qualified_name, IFNULL(p.display, ''),
                IFNULL(v.symbol_kind, e.kind), v.start_line
         FROM entity_versions v
         JOIN entities e ON e.id = v.entity_id
         LEFT JOIN paths p ON p.id = v.path_id
         WHERE v.id = ?1",
    )?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO search_docs (name, qualified_name, path, kind, terms, entity_id, line)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for version in &members.entities {
        let (entity, name, qualified, path, kind, line): (
            i64,
            String,
            String,
            String,
            String,
            Option<i64>,
        ) = select.query_row([version], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?;
        let terms = identifier_words(&qualified).join(" ");
        insert.execute(params![name, qualified, path, kind, terms, entity, line])?;
    }
    tx.execute(
        "UPDATE search_state SET generation = ?1, snapshot_id = ?2 WHERE id = 1",
        params![generation, snapshot],
    )?;
    Ok(())
}

impl crate::project::Writer {
    /// Rebuilds the search documents for `snapshot` (normally the current
    /// one) and records its generation.
    pub fn rebuild_search(&mut self, snapshot: SnapshotId) -> Result<()> {
        let tx = self.conn.transaction()?;
        let generation: i64 = tx.query_row(
            "SELECT generation FROM snapshots WHERE id = ?1 AND status = 'complete'",
            [snapshot.get()],
            |r| r.get(0),
        )?;
        let members = crate::history::members(&tx, snapshot)?;
        rebuild(&tx, snapshot.get(), generation, &members)?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(identifier_words("AuthService"), ["auth", "service"]);
        assert_eq!(
            identifier_words("HTTPServer2Go"),
            ["http", "server", "2", "go"]
        );
        assert_eq!(
            identifier_words("app.auth::load_graph"),
            ["app", "auth", "load", "graph"]
        );
        assert!(identifier_words("::").is_empty());
    }

    #[test]
    fn queries_are_escaped() {
        assert_eq!(
            fts_query("auth Serv").as_deref(),
            Some("{name qualified_name path terms} : (\"auth\"* AND \"serv\"*)")
        );
        assert_eq!(
            fts_query("a\"b OR c*").as_deref(),
            Some("{name qualified_name path terms} : (\"a\"* AND \"b\"* AND \"or\"* AND \"c\"*)")
        );
        assert_eq!(fts_query("  ::  "), None);
    }
}
