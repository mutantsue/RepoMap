//! `repomap graph`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_engine::{Engine, GraphLevel, GraphRequest, GraphView};

use crate::args::{GlobalArgs, GraphArgs, Level};
use crate::output::{Output, Report};

impl Report for GraphView {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "Graph of snap:{} ({} nodes, {} edges{})",
            self.snapshot,
            self.nodes.len(),
            self.edges.len(),
            if self.truncated { ", truncated" } else { "" }
        )?;
        for node in &self.nodes {
            if node.kind == "external" {
                writeln!(out, "  {}", node.id)?;
            } else {
                writeln!(
                    out,
                    "  {}  ({} files, {} symbols)",
                    node.id, node.files, node.symbols
                )?;
            }
        }
        if !self.edges.is_empty() {
            writeln!(out)?;
        }
        for edge in &self.edges {
            let kinds: Vec<String> = edge.kinds.iter().map(|(k, n)| format!("{k} {n}")).collect();
            let candidates = if edge.candidates > 0 {
                format!(", {} candidates", edge.candidates)
            } else {
                String::new()
            };
            writeln!(
                out,
                "  {} -> {}  [{}{candidates}]",
                edge.source,
                edge.target,
                kinds.join(", ")
            )?;
        }
        if self.unresolved > 0 || self.external > 0 {
            writeln!(out)?;
            writeln!(
                out,
                "{} unresolved and {} external references not shown",
                self.unresolved, self.external
            )?;
        }
        Ok(())
    }
}

/// Runs `graph`.
pub fn run(engine: &Engine, args: &GraphArgs, global: &GlobalArgs, out: &mut Output) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let request = GraphRequest {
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
        kinds: Vec::new(),
    };
    let view = engine.graph(&args.path, &request)?;
    let truncated = view.truncated;
    out.emit("graph", &view, truncated, &[])?;
    Ok(crate::exit::completed(truncated))
}
