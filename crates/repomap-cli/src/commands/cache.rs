//! `repomap cache clear`.

use std::io::{self, BufRead, IsTerminal, Write};

use anyhow::{Result, bail};
use repomap_engine::Engine;
use repomap_engine::project::ClearOutcome;

use crate::args::CacheClearArgs;
use crate::output::{Output, Report, human_bytes};

impl Report for ClearOutcome {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        if self.existed {
            writeln!(
                out,
                "Removed index data for {} ({} freed). Source files were not touched.",
                self.root.display(),
                human_bytes(self.bytes_freed)
            )
        } else {
            writeln!(out, "No index data for {}.", self.root.display())
        }
    }
}

/// Runs `cache clear`.
pub fn clear(engine: &Engine, args: &CacheClearArgs, out: &mut Output) -> Result<u8> {
    let root = repomap_engine::project::resolve_root(&args.path)?;
    if !args.yes {
        if !io::stdin().is_terminal() {
            bail!(repomap_engine::Error::Usage(
                "refusing to delete index data without --yes in a non-interactive session".into()
            ));
        }
        eprint!("Delete RepoMap index data for {}? [y/N] ", root.display());
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            eprintln!("Aborted.");
            return Ok(crate::exit::OK);
        }
    }
    let outcome = engine.clear_cache(&root)?;
    out.emit("cache clear", &outcome, false, &[])?;
    Ok(crate::exit::OK)
}
