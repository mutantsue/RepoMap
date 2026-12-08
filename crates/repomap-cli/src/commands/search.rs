//! `repomap search`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_core::{Budget, CancellationToken, Diagnostic};
use repomap_engine::{CodeSearchReport, Engine, SearchReport, SearchRequest};

use crate::args::SearchArgs;
use crate::output::{Output, Report};

impl Report for SearchReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        let shown = self.results.len();
        if self.total == 0 {
            writeln!(
                out,
                "No matches for `{}` in snap:{}",
                self.query, self.snapshot
            )?;
            return Ok(());
        }
        writeln!(
            out,
            "{} matches for `{}` in snap:{} (showing {}-{})",
            self.total,
            self.query,
            self.snapshot,
            self.offset + 1,
            self.offset + shown
        )?;
        let width = self.results.iter().map(|r| r.kind.len()).max().unwrap_or(0);
        for r in &self.results {
            let location = match r.line {
                Some(line) if r.kind != "file" => format!("{}:{line}", r.path),
                _ => r.path.clone(),
            };
            let name = if r.kind == "file" {
                &r.path
            } else {
                &r.qualified_name
            };
            if r.kind == "file" {
                writeln!(out, "  {:width$}  {name}", r.kind)?;
            } else {
                writeln!(out, "  {:width$}  {name}  {location}", r.kind)?;
            }
        }
        if self.offset + shown < self.total {
            writeln!(out, "\nMore results: --offset {}", self.offset + shown)?;
        }
        Ok(())
    }
}

impl Report for CodeSearchReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "{} lines containing `{}` in {} files of snap:{}{}",
            self.matches.len(),
            self.query,
            self.files,
            self.snapshot,
            if self.case_sensitive {
                " (case-sensitive)"
            } else {
                ""
            }
        )?;
        for m in &self.matches {
            writeln!(out, "  {}:{}:{}  {}", m.path, m.line, m.column, m.text)?;
        }
        if let Some(reason) = self.truncated {
            writeln!(out, "\nStopped early: {reason}")?;
        }
        Ok(())
    }
}

/// Runs `search`.
pub fn run(
    engine: &Engine,
    args: &SearchArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    if args.code {
        let budget = Budget::default()
            .with_paths(args.limit)
            .with_cancel(cancel.clone());
        let report = engine.search_code(&args.path, &args.query, &budget)?;
        let skipped = report.changed_since_snapshot.len();
        let diagnostics: Vec<Diagnostic> = if skipped > 0 {
            vec![Diagnostic::warning(
                "changed-since-snapshot",
                format!(
                    "skipped {skipped} files that changed after the snapshot (first: {}); \
                     run `repomap update` to search them",
                    report.changed_since_snapshot[0]
                ),
            )]
        } else {
            Vec::new()
        };
        let truncated = report.truncated.is_some();
        out.emit("search", &report, truncated, &diagnostics)?;
        return Ok(crate::exit::completed(truncated));
    }
    let request = SearchRequest {
        text: args.query.clone(),
        kinds: args.kinds.iter().map(|k| k.trim().to_lowercase()).collect(),
        limit: args.limit,
        offset: args.offset,
    };
    let report = engine.search(&args.path, &request)?;
    let diagnostics = if report.stale {
        vec![Diagnostic::warning(
            "search-index-stale",
            "the search index describes an older snapshot and could not be rebuilt \
             because the project is busy; results may be outdated",
        )]
    } else {
        Vec::new()
    };
    out.emit("search", &report, report.stale, &diagnostics)?;
    Ok(0)
}
