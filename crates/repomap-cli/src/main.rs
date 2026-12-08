//! The `repomap` command-line interface.
//!
//! This binary only parses arguments, formats output, and maps results to
//! exit codes. All behavior lives in `repomap-engine`. The command contract is
//! documented in `docs/cli.md`.

mod args;
mod commands;
mod exit;
mod output;

use std::process::ExitCode;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use repomap_core::CancellationToken;
use repomap_engine::Engine;

use crate::args::{CacheCommand, Cli, Command, SnapshotCommand};
use crate::output::Output;

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(&cli.global);

    let cancel = CancellationToken::new();
    install_interrupt_handler(&cancel);
    if let Some(secs) = cli.global.timeout {
        let timer = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(secs));
            timer.cancel();
        });
    }

    match run(&cli, &cancel) {
        Ok(code) => ExitCode::from(code),
        Err(err) if broken_pipe(&err) => ExitCode::SUCCESS,
        Err(err) => {
            let code = exit::for_error(&err);
            if code == exit::CANCELLED {
                eprintln!("repomap: cancelled");
            } else {
                eprintln!("repomap: error: {err:#}");
            }
            ExitCode::from(code)
        }
    }
}

fn run(cli: &Cli, cancel: &CancellationToken) -> Result<u8> {
    let engine = Engine::from_env()?;
    let mut out = Output::new(&cli.global)?;
    match &cli.command {
        Command::Scan(args) => commands::scan::run(&engine, args, &cli.global, cancel, &mut out),
        Command::Info(args) => commands::info::run(&engine, args, &mut out),
        Command::Doctor => commands::doctor::run(&engine, &mut out),
        Command::Cache(CacheCommand::Clear(args)) => {
            commands::cache::clear(&engine, args, &mut out)
        }
        Command::Index(args) => commands::index::run(
            &engine,
            &args.path,
            args.rev.as_deref(),
            &cli.global,
            cancel,
            &mut out,
            false,
        ),
        Command::Update(args) => commands::index::run(
            &engine,
            &args.path,
            None,
            &cli.global,
            cancel,
            &mut out,
            true,
        ),
        Command::Graph(args) => commands::graph::run(&engine, args, &cli.global, &mut out),
        Command::Snapshot(SnapshotCommand::List(args)) => {
            commands::snapshot::list(&engine, args, &mut out)
        }
        Command::Snapshot(SnapshotCommand::Pin(args)) => {
            commands::snapshot::pin(&engine, args, true, &mut out)
        }
        Command::Snapshot(SnapshotCommand::Unpin(args)) => {
            commands::snapshot::pin(&engine, args, false, &mut out)
        }
        Command::Diff(args) => commands::diff::run(&engine, args, &cli.global, cancel, &mut out),
        Command::History(args) => commands::diff::history(&engine, args, &mut out),
        Command::Impact(args) => commands::impact::run(&engine, args, cancel, &mut out),
        Command::Cycles(args) => commands::impact::cycles(&engine, args, &mut out),
        Command::Flow(args) => commands::flow::run(&engine, args, cancel, &mut out),
        Command::Context(args) => commands::context::run(&engine, args, &cli.global, &mut out),
        Command::Watch(args) => commands::watch::run(&engine, args, &cli.global, cancel, &mut out),
        Command::Search(args) => commands::search::run(&engine, args, cancel, &mut out),
        Command::Export(args) => {
            commands::export::run(&engine, args, &cli.global, cancel, &mut out)
        }
        Command::Open(args) => commands::export::open(&engine, args, &cli.global, &mut out),
        Command::Metrics(args) => {
            commands::metrics::run(&engine, args, &cli.global, cancel, &mut out)
        }
        Command::FlowDiff(args) => {
            commands::flow::diff(&engine, args, &cli.global, cancel, &mut out)
        }
        Command::Snapshot(SnapshotCommand::Gc(args)) => {
            commands::snapshot::gc(&engine, args, &cli.global, cancel, &mut out)
        }
    }
}

/// The reader of stdout went away (`repomap ... | head`): not an error.
fn broken_pipe(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
    })
}

fn init_logging(global: &args::GlobalArgs) {
    let level = match (global.quiet, global.verbose) {
        (true, _) => tracing::Level::ERROR,
        (false, 0) => tracing::Level::WARN,
        (false, 1) => tracing::Level::INFO,
        (false, 2) => tracing::Level::DEBUG,
        (false, _) => tracing::Level::TRACE,
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_target(false)
        .without_time()
        .init();
}

fn install_interrupt_handler(cancel: &CancellationToken) {
    let token = cancel.clone();
    let mut interrupted = false;
    let result = ctrlc::set_handler(move || {
        if interrupted {
            // Second Ctrl+C: exit immediately.
            std::process::exit(i32::from(exit::CANCELLED));
        }
        interrupted = true;
        token.cancel();
    });
    if let Err(err) = result {
        tracing::debug!(%err, "could not install interrupt handler");
    }
}
