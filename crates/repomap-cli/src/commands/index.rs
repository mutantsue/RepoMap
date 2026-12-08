//! `repomap index`.

use std::io::{self, IsTerminal, Write};
use std::sync::Mutex;

use anyhow::Result;
use repomap_core::CancellationToken;
use repomap_engine::{Engine, IndexReport, Progress};

use crate::args::{GlobalArgs, PathArg};
use crate::output::{Output, Report};

impl Report for IndexReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "Indexed {} files ({} parsed) in {} ms",
            self.files, self.parsed, self.elapsed_ms
        )?;
        let parent = self
            .parent
            .map(|p| format!(" (parent snap:{p})"))
            .unwrap_or_default();
        writeln!(out, "Snapshot:   snap:{}{parent}", self.snapshot)?;
        writeln!(
            out,
            "Entities:   +{} -{} ={}",
            self.entities.added, self.entities.removed, self.entities.unchanged
        )?;
        writeln!(
            out,
            "Edges:      +{} -{} ={}",
            self.edges.added, self.edges.removed, self.edges.unchanged
        )?;
        let r = &self.resolution;
        writeln!(
            out,
            "References: {} resolved, {} candidates, {} unresolved, {} external",
            r.resolved, r.candidates, r.unresolved, r.external
        )?;
        if let Some(inc) = &self.incremental {
            writeln!(
                out,
                "Changes:    {} added, {} modified, {} deleted; {} parsed, {} from cache, {} re-resolved",
                inc.added, inc.modified, inc.deleted, inc.reparsed, inc.cached, inc.reresolved
            )?;
            if let Some(reason) = &inc.escalation {
                writeln!(out, "Note:       re-resolved every file ({reason})")?;
            }
        }
        let moves: Vec<String> = [
            "MODIFIED",
            "RENAMED",
            "MOVED",
            "SPLIT",
            "MERGED",
            "AMBIGUOUS",
        ]
        .iter()
        .filter_map(|r| {
            self.lineage
                .get(*r)
                .map(|n| format!("{n} {}", r.to_lowercase()))
        })
        .collect();
        if !moves.is_empty() {
            writeln!(out, "Lineage:    {}", moves.join(", "))?;
        }
        if !self.languages.is_empty() {
            let langs: Vec<String> = self
                .languages
                .iter()
                .map(|(l, n)| format!("{l} {n}"))
                .collect();
            writeln!(out, "Languages:  {}", langs.join(", "))?;
        }
        Ok(())
    }
}

/// Runs `index`.
pub fn run(
    engine: &Engine,
    args: &PathArg,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
    incremental: bool,
) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let show_progress = !global.quiet && io::stderr().is_terminal();
    let last = Mutex::new(String::new());
    let progress = |p: Progress| {
        if !show_progress {
            return;
        }
        let line = match p {
            Progress::Scanning => "scanning".to_owned(),
            Progress::Parsing { done, total } => format!("parsing {done}/{total}"),
            Progress::Resolving => "resolving".to_owned(),
            Progress::Writing => "writing snapshot".to_owned(),
        };
        if let Ok(mut last) = last.lock()
            && *last != line
        {
            eprint!("\r\x1b[2K{line}");
            *last = line;
        }
    };
    let result = if incremental {
        engine.update(&args.path, &config, cancel, &progress)
    } else {
        engine.index(&args.path, &config, cancel, &progress)
    };
    if show_progress {
        eprint!("\r\x1b[2K");
    }
    let report = result?;
    out.emit(
        if incremental { "update" } else { "index" },
        &report,
        false,
        &[],
    )?;
    Ok(crate::exit::OK)
}
