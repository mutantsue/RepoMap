//! Search over the current snapshot: names and paths through the full-text
//! index, and literal code search in the files the snapshot analyzed.

use std::path::Path;

use repomap_core::{Budget, ContentHash, SnapshotId, Truncation};
use repomap_storage::paths::display_path;
use repomap_storage::{ProjectStore, SearchQuery};
use serde::Serialize;

use crate::error::Result;

/// What to search for.
#[derive(Debug, Clone)]
pub struct SearchRequest {
    /// Free text.
    pub text: String,
    /// Only these kinds (`file`, `function`, `class`, ...).
    pub kinds: Vec<String>,
    /// Page size.
    pub limit: usize,
    /// Results to skip.
    pub offset: usize,
}

/// One result.
#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    /// Entity id.
    pub entity: i64,
    /// `file` or the symbol kind.
    pub kind: String,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// Project-relative path.
    pub path: String,
    /// Declaration line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Relevance (higher is better).
    pub score: f64,
}

/// Result of a name and path search.
#[derive(Debug, Clone, Serialize)]
pub struct SearchReport {
    /// Snapshot searched.
    pub snapshot: i64,
    /// The query.
    pub query: String,
    /// Matches in total.
    pub total: usize,
    /// Offset of the first result.
    pub offset: usize,
    /// The page.
    pub results: Vec<SearchResult>,
    /// The index had to be rebuilt for the current snapshot first.
    pub rebuilt: bool,
    /// The index describes an older snapshot and could not be rebuilt now
    /// (another process holds the writer lock); results may be outdated.
    pub stale: bool,
}

/// Searches names, qualified names, identifier words, and paths. A stale
/// index is rebuilt first when the writer lock is free.
pub fn names(
    store: &ProjectStore,
    snapshot: SnapshotId,
    request: &SearchRequest,
) -> Result<SearchReport> {
    let mut conn = store.open_reader()?;
    let mut rebuilt = false;
    let mut stale = false;
    if !repomap_storage::search_is_current(&conn, snapshot)? {
        match store.open_writer() {
            Ok(mut writer) => {
                writer.rebuild_search(snapshot)?;
                drop(writer);
                conn = store.open_reader()?;
                rebuilt = true;
            }
            Err(repomap_storage::Error::Locked(_)) => stale = true,
            Err(e) => return Err(e.into()),
        }
    }
    let page = repomap_storage::search(
        &conn,
        &SearchQuery {
            text: request.text.clone(),
            kinds: request.kinds.clone(),
            limit: request.limit,
            offset: request.offset,
        },
    )?;
    Ok(SearchReport {
        snapshot: snapshot.get(),
        query: request.text.clone(),
        total: page.total,
        offset: request.offset,
        results: page
            .hits
            .into_iter()
            .map(|h| SearchResult {
                entity: h.entity.get(),
                kind: h.kind,
                name: h.name,
                qualified_name: h.qualified_name,
                path: h.path,
                line: h.line,
                score: (h.score * 1000.0).round() / 1000.0,
            })
            .collect(),
        rebuilt,
        stale,
    })
}

/// A line containing the searched text.
#[derive(Debug, Clone, Serialize)]
pub struct CodeMatch {
    /// Project-relative path.
    pub path: String,
    /// Line number (1-based).
    pub line: usize,
    /// Column (1-based, in characters).
    pub column: usize,
    /// The line, trimmed and shortened.
    pub text: String,
}

/// Result of a code search.
#[derive(Debug, Clone, Serialize)]
pub struct CodeSearchReport {
    /// Snapshot whose files were searched.
    pub snapshot: i64,
    /// The text searched for.
    pub query: String,
    /// Whether case mattered (it does when the query has capitals).
    pub case_sensitive: bool,
    /// Files searched.
    pub files: usize,
    /// Matching lines, by path and line.
    pub matches: Vec<CodeMatch>,
    /// Files that changed on disk since the snapshot and were skipped, so
    /// that results always describe the snapshot.
    pub changed_since_snapshot: Vec<String>,
    /// Why the search stopped early, if it did.
    pub truncated: Option<Truncation>,
}

fn shorten(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= 200 {
        return trimmed.to_owned();
    }
    let mut short: String = trimmed.chars().take(199).collect();
    short.push('…');
    short
}

/// Searches the text of the snapshot's files for `text`. Files are read from
/// disk and skipped when their content no longer matches the snapshot.
/// `budget.max_paths` bounds the number of matches.
pub fn code(
    conn: &rusqlite::Connection,
    root: &Path,
    snapshot: SnapshotId,
    text: &str,
    budget: &Budget,
) -> Result<CodeSearchReport> {
    let case_sensitive = text.chars().any(char::is_uppercase);
    let needle = if case_sensitive {
        text.to_owned()
    } else {
        text.to_lowercase()
    };
    let mut states: Vec<_> = repomap_storage::cache::file_states(conn, snapshot)?
        .into_values()
        .collect();
    states.sort_by(|a, b| a.path.cmp(&b.path));
    let mut report = CodeSearchReport {
        snapshot: snapshot.get(),
        query: text.to_owned(),
        case_sensitive,
        files: 0,
        matches: Vec::new(),
        changed_since_snapshot: Vec::new(),
        truncated: None,
    };
    if needle.is_empty() {
        return Ok(report);
    }
    'files: for state in states {
        if let Some(reason) = budget.interrupted() {
            report.truncated = Some(reason);
            break;
        }
        let Ok(bytes) = std::fs::read(root.join(&state.path)) else {
            report
                .changed_since_snapshot
                .push(display_path(&state.path));
            continue;
        };
        if ContentHash::of(&bytes) != state.content_hash {
            report
                .changed_since_snapshot
                .push(display_path(&state.path));
            continue;
        }
        report.files += 1;
        let source = repomap_core::SourceText::from_bytes(&bytes);
        for (i, line) in source.text.lines().enumerate() {
            let haystack = if case_sensitive {
                std::borrow::Cow::Borrowed(line)
            } else {
                std::borrow::Cow::Owned(line.to_lowercase())
            };
            let Some(at) = haystack.find(&needle) else {
                continue;
            };
            if report.matches.len() >= budget.max_paths {
                report.truncated = Some(Truncation::Paths);
                break 'files;
            }
            report.matches.push(CodeMatch {
                path: display_path(&state.path),
                line: i + 1,
                column: haystack[..at].chars().count() + 1,
                text: shorten(line),
            });
        }
    }
    Ok(report)
}
