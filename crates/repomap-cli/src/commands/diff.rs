//! `repomap diff` and `repomap history`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_core::{CancellationToken, Diagnostic};
use repomap_engine::{DiffReport, DiffRequest, Engine, HistoryReport, SnapshotRef};
use repomap_history::diff::{Change, SourceState};

use crate::args::{DiffArgs, GlobalArgs, HistoryArgs};
use crate::output::{Output, Report};

pub(crate) fn describe(r: &SnapshotRef) -> String {
    let mut parts = vec![r.kind.as_str().to_owned()];
    if let Some(oid) = &r.git_commit {
        parts.push(oid.chars().take(12).collect());
    }
    format!("{} = snap:{} ({})", r.revision, r.snapshot, parts.join(" "))
}

fn change(c: Change) -> &'static str {
    match c {
        Change::Added => "added",
        Change::Removed => "removed",
        Change::Modified => "modified",
        Change::Renamed => "renamed",
        Change::Moved => "moved",
    }
}

fn path(p: &std::path::Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

impl Report for DiffReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        for (i, entry) in self.diffs.iter().enumerate() {
            if i > 0 {
                writeln!(out)?;
            }
            writeln!(out, "From {}", describe(&entry.from))?;
            writeln!(out, "To   {}", describe(&entry.to))?;
            let d = &entry.diff;
            writeln!(
                out,
                "Files +{} -{} ~{}   Symbols +{} -{} ~{}   Relationships +{} -{}",
                d.file_counts.added,
                d.file_counts.removed,
                d.file_counts.changed,
                d.symbol_counts.added,
                d.symbol_counts.removed,
                d.symbol_counts.changed,
                d.edge_counts.added,
                d.edge_counts.removed
            )?;
            if !d.files.is_empty() {
                writeln!(out, "\nFiles")?;
            }
            for f in &d.files {
                let from = f
                    .old_path
                    .as_ref()
                    .map(|p| format!(" (from {})", path(p)))
                    .unwrap_or_default();
                let lines = match f.source {
                    SourceState::Compared => {
                        let ranges: Vec<String> = f
                            .hunks
                            .iter()
                            .map(|h| match h.new_lines {
                                0 => format!("-{}", h.old_start),
                                1 => format!("{}", h.new_start),
                                n => format!("{}-{}", h.new_start, h.new_start + n - 1),
                            })
                            .collect();
                        format!("  lines {}", ranges.join(","))
                    }
                    SourceState::NotAvailable => "  source not available".to_owned(),
                    SourceState::NotNeeded => String::new(),
                };
                writeln!(
                    out,
                    "  {:<9} {}{from}{lines}",
                    change(f.change),
                    path(&f.path)
                )?;
            }
            if !d.symbols.is_empty() {
                writeln!(out, "\nSymbols")?;
            }
            for s in &d.symbols {
                let mut notes = Vec::new();
                if let Some(old) = &s.old_qualified_name {
                    notes.push(format!("was {old}"));
                }
                if let Some(old) = &s.old_path {
                    notes.push(format!("from {}", path(old)));
                }
                if s.signature_changed {
                    notes.push("signature".to_owned());
                }
                if s.body_changed {
                    notes.push("body".to_owned());
                }
                let place = s.path.as_deref().map(path).unwrap_or_default();
                let lines = s
                    .lines
                    .map(|(a, b)| format!(":{a}-{b}"))
                    .unwrap_or_default();
                let notes = if notes.is_empty() {
                    String::new()
                } else {
                    format!("  [{}]", notes.join(", "))
                };
                writeln!(
                    out,
                    "  {:<9} {}  {place}{lines}{notes}",
                    change(s.change),
                    s.qualified_name
                )?;
            }
            if !d.edges.is_empty() {
                writeln!(out, "\nRelationships")?;
            }
            for e in &d.edges {
                let sign = if e.change == Change::Added { '+' } else { '-' };
                writeln!(out, "  {sign} {} {} -> {}", e.kind, e.source, e.target)?;
            }
        }
        Ok(())
    }
}

/// Runs `diff`.
pub fn run(
    engine: &Engine,
    args: &DiffArgs,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let request = DiffRequest {
        from: args.from.clone(),
        to: args.to.clone(),
        parents: args.parents,
    };
    let report = engine.diff(&args.path, &config, &request, cancel)?;
    let mut notes = Vec::new();
    let mut seen = Vec::new();
    for entry in &report.diffs {
        for r in [&entry.from, &entry.to] {
            if r.analyzed_now
                && r.kind == repomap_core::SnapshotKind::GitCommit
                && !seen.contains(&r.snapshot)
            {
                seen.push(r.snapshot);
                notes.push(Diagnostic::info(
                    "analyzed-on-demand",
                    format!(
                        "{} had not been analyzed; analyzed it from Git objects",
                        r.revision
                    ),
                ));
            }
        }
        if entry
            .diff
            .files
            .iter()
            .any(|f| f.source == SourceState::NotAvailable)
        {
            notes.push(Diagnostic::info(
                "source-not-available",
                "some past file contents are no longer available; their line changes are omitted",
            ));
        }
    }
    out.emit("diff", &report, false, &notes)?;
    Ok(crate::exit::OK)
}

impl Report for HistoryReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        let place = self.path.as_deref().map(path).unwrap_or_default();
        writeln!(out, "{} (id:{})  {place}", self.qualified_name, self.entity)?;
        if self.names.len() > 1 {
            writeln!(out, "Names:   {}", self.names.join(" -> "))?;
        }
        if self.paths.len() > 1 {
            let paths: Vec<String> = self.paths.iter().map(|p| path(p)).collect();
            writeln!(out, "Files:   {}", paths.join(" -> "))?;
        }
        writeln!(out)?;
        for e in &self.entries {
            let commit = e
                .git_commit
                .as_deref()
                .map(|c| format!(" {}", &c[..c.len().min(12)]))
                .unwrap_or_default();
            let lines = e
                .lines
                .map(|(a, b)| format!(":{a}-{b}"))
                .unwrap_or_default();
            let file = e.path.as_deref().map(path).unwrap_or_default();
            writeln!(
                out,
                "  snap:{:<5} {:<10}{commit:<13}  {:<9} {}  {file}{lines}",
                e.snapshot,
                e.kind.as_str(),
                e.change,
                e.qualified_name
            )?;
        }
        if !self.related.is_empty() {
            writeln!(out, "\nRelated")?;
            for r in &self.related {
                let file = r.path.as_deref().map(path).unwrap_or_default();
                writeln!(
                    out,
                    "  {} {} id:{} {}  {file}  ({}, snap:{}: {})",
                    r.direction,
                    r.relation,
                    r.entity,
                    r.qualified_name,
                    r.confidence,
                    r.snapshot,
                    r.evidence
                )?;
            }
        }
        Ok(())
    }
}

/// Runs `history`.
pub fn history(engine: &Engine, args: &HistoryArgs, out: &mut Output) -> Result<u8> {
    let report = engine.history(&args.path, &args.symbol)?;
    out.emit("history", &report, false, &[])?;
    Ok(crate::exit::OK)
}
