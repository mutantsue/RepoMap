//! `repomap impact` and `repomap cycles`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_core::{Budget, CancellationToken, EdgeKind};
use repomap_engine::impact::ImpactEntry;
use repomap_engine::{
    CyclesReport, CyclesRequest, Engine, GraphLevel, ImpactReport, ImpactRequest, Target,
};

use crate::args::{CyclesArgs, ImpactArgs, Level, Relation};
use crate::output::{Output, Report};

/// Converts the command-line filter.
pub fn kinds(relations: &[Relation]) -> Vec<EdgeKind> {
    relations
        .iter()
        .map(|r| match r {
            Relation::Calls => EdgeKind::Calls,
            Relation::References => EdgeKind::References,
            Relation::Imports => EdgeKind::Imports,
            Relation::Exports => EdgeKind::Exports,
            Relation::Inherits => EdgeKind::Inherits,
            Relation::Implements => EdgeKind::Implements,
            Relation::DependsOn => EdgeKind::DependsOn,
        })
        .collect()
}

/// Converts the command-line level.
pub fn level(level: Level) -> GraphLevel {
    match level {
        Level::Symbol => GraphLevel::Symbol,
        Level::File => GraphLevel::File,
        Level::Module => GraphLevel::Module,
        Level::Package => GraphLevel::Package,
    }
}

fn write_entries(out: &mut dyn Write, title: &str, entries: &[ImpactEntry]) -> io::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    writeln!(out, "\n{title} ({})", entries.len())?;
    for e in entries {
        let mut notes = Vec::new();
        if e.confidence != "exact" {
            notes.push(format!("{} confidence", e.confidence));
        }
        if e.candidate {
            notes.push("candidate".to_owned());
        }
        if e.previous {
            notes.push("relationship broken in this snapshot".to_owned());
        }
        let notes = if notes.is_empty() {
            String::new()
        } else {
            format!("  [{}]", notes.join(", "))
        };
        writeln!(out, "  {}{notes}", e.entity.label())?;
        let via: Vec<String> = e
            .evidence
            .iter()
            .map(|h| format!("{} {}", h.kind, h.target))
            .collect();
        writeln!(out, "      via {}", via.join(" -> "))?;
    }
    Ok(())
}

impl Report for ImpactReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        write!(
            out,
            "Impact of {} in snap:{}",
            self.target.label(),
            self.snapshot
        )?;
        if self.target_removed {
            write!(
                out,
                " (removed; using snap:{})",
                self.previous.unwrap_or_default()
            )?;
        }
        writeln!(out)?;
        writeln!(
            out,
            "{} direct, {} indirect, {} files, {} tests",
            self.direct.len(),
            self.indirect.len(),
            self.files.len(),
            self.tests.len()
        )?;
        write_entries(out, "Direct", &self.direct)?;
        write_entries(out, "Indirect", &self.indirect)?;
        if !self.files.is_empty() {
            writeln!(out, "\nFiles")?;
            for f in &self.files {
                let test = if f.test { "  (test)" } else { "" };
                writeln!(
                    out,
                    "  {}  depth {}, {} entities{test}",
                    f.path, f.depth, f.entities
                )?;
            }
        }
        if !self.tests.is_empty() {
            writeln!(out, "\nRelated tests")?;
            for t in &self.tests {
                let what = t
                    .symbol
                    .as_deref()
                    .map(|s| format!("  {s}"))
                    .unwrap_or_default();
                let why = match t.reason {
                    "depends" => format!("depends at depth {}", t.depth.unwrap_or_default()),
                    _ => "file name matches".to_owned(),
                };
                writeln!(out, "  {}{what}  ({why})", t.path)?;
            }
        }
        if self.unresolved > 0 {
            writeln!(
                out,
                "\n{} unresolved or external references in affected code may hide more impact",
                self.unresolved
            )?;
        }
        if let Some(reason) = self.truncated {
            writeln!(out, "\nStopped early: {reason}")?;
        }
        Ok(())
    }
}

impl Report for CyclesReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "{} cycle groups in snap:{} ({} nodes, {} edges)",
            self.groups.len(),
            self.snapshot,
            self.nodes,
            self.edges
        )?;
        for (i, g) in self.groups.iter().enumerate() {
            writeln!(out, "\n#{} {} nodes", i + 1, g.nodes.len())?;
            for node in &g.nodes {
                writeln!(out, "  {node}")?;
            }
            writeln!(out, "  cycle: {}", g.example.join(" -> "))?;
            let weakest: Vec<String> = g
                .weakest
                .iter()
                .take(5)
                .map(|e| format!("{} -> {} ({})", e.source, e.target, e.weight))
                .collect();
            let more = match g.weakest.len().saturating_sub(5) {
                0 => String::new(),
                n => format!(", and {n} more"),
            };
            writeln!(out, "  lightest edges: {}{more}", weakest.join(", "))?;
        }
        Ok(())
    }
}

/// Runs `impact`.
pub fn run(
    engine: &Engine,
    args: &ImpactArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let target = match (&args.file, &args.symbol) {
        (Some(file), _) => Target::File(file.clone()),
        (None, Some(symbol)) => Target::Symbol(symbol.clone()),
        (None, None) => unreachable!("clap requires a target"),
    };
    let request = ImpactRequest {
        target,
        kinds: kinds(&args.kinds),
        include_previous: !args.no_previous,
    };
    let budget = Budget::default()
        .with_depth(args.depth)
        .with_nodes(args.max_nodes)
        .with_cancel(cancel.clone());
    let report = engine.impact(&args.path, &request, &budget)?;
    let truncated = report.truncated.is_some();
    out.emit("impact", &report, truncated, &[])?;
    Ok(crate::exit::completed(truncated))
}

/// Runs `cycles`.
pub fn cycles(engine: &Engine, args: &CyclesArgs, out: &mut Output) -> Result<u8> {
    let request = CyclesRequest {
        level: level(args.level),
        kinds: kinds(&args.kinds),
        include_candidates: args.include_candidates,
    };
    let report = engine.cycles(&args.path, &request)?;
    out.emit("cycles", &report, false, &[])?;
    Ok(0)
}
