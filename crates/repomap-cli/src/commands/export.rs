//! `repomap export` and `repomap open`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_core::{CancellationToken, Diagnostic};
use repomap_engine::editor::Origin;
use repomap_engine::{
    Engine, ExportDocument, ExportFormat, ExportSubject, GraphLevel, GraphRequest, MetricsRequest,
    OpenOutcome, Target,
};

use super::impact::kinds;
use crate::args::{ExportArgs, ExportTo, ExportWhat, GlobalArgs, Level, OpenArgs};
use crate::output::{Output, Report};

/// Text output of `export` is the document itself, so that it can be
/// redirected (or written with `--output`) as a file.
impl Report for ExportDocument {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(self.text.as_bytes())
    }
}

fn format(to: ExportTo) -> ExportFormat {
    match to {
        ExportTo::Markdown => ExportFormat::Markdown,
        ExportTo::Json => ExportFormat::Json,
        ExportTo::Mermaid => ExportFormat::Mermaid,
        ExportTo::Csv => ExportFormat::Csv,
        ExportTo::Dot => ExportFormat::Dot,
        ExportTo::Graphml => ExportFormat::GraphMl,
    }
}

/// Runs `export`.
pub fn run(
    engine: &Engine,
    args: &ExportArgs,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let metrics = || MetricsRequest {
        scope: args.scope.clone(),
        limit: usize::MAX,
        ..MetricsRequest::default()
    };
    let subject = match args.what {
        ExportWhat::Graph => ExportSubject::Graph(GraphRequest {
            level: match args.level {
                Level::Symbol => GraphLevel::Symbol,
                Level::File => GraphLevel::File,
                Level::Module => GraphLevel::Module,
                Level::Package => GraphLevel::Package,
            },
            focus: args.focus.clone(),
            depth: args.depth.unwrap_or(config.graph.default_depth),
            max_nodes: args.max_nodes.unwrap_or(config.graph.max_visible_nodes),
            include_external: args.external,
            kinds: kinds(&args.kinds),
        }),
        ExportWhat::Functions => ExportSubject::Functions(metrics()),
        ExportWhat::Files => ExportSubject::Files(metrics()),
    };
    let document = engine.export(&args.path, &config, &subject, format(args.to), cancel)?;
    let mut notes = Vec::new();
    if document.truncated {
        notes.push(Diagnostic::warning(
            "graph-truncated",
            format!(
                "the graph was cut at {} nodes; raise --max-nodes or narrow it with --focus",
                document.items
            ),
        ));
    }
    let truncated = document.truncated;
    out.emit("export", &document, truncated, &notes)?;
    Ok(crate::exit::completed(truncated))
}

impl Report for OpenOutcome {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        let at = self.line.map(|l| format!(":{l}")).unwrap_or_default();
        let source = match self.launch.origin {
            Origin::Given => "--editor",
            Origin::Config => "editor.command",
            Origin::Environment => "VISUAL/EDITOR",
            Origin::System => "the system default application",
        };
        let command = std::iter::once(self.launch.program.as_str())
            .chain(self.launch.args.iter().map(String::as_str))
            .map(|w| {
                if w.contains(char::is_whitespace) || w.is_empty() {
                    format!("\"{w}\"")
                } else {
                    w.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        if self.started {
            writeln!(out, "Opened {}{at} ({source})", self.path)?;
        } else {
            writeln!(out, "Would open {}{at} ({source})", self.path)?;
        }
        writeln!(out, "  {command}")
    }
}

/// Runs `open`.
pub fn open(engine: &Engine, args: &OpenArgs, global: &GlobalArgs, out: &mut Output) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let outcome = match (&args.file, &args.symbol) {
        (Some(file), _) => engine.open_file_in_editor(
            &args.path,
            &config,
            &file.replace('\\', "/"),
            args.line,
            args.editor.as_deref(),
            args.dry_run,
        )?,
        (None, Some(symbol)) => engine.open_in_editor(
            &args.path,
            &config,
            &Target::Symbol(symbol.clone()),
            args.editor.as_deref(),
            args.dry_run,
        )?,
        (None, None) => unreachable!("clap requires a target"),
    };
    let mut notes = Vec::new();
    if outcome.line.is_some() && !outcome.launch.at_line {
        notes.push(Diagnostic::info(
            "editor-without-line",
            "the editor command takes no line; set editor.command with {line} to jump to it",
        ));
    }
    if outcome.launch.terminal {
        notes.push(Diagnostic::info(
            "terminal-editor",
            format!(
                "`{}` runs in a terminal; it shows nothing when started from a graphical app",
                outcome.launch.program
            ),
        ));
    }
    out.emit("open", &outcome, false, &notes)?;
    Ok(0)
}
