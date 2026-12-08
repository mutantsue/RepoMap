//! `repomap scan`.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::Result;
use repomap_core::scan::{FileEntry, ScanReport, SkipReason, Skipped};
use repomap_core::{CancellationToken, Diagnostic};
use repomap_engine::Engine;
use serde::Serialize;

use crate::args::{GlobalArgs, ScanArgs};
use crate::output::{Output, Report, human_bytes};

#[derive(Debug, Serialize)]
struct ScanData {
    root: PathBuf,
    files: usize,
    bytes: u64,
    languages: BTreeMap<String, usize>,
    skipped: BTreeMap<SkipReason, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_list: Option<Vec<FileEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped_list: Option<Vec<Skipped>>,
}

impl ScanData {
    fn new(report: ScanReport, args: &ScanArgs) -> Self {
        let languages = report
            .files_by_language()
            .into_iter()
            .map(|(lang, n)| (lang.map_or("other", |l| l.as_str()).to_owned(), n))
            .collect();
        Self {
            files: report.files.len(),
            bytes: report.total_bytes(),
            skipped: report.skipped_by_reason(),
            languages,
            root: report.root,
            file_list: args.list.then_some(report.files),
            skipped_list: args.show_skipped.then_some(report.skipped),
        }
    }
}

impl Report for ScanData {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "Root:   {}", self.root.display())?;
        writeln!(out, "Files:  {} ({})", self.files, human_bytes(self.bytes))?;
        if !self.languages.is_empty() {
            writeln!(out, "\nLanguages:")?;
            for (lang, count) in &self.languages {
                writeln!(out, "  {lang:<12} {count:>8}")?;
            }
        }
        if !self.skipped.is_empty() {
            writeln!(out, "\nSkipped:")?;
            for (reason, count) in &self.skipped {
                writeln!(out, "  {:<22} {count:>8}", reason.code())?;
            }
        }
        if let Some(files) = &self.file_list {
            writeln!(out, "\nAccepted files:")?;
            for file in files {
                let lang = file.language.map_or("-", |l| l.as_str());
                writeln!(
                    out,
                    "  {:<10} {:>10}  {}",
                    lang,
                    file.size,
                    file.path.display()
                )?;
            }
        }
        if let Some(skipped) = &self.skipped_list {
            writeln!(out, "\nSkipped paths:")?;
            for s in skipped {
                writeln!(out, "  {:<22} {}", s.reason.code(), s.path.display())?;
            }
        }
        Ok(())
    }
}

/// Runs `scan`.
pub fn run(
    engine: &Engine,
    args: &ScanArgs,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let root = repomap_engine::project::resolve_root(&args.path)?;
    let config = super::load_config(engine, Some(&root), global)?;
    let report = engine.scan(&root, &config, cancel)?;
    let diagnostics: Vec<Diagnostic> = report.skipped.iter().map(Skipped::to_diagnostic).collect();
    let data = ScanData::new(report, args);
    let truncated = false;
    out.emit("scan", &data, truncated, &diagnostics)?;
    Ok(crate::exit::completed(truncated))
}
