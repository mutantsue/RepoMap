//! `repomap snapshot`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_engine::{Engine, SnapshotEntry};
use serde::Serialize;

use crate::args::SnapshotListArgs;
use crate::output::{Output, Report};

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
