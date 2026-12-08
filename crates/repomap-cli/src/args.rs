//! Command-line definitions.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// Temporal code intelligence for local repositories.
#[derive(Debug, Parser)]
#[command(
    name = "repomap",
    version,
    arg_required_else_help = true,
    after_help = "Exit codes: 0 success, 1 runtime error, 2 usage error, 3 partial result, \
                  4 project locked, 5 not indexed, 130 cancelled.\n\
                  Documentation: https://github.com/mutantsue/RepoMap/blob/main/docs/cli.md"
)]
pub struct Cli {
    /// Options shared by all commands.
    #[command(flatten)]
    pub global: GlobalArgs,

    /// The command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Options shared by all commands.
#[derive(Debug, Args)]
pub struct GlobalArgs {
    /// Output format.
    #[arg(long, global = true, value_enum, default_value_t = Format::Text)]
    pub format: Format,

    /// Write data to a file instead of stdout.
    #[arg(long, global = true, value_name = "FILE")]
    pub output: Option<PathBuf>,

    /// Additional configuration file (highest precedence after options).
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,

    /// Worker threads (0 = automatic).
    #[arg(long, global = true, value_name = "N")]
    pub threads: Option<usize>,

    /// Time budget in seconds.
    #[arg(long, global = true, value_name = "SECS")]
    pub timeout: Option<u64>,

    /// Only print errors on stderr.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Print more diagnostics on stderr (repeat for more).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,
}

/// Output format for data on stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Human-readable text.
    Text,
    /// JSON with a versioned envelope.
    Json,
}

/// Available commands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Scan files and report what would be analyzed (writes nothing).
    Scan(ScanArgs),
    /// Show project, index, and snapshot status.
    Info(PathArg),
    /// Check the environment and this build's capabilities.
    Doctor,
    /// Manage index data.
    #[command(subcommand)]
    Cache(CacheCommand),
    /// Run a full analysis and publish a snapshot.
    Index(IndexArgs),
    /// Re-analyze changes since the last snapshot and publish a new one.
    Update(PathArg),
    /// Print a bounded dependency graph of the current snapshot.
    Graph(GraphArgs),
    /// Inspect snapshots.
    #[command(subcommand)]
    Snapshot(SnapshotCommand),
    /// Show file, symbol, and relationship changes between two revisions.
    Diff(DiffArgs),
    /// Show how a symbol changed across snapshots: names, files, lineage.
    History(HistoryArgs),
    /// Show what depends, directly or indirectly, on a file or symbol.
    Impact(ImpactArgs),
    /// Find dependency cycles at file, module, or package level.
    Cycles(CyclesArgs),
    /// Trace static call flow from or to a symbol, or paths between two.
    Flow(FlowArgs),
    /// Compare the flow of a symbol between two revisions.
    #[command(name = "flow-diff")]
    FlowDiff(FlowDiffArgs),
    /// Search files, paths, and symbols, or the code itself.
    Search(SearchArgs),
    /// Build an AI context bundle for a symbol or file.
    Context(ContextArgs),
    /// Watch for file changes and update the index incrementally.
    Watch(WatchArgs),
    /// Code health metrics, change frequency, and hotspots.
    Metrics(MetricsArgs),
    /// Write a graph or a code health table as Markdown, JSON, Mermaid,
    /// CSV, DOT, or GraphML.
    Export(ExportArgs),
    /// Open a file or a symbol's declaration in the external editor.
    Open(OpenArgs),
}

/// Document formats of `export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExportTo {
    /// Markdown tables (graphs also embed a Mermaid diagram).
    Markdown,
    /// JSON.
    Json,
    /// Mermaid flowchart.
    Mermaid,
    /// Comma-separated values; graphs export their edges.
    Csv,
    /// Graphviz DOT.
    Dot,
    /// GraphML.
    Graphml,
}

/// What `export` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExportWhat {
    /// The dependency graph (`--level`, `--focus`, `--depth`).
    Graph,
    /// The code health table of functions.
    Functions,
    /// The code health table of files.
    Files,
}

/// Arguments of `export`.
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Document format.
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub to: ExportTo,
    /// What to export.
    #[arg(long, value_enum, default_value_t = ExportWhat::Graph)]
    pub what: ExportWhat,
    /// Graph aggregation level.
    #[arg(long, value_enum, default_value_t = Level::File)]
    pub level: Level,
    /// Node id or path prefix to centre the graph on.
    #[arg(long, value_name = "NODE")]
    pub focus: Option<String>,
    /// Hops from the focus node (default from `graph.default_depth`).
    #[arg(long, value_name = "N")]
    pub depth: Option<u32>,
    /// Maximum graph nodes (default from `graph.max_visible_nodes`).
    #[arg(long, value_name = "N")]
    pub max_nodes: Option<usize>,
    /// Show imported external packages as graph nodes.
    #[arg(long)]
    pub external: bool,
    /// Relationship kinds in the graph (all but containment by default).
    #[arg(long = "kind", value_enum, value_name = "KIND")]
    pub kinds: Vec<Relation>,
    /// Tables: only files under this project-relative path.
    #[arg(long, value_name = "PATH")]
    pub scope: Option<PathBuf>,
}

/// Arguments of `open`.
#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("target").required(true).args(["file", "symbol"])))]
pub struct OpenArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Project-relative file path.
    #[arg(long, value_name = "PATH")]
    pub file: Option<String>,
    /// Line in the file.
    #[arg(long, value_name = "N", requires = "file")]
    pub line: Option<u32>,
    /// Symbol: name, qualified name, or `id:<entity_id>`.
    #[arg(long, value_name = "SYMBOL")]
    pub symbol: Option<String>,
    /// Editor command for this run (overrides `editor.command`).
    #[arg(long, value_name = "COMMAND")]
    pub editor: Option<String>,
    /// Print the command without starting it.
    #[arg(long)]
    pub dry_run: bool,
}

/// Arguments of `metrics`.
#[derive(Debug, Args)]
pub struct MetricsArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Revision to measure (default: the current snapshot).
    #[arg(long, value_name = "REV")]
    pub rev: Option<String>,
    /// Compare with this revision (a branch, a commit, `snap:<id>`).
    #[arg(long, value_name = "REV")]
    pub compare: Option<String>,
    /// Only files under this project-relative path.
    #[arg(long, value_name = "PATH")]
    pub scope: Option<PathBuf>,
    /// Rows per list.
    #[arg(long, default_value_t = 20, value_name = "N")]
    pub limit: usize,
    /// Commits to read for change frequency (default from
    /// `metrics.history_commits`; 0 turns it off).
    #[arg(long, value_name = "N")]
    pub history: Option<usize>,
    /// Count calls that are only candidate resolutions in fan-in and
    /// fan-out.
    #[arg(long)]
    pub include_candidates: bool,
}

/// How `context` renders text output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ContextStyle {
    /// Markdown with fenced code blocks.
    Markdown,
    /// Plain text.
    Text,
    /// Only the Mermaid diagram of the local call flow.
    Mermaid,
}

/// Arguments of `context`.
#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("target").required(true).args(["file", "symbol"])))]
pub struct ContextArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Symbol: name, qualified name, or `id:<entity_id>`.
    #[arg(long, value_name = "SYMBOL")]
    pub symbol: Option<String>,
    /// Project-relative file path.
    #[arg(long, value_name = "PATH")]
    pub file: Option<String>,
    /// Token budget (default from `context.max_tokens`).
    #[arg(long, value_name = "TOKENS")]
    pub budget: Option<usize>,
    /// Add the symbol's history.
    #[arg(long)]
    pub include_history: bool,
    /// Add a call flow summary and a Mermaid diagram.
    #[arg(long)]
    pub include_flow: bool,
    /// Leave out related tests (default from `context.include_tests`).
    #[arg(long)]
    pub no_tests: bool,
    /// How far to look for callers and callees.
    #[arg(long, value_name = "N", default_value_t = 2)]
    pub depth: u32,
    /// Show the plan (sections, token estimates, omissions) without code.
    #[arg(long)]
    pub preview: bool,
    /// Text rendering.
    #[arg(long, value_enum, default_value_t = ContextStyle::Markdown)]
    pub style: ContextStyle,
}

/// Arguments of `search`.
#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Text to search for.
    #[arg(long)]
    pub query: String,
    /// Only these kinds: file, function, method, class, struct, ...
    /// (repeatable, comma-separated).
    #[arg(long = "kind", value_delimiter = ',', conflicts_with = "code")]
    pub kinds: Vec<String>,
    /// Search the text of the analyzed files instead of names and paths.
    #[arg(long)]
    pub code: bool,
    /// Results per page (matching lines with `--code`).
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub limit: usize,
    /// Results to skip.
    #[arg(long, value_name = "N", default_value_t = 0, conflicts_with = "code")]
    pub offset: usize,
}

/// Flow direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FlowDirection {
    /// What the symbol calls.
    Callees,
    /// What calls the symbol.
    Callers,
}

/// Arguments of `flow`.
#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("start").required(true).args(["symbol", "from_symbol"])))]
pub struct FlowArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Symbol to trace from (or to, with `--direction callers`).
    #[arg(long, value_name = "SYMBOL")]
    pub symbol: Option<String>,
    /// Direction of the trace.
    #[arg(long, value_enum, default_value_t = FlowDirection::Callees, requires = "symbol")]
    pub direction: FlowDirection,
    /// Start of a path search.
    #[arg(
        long,
        value_name = "SYMBOL",
        requires = "to_symbol",
        conflicts_with = "symbol"
    )]
    pub from_symbol: Option<String>,
    /// Goal of a path search.
    #[arg(long, value_name = "SYMBOL", requires = "from_symbol")]
    pub to_symbol: Option<String>,
    /// Maximum number of paths to return.
    #[arg(long, value_name = "K", default_value_t = 5, requires = "from_symbol")]
    pub top_k: usize,
    /// Maximum number of relationships from the start.
    #[arg(long, value_name = "N", default_value_t = 6)]
    pub depth: u32,
    /// Maximum number of entities visited.
    #[arg(long, value_name = "N", default_value_t = 2000)]
    pub max_nodes: usize,
    /// Relationship kinds to follow (default: calls).
    #[arg(long = "kind", value_enum, value_delimiter = ',')]
    pub kinds: Vec<Relation>,
}

/// Arguments of `flow-diff`.
#[derive(Debug, Args)]
pub struct FlowDiffArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Base revision (default: `HEAD` with Git, else the target's parent).
    #[arg(long, value_name = "REV")]
    pub from: Option<String>,
    /// Target revision (default: `WORKTREE`).
    #[arg(long, value_name = "REV")]
    pub to: Option<String>,
    /// Symbol whose flow is compared.
    #[arg(long, value_name = "SYMBOL")]
    pub symbol: String,
    /// Direction of the trace.
    #[arg(long, value_enum, default_value_t = FlowDirection::Callees)]
    pub direction: FlowDirection,
    /// Maximum number of relationships from the symbol.
    #[arg(long, value_name = "N", default_value_t = 6)]
    pub depth: u32,
    /// Maximum number of entities visited per revision.
    #[arg(long, value_name = "N", default_value_t = 2000)]
    pub max_nodes: usize,
    /// Relationship kinds to follow (default: calls).
    #[arg(long = "kind", value_enum, value_delimiter = ',')]
    pub kinds: Vec<Relation>,
}

/// Relationship kind filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Relation {
    /// Calls.
    Calls,
    /// Non-call references.
    References,
    /// Imports and `use` declarations.
    Imports,
    /// Exports and re-exports.
    Exports,
    /// Class inheritance.
    Inherits,
    /// Interface or trait implementation.
    Implements,
    /// Package or module dependencies.
    DependsOn,
}

/// Arguments of `impact`.
#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("target").required(true).args(["file", "symbol"])))]
pub struct ImpactArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Project-relative path of the changed file.
    #[arg(long, value_name = "PATH")]
    pub file: Option<String>,
    /// Changed symbol: name, qualified name, or `id:<entity_id>`.
    #[arg(long, value_name = "SYMBOL")]
    pub symbol: Option<String>,
    /// Maximum number of edges between the target and an affected entity.
    #[arg(long, value_name = "N", default_value_t = 4)]
    pub depth: u32,
    /// Maximum number of affected entities.
    #[arg(long, value_name = "N", default_value_t = 5000)]
    pub max_nodes: usize,
    /// Only follow these relationship kinds (repeatable, comma-separated).
    #[arg(long = "kind", value_enum, value_delimiter = ',')]
    pub kinds: Vec<Relation>,
    /// Ignore relationships that only exist in the parent snapshot.
    #[arg(long)]
    pub no_previous: bool,
}

/// Arguments of `cycles`.
#[derive(Debug, Args)]
pub struct CyclesArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Aggregation level.
    #[arg(long, value_enum, default_value_t = Level::File)]
    pub level: Level,
    /// Only count these relationship kinds (repeatable, comma-separated).
    #[arg(long = "kind", value_enum, value_delimiter = ',')]
    pub kinds: Vec<Relation>,
    /// Also count relationships that are only candidate resolutions.
    #[arg(long)]
    pub include_candidates: bool,
}

/// Arguments of `diff`.
#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Base revision (default: `HEAD` with Git, else the target's parent).
    #[arg(long, value_name = "REV")]
    pub from: Option<String>,
    /// Target revision (default: `WORKTREE`).
    #[arg(long, value_name = "REV")]
    pub to: Option<String>,
    /// Compare the target with each of its parents (for merges).
    #[arg(long, conflicts_with = "from")]
    pub parents: bool,
}

/// Arguments of `history`.
#[derive(Debug, Args)]
pub struct HistoryArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Symbol name, qualified name, or `id:<entity_id>`.
    #[arg(long)]
    pub symbol: String,
}

/// Graph aggregation level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Level {
    /// One node per declared symbol, plus one per file.
    Symbol,
    /// One node per file.
    File,
    /// One node per directory.
    Module,
    /// One node per top-level directory.
    Package,
}

/// Arguments of `graph`.
#[derive(Debug, Args)]
pub struct GraphArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Aggregation level.
    #[arg(long, value_enum, default_value_t = Level::File)]
    pub level: Level,

    /// Node id or path prefix to centre the graph on.
    #[arg(long, value_name = "NODE")]
    pub focus: Option<String>,

    /// Hops from the focus node (default from `graph.default_depth`).
    #[arg(long, value_name = "N")]
    pub depth: Option<u32>,

    /// Maximum nodes (default from `graph.max_visible_nodes`).
    #[arg(long, value_name = "N")]
    pub max_nodes: Option<usize>,

    /// Show imported external packages as nodes.
    #[arg(long)]
    pub external: bool,
}

/// `snapshot` subcommands.
#[derive(Debug, Subcommand)]
pub enum SnapshotCommand {
    /// List snapshots, newest first.
    List(SnapshotListArgs),
    /// Protect a snapshot from retention.
    Pin(SnapshotPinArgs),
    /// Remove the protection from a snapshot (asks for confirmation).
    Unpin(SnapshotPinArgs),
    /// Apply the retention policy and remove old snapshots.
    Gc(SnapshotGcArgs),
}

/// Parses `snap:<id>` or a bare id.
fn snapshot_id(text: &str) -> Result<i64, String> {
    let digits = text.strip_prefix("snap:").unwrap_or(text);
    digits
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| format!("expected a snapshot id like snap:12, got `{text}`"))
}

/// Arguments of `snapshot pin` and `snapshot unpin`.
#[derive(Debug, Args)]
pub struct SnapshotPinArgs {
    /// Project root directory.
    pub path: PathBuf,
    /// Snapshot id (`snap:12` or `12`).
    #[arg(value_parser = snapshot_id)]
    pub snapshot: i64,
    /// Do not ask for confirmation (required for `unpin` when stdin is not
    /// a terminal).
    #[arg(long)]
    pub yes: bool,
}

/// Arguments of `snapshot gc`.
#[derive(Debug, Args)]
pub struct SnapshotGcArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Report what would be removed without removing anything.
    #[arg(long)]
    pub dry_run: bool,
}

/// Arguments of `snapshot list`.
#[derive(Debug, Args)]
pub struct SnapshotListArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Include staging, failed, and cancelled snapshots.
    #[arg(long)]
    pub all: bool,
}

/// Arguments of `watch`.
#[derive(Debug, Args)]
pub struct WatchArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Do not update the index before waiting for the first change.
    #[arg(long)]
    pub no_initial_update: bool,
}

/// A project path argument.
#[derive(Debug, Args)]
pub struct PathArg {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
}

/// Arguments of `index`.
#[derive(Debug, Args)]
pub struct IndexArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,
    /// Analyze a past commit (`HEAD~3`, a branch, a tag, or a commit id)
    /// from Git objects instead of the working tree. The snapshot does not
    /// become the current one.
    #[arg(long, value_name = "REV")]
    pub rev: Option<String>,
}

/// Arguments of `scan`.
#[derive(Debug, Args)]
pub struct ScanArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// List every accepted file.
    #[arg(long)]
    pub list: bool,

    /// List every skipped path with its reason.
    #[arg(long)]
    pub show_skipped: bool,
}

/// `cache` subcommands.
#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    /// Delete index data for a project. Source files are never touched.
    Clear(CacheClearArgs),
}

/// Arguments of `cache clear`.
#[derive(Debug, Args)]
pub struct CacheClearArgs {
    /// Project root directory.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Do not ask for confirmation (required when stdin is not a terminal).
    #[arg(short, long)]
    pub yes: bool,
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
