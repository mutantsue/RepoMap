//! `repomap info`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_engine::Engine;
use repomap_engine::project::ProjectInfo;

use crate::args::PathArg;
use crate::output::{Output, Report, human_bytes};

impl Report for ProjectInfo {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "Root:      {}", self.root.display())?;
        writeln!(out, "Git:       {}", if self.git { "yes" } else { "no" })?;
        match &self.project_id {
            None => writeln!(out, "Index:     not indexed (run `repomap index`)")?,
            Some(id) => {
                writeln!(out, "Project:   {id}")?;
                if let Some(dir) = &self.index_dir {
                    writeln!(out, "Index dir: {}", dir.display())?;
                }
                if self.indexed {
                    writeln!(out, "Index:     {}", human_bytes(self.index_bytes))?;
                    if let Some(v) = self.schema_version {
                        writeln!(out, "Schema:    v{v}")?;
                    }
                    writeln!(out, "Snapshots: {}", self.snapshots)?;
                    if let Some(s) = &self.latest_snapshot {
                        let commit = s.git_commit.as_deref().map(|c| &c[..c.len().min(12)]);
                        writeln!(
                            out,
                            "Latest:    snap:{} ({}{})",
                            s.id,
                            s.kind,
                            commit.map(|c| format!(", {c}")).unwrap_or_default()
                        )?;
                    }
                } else {
                    writeln!(out, "Index:     not indexed (run `repomap index`)")?;
                }
            }
        }
        Ok(())
    }
}

/// Runs `info`.
pub fn run(engine: &Engine, args: &PathArg, out: &mut Output) -> Result<u8> {
    let info = engine.info(&args.path)?;
    out.emit("info", &info, false, &[])?;
    Ok(crate::exit::OK)
}
