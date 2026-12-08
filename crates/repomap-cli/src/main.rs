//! The `repomap` command-line interface.
//!
//! This binary only parses arguments, formats output, and maps results to
//! exit codes. All behavior lives in `repomap-engine`. The command contract is
//! documented in `docs/cli.md`.

use clap::Parser;

/// Temporal code intelligence for local repositories.
#[derive(Debug, Parser)]
#[command(
    name = "repomap",
    version,
    arg_required_else_help = true,
    after_help = "Commands are being added milestone by milestone; see docs/roadmap.md."
)]
struct Cli {}

fn main() -> anyhow::Result<()> {
    let _cli = Cli::parse();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn command_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn reports_workspace_version() {
        assert_eq!(Cli::command().get_version(), Some(repomap_core::VERSION));
    }
}
