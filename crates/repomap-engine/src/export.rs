//! Exporters: graphs and code health tables as Markdown, JSON, Mermaid,
//! CSV, DOT, and GraphML.
//!
//! Every exporter is a pure function of a query result, so the CLI and the
//! desktop app produce byte-identical files for the same view. Output is
//! deterministic (the inputs are already sorted) and contains names, paths,
//! and numbers only, never source text. Values are escaped for each format,
//! so paths with quotes, pipes, or angle brackets cannot break the document.

use std::fmt::Write as _;
use std::path::Path;

use repomap_core::{CancellationToken, Config};
use serde::Serialize;

use crate::Engine;
use crate::error::{Error, Result};
use crate::graph::{GraphLevel, GraphRequest, GraphView};
use crate::metrics::{FileMetrics, FunctionMetrics, MetricsReport, MetricsRequest};

/// A document format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    /// Markdown tables (and a Mermaid diagram for graphs).
    Markdown,
    /// JSON.
    Json,
    /// A Mermaid flowchart.
    Mermaid,
    /// Comma-separated values (RFC 4180); graphs export their edges.
    Csv,
    /// Graphviz DOT.
    Dot,
    /// GraphML (XML).
    #[serde(rename = "graphml")]
    GraphMl,
}

impl ExportFormat {
    /// Every format, in menu order.
    pub const ALL: [Self; 6] = [
        Self::Markdown,
        Self::Json,
        Self::Mermaid,
        Self::Csv,
        Self::Dot,
        Self::GraphMl,
    ];

    /// Short name, as accepted on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Json => "json",
            Self::Mermaid => "mermaid",
            Self::Csv => "csv",
            Self::Dot => "dot",
            Self::GraphMl => "graphml",
        }
    }

    /// Usual file extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Json => "json",
            Self::Mermaid => "mmd",
            Self::Csv => "csv",
            Self::Dot => "dot",
            Self::GraphMl => "graphml",
        }
    }

    /// Whether tables (functions, files) can be written in this format.
    pub fn tabular(self) -> bool {
        matches!(self, Self::Markdown | Self::Json | Self::Csv)
    }
}

/// What to export.
#[derive(Debug, Clone)]
pub enum ExportSubject {
    /// A dependency graph at some level.
    Graph(GraphRequest),
    /// The code health table of functions.
    Functions(MetricsRequest),
    /// The code health table of files.
    Files(MetricsRequest),
}

impl ExportSubject {
    /// Short name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Graph(_) => "graph",
            Self::Functions(_) => "functions",
            Self::Files(_) => "files",
        }
    }
}

/// An exported document.
#[derive(Debug, Clone, Serialize)]
pub struct ExportDocument {
    /// Format written.
    pub format: ExportFormat,
    /// `graph`, `functions`, or `files`.
    pub subject: &'static str,
    /// Snapshot the content was computed from.
    pub snapshot: i64,
    /// Nodes or rows written.
    pub items: usize,
    /// Edges written (graphs).
    pub edges: usize,
    /// The graph was cut at its node limit.
    pub truncated: bool,
    /// The document.
    #[serde(rename = "content")]
    pub text: String,
}

/// Escapes a Markdown table cell.
fn md(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
}

/// Quotes a CSV field when needed (RFC 4180).
fn csv(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

/// Escapes text for XML attributes and content.
fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// Quotes a DOT identifier.
fn dot(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

/// A Mermaid label: quoted, with the characters Mermaid treats specially
/// written as entity codes.
fn mermaid(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("#quot;"),
            '#' => out.push_str("#35;"),
            '<' => out.push_str("#lt;"),
            '>' => out.push_str("#gt;"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn kinds(edge: &crate::graph::GraphEdge) -> String {
    edge.kinds
        .iter()
        .map(|(k, n)| format!("{k}:{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn level(level: GraphLevel) -> &'static str {
    match level {
        GraphLevel::Symbol => "symbol",
        GraphLevel::File => "file",
        GraphLevel::Module => "module",
        GraphLevel::Package => "package",
    }
}

/// Writes a graph in a format.
pub fn graph(view: &GraphView, format: ExportFormat) -> String {
    match format {
        ExportFormat::Markdown => graph_markdown(view),
        ExportFormat::Json => json(view),
        ExportFormat::Mermaid => graph_mermaid(view),
        ExportFormat::Csv => graph_csv(view),
        ExportFormat::Dot => graph_dot(view),
        ExportFormat::GraphMl => graph_graphml(view),
    }
}

fn json<T: Serialize>(value: &T) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_owned());
    text.push('\n');
    text
}

fn graph_title(view: &GraphView) -> String {
    let mut title = format!("{} graph of snap:{}", level(view.level), view.snapshot);
    if let Some(focus) = &view.focus {
        let _ = write!(title, " around {focus}");
    }
    title
}

fn graph_markdown(view: &GraphView) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", md(&graph_title(view)));
    let _ = writeln!(
        out,
        "{} nodes, {} edges{}.\n",
        view.nodes.len(),
        view.edges.len(),
        if view.truncated {
            " (cut at the node limit)"
        } else {
            ""
        }
    );
    out.push_str("```mermaid\n");
    out.push_str(&graph_mermaid(view));
    out.push_str("```\n\n## Nodes\n\n| Node | Kind | Files | Symbols |\n|---|---|---|---|\n");
    for node in &view.nodes {
        let kind = node.symbol_kind.unwrap_or(node.kind);
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} |",
            md(&node.id),
            kind,
            node.files,
            node.symbols
        );
    }
    out.push_str(
        "\n## Edges\n\n| Source | Target | Weight | Candidates | Kinds |\n|---|---|---|---|---|\n",
    );
    for edge in &view.edges {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} |",
            md(&edge.source),
            md(&edge.target),
            edge.weight,
            edge.candidates,
            md(&kinds(edge))
        );
    }
    out
}

fn graph_mermaid(view: &GraphView) -> String {
    let mut out = String::from("flowchart TD\n");
    let index: std::collections::HashMap<&str, usize> = view
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    for (i, node) in view.nodes.iter().enumerate() {
        let _ = writeln!(out, "  n{i}[{}]", mermaid(&node.id));
    }
    for edge in &view.edges {
        let (Some(s), Some(t)) = (
            index.get(edge.source.as_str()),
            index.get(edge.target.as_str()),
        ) else {
            continue;
        };
        // Dotted arrows for edges made only of candidate resolutions.
        let arrow = if edge.candidates >= edge.weight {
            "-.->"
        } else {
            "-->"
        };
        if edge.weight > 1 {
            let _ = writeln!(out, "  n{s} {arrow}|{}| n{t}", edge.weight);
        } else {
            let _ = writeln!(out, "  n{s} {arrow} n{t}");
        }
    }
    out
}

fn graph_csv(view: &GraphView) -> String {
    let kind_of: std::collections::HashMap<&str, &str> = view
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.symbol_kind.unwrap_or(n.kind)))
        .collect();
    let mut out = String::from("source,source_kind,target,target_kind,weight,candidates,kinds\r\n");
    for edge in &view.edges {
        let _ = write!(
            out,
            "{},{},{},{},{},{},{}\r\n",
            csv(&edge.source),
            kind_of.get(edge.source.as_str()).unwrap_or(&""),
            csv(&edge.target),
            kind_of.get(edge.target.as_str()).unwrap_or(&""),
            edge.weight,
            edge.candidates,
            csv(&kinds(edge))
        );
    }
    out
}

fn graph_dot(view: &GraphView) -> String {
    let mut out = String::from(
        "digraph repomap {\n  rankdir=TB;\n  node [shape=box, fontname=\"Helvetica\"];\n",
    );
    let _ = writeln!(out, "  label={};", dot(&graph_title(view)));
    for node in &view.nodes {
        let kind = node.symbol_kind.unwrap_or(node.kind);
        let _ = writeln!(
            out,
            "  {} [kind={}, files={}, symbols={}];",
            dot(&node.id),
            dot(kind),
            node.files,
            node.symbols
        );
    }
    for edge in &view.edges {
        let style = if edge.candidates >= edge.weight {
            ", style=dashed"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "  {} -> {} [weight={}, label={}, kinds={}{style}];",
            dot(&edge.source),
            dot(&edge.target),
            edge.weight,
            dot(&edge.weight.to_string()),
            dot(&kinds(edge))
        );
    }
    out.push_str("}\n");
    out
}

fn graph_graphml(view: &GraphView) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <graphml xmlns=\"http://graphml.graphdrawing.org/xmlns\">\n\
         \x20 <key id=\"kind\" for=\"node\" attr.name=\"kind\" attr.type=\"string\"/>\n\
         \x20 <key id=\"files\" for=\"node\" attr.name=\"files\" attr.type=\"int\"/>\n\
         \x20 <key id=\"symbols\" for=\"node\" attr.name=\"symbols\" attr.type=\"int\"/>\n\
         \x20 <key id=\"line\" for=\"node\" attr.name=\"line\" attr.type=\"int\"/>\n\
         \x20 <key id=\"weight\" for=\"edge\" attr.name=\"weight\" attr.type=\"int\"/>\n\
         \x20 <key id=\"candidates\" for=\"edge\" attr.name=\"candidates\" attr.type=\"int\"/>\n\
         \x20 <key id=\"kinds\" for=\"edge\" attr.name=\"kinds\" attr.type=\"string\"/>\n",
    );
    let _ = writeln!(
        out,
        "  <graph id=\"{}\" edgedefault=\"directed\">",
        xml(&graph_title(view))
    );
    for node in &view.nodes {
        let kind = node.symbol_kind.unwrap_or(node.kind);
        let _ = writeln!(out, "    <node id=\"{}\">", xml(&node.id));
        let _ = writeln!(out, "      <data key=\"kind\">{}</data>", xml(kind));
        let _ = writeln!(out, "      <data key=\"files\">{}</data>", node.files);
        let _ = writeln!(out, "      <data key=\"symbols\">{}</data>", node.symbols);
        if let Some(line) = node.line {
            let _ = writeln!(out, "      <data key=\"line\">{line}</data>");
        }
        out.push_str("    </node>\n");
    }
    for (i, edge) in view.edges.iter().enumerate() {
        let _ = writeln!(
            out,
            "    <edge id=\"e{i}\" source=\"{}\" target=\"{}\">",
            xml(&edge.source),
            xml(&edge.target)
        );
        let _ = writeln!(out, "      <data key=\"weight\">{}</data>", edge.weight);
        let _ = writeln!(
            out,
            "      <data key=\"candidates\">{}</data>",
            edge.candidates
        );
        let _ = writeln!(
            out,
            "      <data key=\"kinds\">{}</data>",
            xml(&kinds(edge))
        );
        out.push_str("    </edge>\n");
    }
    out.push_str("  </graph>\n</graphml>\n");
    out
}

/// Writes the function table of a metrics report. Only tabular formats
/// apply.
pub fn functions(report: &MetricsReport, format: ExportFormat) -> Result<String> {
    let rows = &report.functions;
    let flags = |f: &FunctionMetrics| {
        f.flags
            .iter()
            .map(|x| x.label())
            .collect::<Vec<_>>()
            .join(" ")
    };
    match format {
        ExportFormat::Json => Ok(json(rows)),
        ExportFormat::Csv => {
            let mut out = String::from(
                "path,line,function,kind,lines,complexity,nesting,fan_in,fan_out,flags\r\n",
            );
            for f in rows {
                let _ = write!(
                    out,
                    "{},{},{},{},{},{},{},{},{},{}\r\n",
                    csv(&f.path),
                    f.line,
                    csv(&f.qualified_name),
                    f.kind.as_str(),
                    f.lines,
                    f.complexity,
                    f.nesting,
                    f.fan_in,
                    f.fan_out,
                    flags(f)
                );
            }
            Ok(out)
        }
        ExportFormat::Markdown => {
            let mut out = metrics_heading(report, "Functions");
            out.push_str(
                "| Function | File | Lines | Complexity | Nesting | Fan-in | Fan-out | Flags |\n\
                 |---|---|---|---|---|---|---|---|\n",
            );
            for f in rows {
                let _ = writeln!(
                    out,
                    "| {} | {}:{} | {} | {} | {} | {} | {} | {} |",
                    md(&f.qualified_name),
                    md(&f.path),
                    f.line,
                    f.lines,
                    f.complexity,
                    f.nesting,
                    f.fan_in,
                    f.fan_out,
                    flags(f)
                );
            }
            Ok(out)
        }
        other => Err(not_tabular(other)),
    }
}

/// Writes the file table of a metrics report. Only tabular formats apply.
pub fn files(report: &MetricsReport, format: ExportFormat) -> Result<String> {
    let rows: &[FileMetrics] = &report.files;
    match format {
        ExportFormat::Json => Ok(json(&rows)),
        ExportFormat::Csv => {
            let mut out = String::from(
                "path,language,lines,functions,complexity,max_complexity,fan_in,fan_out,changes,last_change,hotspot\r\n",
            );
            for f in rows {
                let _ = write!(
                    out,
                    "{},{},{},{},{},{},{},{},{},{},{}\r\n",
                    csv(&f.path),
                    f.language.as_deref().unwrap_or(""),
                    f.lines,
                    f.functions,
                    f.complexity,
                    f.max_complexity,
                    f.fan_in,
                    f.fan_out,
                    f.changes,
                    f.last_change.map(|t| t.to_string()).unwrap_or_default(),
                    f.hotspot
                );
            }
            Ok(out)
        }
        ExportFormat::Markdown => {
            let mut out = metrics_heading(report, "Files");
            out.push_str(
                "| File | Lines | Functions | Complexity | Max | Fan-in | Fan-out | Changes | Hotspot |\n\
                 |---|---|---|---|---|---|---|---|---|\n",
            );
            for f in rows {
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {} | {} | {} | {} | {:.0} |",
                    md(&f.path),
                    f.lines,
                    f.functions,
                    f.complexity,
                    f.max_complexity,
                    f.fan_in,
                    f.fan_out,
                    f.changes,
                    f.hotspot
                );
            }
            Ok(out)
        }
        other => Err(not_tabular(other)),
    }
}

fn metrics_heading(report: &MetricsReport, what: &str) -> String {
    let s = &report.summary;
    let mut out = format!("# {what} of snap:{}", report.target.snapshot);
    if let Some(scope) = &report.scope {
        let _ = write!(out, " under {}", md(scope));
    }
    let _ = write!(
        out,
        "\n\n{} files, {} lines, {} functions; mean complexity {:.1}, max {}; \
         {} large, {} complex, {} deeply nested.\n\n",
        s.files,
        s.lines,
        s.functions,
        s.average_complexity,
        s.max_complexity,
        s.large_functions,
        s.complex_functions,
        s.deeply_nested
    );
    out
}

fn not_tabular(format: ExportFormat) -> Error {
    Error::Usage(format!(
        "{} cannot hold a table; use markdown, json, or csv",
        format.as_str()
    ))
}

/// Runs the query behind a subject and writes it.
pub fn run(
    engine: &Engine,
    root: &Path,
    config: &Config,
    subject: &ExportSubject,
    format: ExportFormat,
    cancel: &CancellationToken,
) -> Result<ExportDocument> {
    match subject {
        ExportSubject::Graph(request) => {
            let view = engine.graph(root, request)?;
            Ok(ExportDocument {
                format,
                subject: subject.as_str(),
                snapshot: view.snapshot,
                items: view.nodes.len(),
                edges: view.edges.len(),
                truncated: view.truncated,
                text: graph(&view, format),
            })
        }
        ExportSubject::Functions(request) | ExportSubject::Files(request) => {
            if !format.tabular() {
                return Err(not_tabular(format));
            }
            let report = engine.metrics(root, config, request, cancel)?;
            let (text, items) = match subject {
                ExportSubject::Functions(_) => {
                    (functions(&report, format)?, report.functions.len())
                }
                _ => (files(&report, format)?, report.files.len()),
            };
            Ok(ExportDocument {
                format,
                subject: subject.as_str(),
                snapshot: report.target.snapshot,
                items,
                edges: 0,
                truncated: false,
                text,
            })
        }
    }
}

#[cfg(test)]
mod tests;
