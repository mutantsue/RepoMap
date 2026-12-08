//! `repomap watch`.

use anyhow::Result;
use repomap_core::CancellationToken;
use repomap_engine::{Engine, WatchEvent, WatchOptions};

use crate::args::{GlobalArgs, WatchArgs};
use crate::output::Output;

/// One line describing an event, for text output.
pub fn describe(event: &WatchEvent) -> String {
    match event {
        WatchEvent::Started {
            root, debounce_ms, ..
        } => format!(
            "Watching {} (debounce {debounce_ms} ms). Press Ctrl+C to stop.",
            root.display()
        ),
        WatchEvent::Changed {
            paths,
            more,
            rescan,
        } => match rescan {
            Some(reason) if paths.is_empty() => format!("Rescanning: {reason}"),
            _ => {
                let more = if *more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                };
                format!("Changed: {}{more}", paths.join(", "))
            }
        },
        WatchEvent::Updated { report } => {
            let changes = report.incremental.as_ref().map_or_else(
                || format!("{} files indexed", report.files),
                |inc| {
                    format!(
                        "{} added, {} modified, {} deleted; {} parsed",
                        inc.added, inc.modified, inc.deleted, inc.reparsed
                    )
                },
            );
            format!(
                "Updated snap:{} in {} ms: {changes}; entities +{} -{}",
                report.snapshot, report.elapsed_ms, report.entities.added, report.entities.removed
            )
        }
        WatchEvent::ConfigReloaded { files } => {
            let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
            format!("Configuration reloaded from {}", files.join(", "))
        }
        WatchEvent::ConfigRejected { message } => format!("Configuration rejected: {message}"),
        WatchEvent::Failed { message, .. } => format!("Update failed: {message}"),
    }
}

/// Runs `watch` until interrupted.
pub fn run(
    engine: &Engine,
    args: &WatchArgs,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let options = WatchOptions {
        explicit_config: global.config.clone(),
        initial_update: !args.no_initial_update,
    };
    let mut failure = None;
    engine.watch(&args.path, &options, cancel, &mut |event| {
        if failure.is_some() {
            return;
        }
        let line = describe(&event);
        let problem = matches!(
            event,
            WatchEvent::ConfigRejected { .. } | WatchEvent::Failed { .. }
        );
        if problem && !out.is_json() {
            // Problems are diagnostics on stderr; `--quiet` keeps only
            // errors (failed updates), not warnings (rejected settings).
            if !global.quiet || matches!(event, WatchEvent::Failed { .. }) {
                eprintln!("repomap: {line}");
            }
            return;
        }
        if let Err(err) = out.emit_line("watch", &event, &line) {
            // The reader went away; stop watching.
            failure = Some(err);
            cancel.cancel();
        }
    })?;
    match failure {
        Some(err) => Err(err),
        // Ctrl+C is the normal way to stop watching.
        None => Ok(crate::exit::OK),
    }
}
