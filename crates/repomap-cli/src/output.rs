//! Output handling: stdout carries data, stderr carries diagnostics.

use std::fs::File;
use std::io::{self, BufWriter, Write};

use anyhow::{Context, Result};
use repomap_core::Diagnostic;
use serde::Serialize;

use crate::args::{Format, GlobalArgs};

/// Version of the JSON envelope and command data shapes.
pub const JSON_SCHEMA_VERSION: u32 = 1;

/// JSON envelope shared by all commands.
#[derive(Debug, Serialize)]
pub struct Envelope<'a, T: Serialize> {
    /// Envelope schema version.
    pub schema_version: u32,
    /// Command name, for example `scan` or `cache clear`.
    pub command: &'a str,
    /// RepoMap version.
    pub repomap_version: &'a str,
    /// Command-specific data.
    pub data: &'a T,
    /// True when limits cut the result short.
    pub truncated: bool,
    /// Recoverable problems.
    pub diagnostics: &'a [Diagnostic],
}

/// Data produced by a command, renderable as text or JSON.
pub trait Report: Serialize {
    /// Writes the human-readable form.
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()>;
}

/// Destination for command output.
pub struct Output {
    format: Format,
    quiet: bool,
    verbose: u8,
    sink: Box<dyn Write>,
}

impl Output {
    /// Creates the output for the given global options.
    pub fn new(global: &GlobalArgs) -> Result<Self> {
        let sink: Box<dyn Write> = match &global.output {
            Some(path) => Box::new(BufWriter::new(
                File::create(path).with_context(|| format!("cannot write {}", path.display()))?,
            )),
            None => Box::new(BufWriter::new(io::stdout().lock())),
        };
        Ok(Self {
            format: global.format,
            quiet: global.quiet,
            verbose: global.verbose,
            sink,
        })
    }

    /// Emits a report with its diagnostics.
    pub fn emit<T: Report>(
        &mut self,
        command: &str,
        data: &T,
        truncated: bool,
        diagnostics: &[Diagnostic],
    ) -> Result<()> {
        match self.format {
            Format::Json => {
                let envelope = Envelope {
                    schema_version: JSON_SCHEMA_VERSION,
                    command,
                    repomap_version: repomap_core::VERSION,
                    data,
                    truncated,
                    diagnostics,
                };
                serde_json::to_writer_pretty(&mut self.sink, &envelope)?;
                writeln!(self.sink)?;
            }
            Format::Text => {
                data.write_text(&mut self.sink)?;
                if truncated {
                    writeln!(self.sink, "\nNote: result truncated by limits.")?;
                }
                self.diagnostics(diagnostics);
            }
        }
        self.sink.flush()?;
        Ok(())
    }

    /// Emits one item of a stream: a compact JSON envelope per line (JSON
    /// Lines), or the given text line. Each item is flushed immediately.
    pub fn emit_line<T: Serialize>(&mut self, command: &str, data: &T, text: &str) -> Result<()> {
        match self.format {
            Format::Json => {
                let envelope = Envelope {
                    schema_version: JSON_SCHEMA_VERSION,
                    command,
                    repomap_version: repomap_core::VERSION,
                    data,
                    truncated: false,
                    diagnostics: &[],
                };
                serde_json::to_writer(&mut self.sink, &envelope)?;
                writeln!(self.sink)?;
            }
            Format::Text => writeln!(self.sink, "{text}")?,
        }
        self.sink.flush()?;
        Ok(())
    }

    /// Returns true when output is JSON.
    pub fn is_json(&self) -> bool {
        self.format == Format::Json
    }

    /// Prints diagnostics on stderr according to verbosity. Warnings and
    /// errors are shown by default, informational ones with `-v`.
    fn diagnostics(&self, diagnostics: &[Diagnostic]) {
        if self.quiet {
            return;
        }
        let mut stderr = io::stderr().lock();
        for d in diagnostics {
            if d.severity >= repomap_core::Severity::Warning || self.verbose > 0 {
                let _ = writeln!(stderr, "{d}");
            }
        }
    }
}

/// Formats a byte count for humans.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(human_bytes(12), "12 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MiB");
    }
}
