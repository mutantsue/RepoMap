//! `repomap snapshot`.

use std::io::{self, BufRead, IsTerminal, Write};

use anyhow::{Result, bail};
use repomap_core::CancellationToken;
use repomap_engine::{Engine, GcOutcome, PinOutcome, SnapshotEntry};
use serde::Serialize;

use crate::args::{GlobalArgs, SnapshotGcArgs, SnapshotListArgs, SnapshotPinArgs};
use crate::output::{Output, Report, human_bytes};

/// Data of `snapshot list`.
#[derive(Debug, Serialize)]
struct SnapshotList {
    snapshots: Vec<SnapshotEntry>,
}

impl Report for SnapshotList {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        if self.snapshots.is_empty() {
            return writeln!(out, "No snapshots.");
        }
        writeln!(
            out,
            "{:<10} {:<10} {:<10} {:<14} {:<6} COMMIT",
            "ID", "KIND", "STATUS", "PARENTS", "FLAGS"
        )?;
        for s in &self.snapshots {
            let parents: Vec<String> = s.parents.iter().map(|p| format!("snap:{p}")).collect();
            let mut flags = String::new();
            if s.pinned {
                flags.push('P');
            }
            if s.checkpoint {
                flags.push('C');
            }
            if s.on_demand {
                flags.push('D');
            }
            let commit = s
                .git_commit
                .as_deref()
                .map_or("-", |c| &c[..c.len().min(12)]);
            writeln!(
                out,
                "{:<10} {:<10} {:<10} {:<14} {:<6} {}",
                format!("snap:{}", s.id),
                s.kind,
                s.status,
                if parents.is_empty() {
                    "-".to_owned()
                } else {
                    parents.join(",")
                },
                if flags.is_empty() { "-" } else { &flags },
                commit
            )?;
        }
        Ok(())
    }
}

/// Runs `snapshot list`.
pub fn list(engine: &Engine, args: &SnapshotListArgs, out: &mut Output) -> Result<u8> {
    let snapshots = engine.snapshots(&args.path, args.all)?;
    out.emit("snapshot list", &SnapshotList { snapshots }, false, &[])?;
    Ok(crate::exit::OK)
}

impl Report for PinOutcome {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        if self.pinned {
            writeln!(
                out,
                "Pinned snap:{}; retention will keep it.",
                self.snapshot
            )
        } else {
            writeln!(out, "Unpinned snap:{}.", self.snapshot)
        }
    }
}

/// Runs `snapshot pin` and `snapshot unpin`.
pub fn pin(engine: &Engine, args: &SnapshotPinArgs, pinned: bool, out: &mut Output) -> Result<u8> {
    if !pinned && !args.yes {
        if !io::stdin().is_terminal() {
            bail!(repomap_engine::Error::Usage(
                "refusing to unpin without --yes in a non-interactive session".into()
            ));
        }
        eprint!(
            "Unpin snap:{}? Retention may then remove it. [y/N] ",
            args.snapshot
        );
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            eprintln!("Aborted.");
            return Ok(crate::exit::OK);
        }
    }
    let outcome = engine.set_pinned(&args.path, args.snapshot, pinned)?;
    let command = if pinned {
        "snapshot pin"
    } else {
        "snapshot unpin"
    };
    out.emit(command, &outcome, false, &[])?;
    Ok(crate::exit::OK)
}

impl Report for GcOutcome {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        let ids = |v: &[i64]| -> String {
            v.iter()
                .map(|id| format!("snap:{id}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let verb = if self.dry_run {
            "Would remove"
        } else {
            "Removed"
        };
        if self.removed.is_empty() {
            writeln!(out, "Nothing to remove.")?;
        } else {
            writeln!(
                out,
                "{verb} {} snapshot(s): {}",
                self.removed.len(),
                ids(&self.removed)
            )?;
        }
        if !self.protected_pinned.is_empty() {
            writeln!(out, "Kept (pinned): {}", ids(&self.protected_pinned))?;
        }
        if !self.relinked.is_empty() {
            writeln!(out, "Re-linked:     {}", ids(&self.relinked))?;
        }
        if !self.checkpoints_added.is_empty() {
            writeln!(out, "Checkpointed:  {}", ids(&self.checkpoints_added))?;
        }
        writeln!(
            out,
            "Storage:       {} -> {}{}",
            human_bytes(self.bytes_before),
            human_bytes(self.bytes_after),
            if self.compacted { " (compacted)" } else { "" }
        )
    }
}

/// Runs `snapshot gc`.
pub fn gc(
    engine: &Engine,
    args: &SnapshotGcArgs,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let outcome = engine.collect_garbage(&args.path, &config, args.dry_run, cancel)?;
    out.emit("snapshot gc", &outcome, false, &[])?;
    Ok(crate::exit::OK)
}
