//! `repomap doctor`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_engine::Engine;
use repomap_engine::doctor::{CheckStatus, DoctorReport};

use crate::output::{Output, Report};

impl Report for DoctorReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "RepoMap {} ({})", self.version, self.platform)?;
        writeln!(out)?;
        for check in &self.checks {
            let mark = match check.status {
                CheckStatus::Ok => "ok  ",
                CheckStatus::Warn => "warn",
                CheckStatus::Fail => "FAIL",
            };
            writeln!(out, "[{mark}] {:<20} {}", check.name, check.detail)?;
        }
        writeln!(out, "\nLanguages (available / target):")?;
        for lang in &self.languages {
            writeln!(
                out,
                "  {:<12} {:<3} {} / {}",
                lang.language, lang.priority, lang.available_level, lang.target_level
            )?;
        }
        Ok(())
    }
}

/// Runs `doctor`.
pub fn run(engine: &Engine, out: &mut Output) -> Result<u8> {
    let report = engine.doctor();
    out.emit("doctor", &report, false, &[])?;
    Ok(if report.healthy() {
        crate::exit::OK
    } else {
        crate::exit::RUNTIME
    })
}
