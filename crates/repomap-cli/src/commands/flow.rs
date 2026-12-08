//! `repomap flow` and `repomap flow-diff`.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};

use anyhow::Result;
use repomap_core::{Budget, CancellationToken, Direction};
use repomap_engine::flow::{FlowEntity, FlowStep, OpenEnd};
use repomap_engine::{Engine, FlowDiffReport, FlowDiffRequest, FlowReport, PathsReport};

use crate::args::{FlowArgs, FlowDiffArgs, FlowDirection, GlobalArgs};
use crate::commands::impact::kinds;
use crate::output::{Output, Report};

fn direction(d: FlowDirection) -> Direction {
    match d {
        FlowDirection::Callees => Direction::Outgoing,
        FlowDirection::Callers => Direction::Incoming,
    }
}

fn notes(step: &FlowStep) -> String {
    let mut notes = Vec::new();
    if let Some(n) = step.candidates {
        notes.push(if n > 1 {
            format!("candidate, 1 of {n}")
        } else {
            "candidate".to_owned()
        });
    } else if step.confidence != "exact" {
        notes.push(format!("{} confidence", step.confidence));
    }
    if step.kind != "CALLS" {
        notes.push(step.kind.to_owned());
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!("  [{}]", notes.join(", "))
    }
}

fn open_end(o: &OpenEnd) -> String {
    let at =
        o.at.as_deref()
            .map(|a| format!("  {a}"))
            .unwrap_or_default();
    format!("{} ({}){at}", o.target, o.resolution)
}

fn step_text(s: &FlowStep) -> String {
    let at =
        s.at.as_deref()
            .map(|a| format!("  {a}"))
            .unwrap_or_default();
    format!("{} -> {}{}{at}", s.source_name, s.target_name, notes(s))
}

/// Renders a trace as an indented tree.
struct Tree<'a> {
    report: &'a FlowReport,
    labels: HashMap<i64, String>,
    children: HashMap<i64, Vec<&'a FlowStep>>,
    open: HashMap<i64, Vec<&'a OpenEnd>>,
    frontier: HashSet<i64>,
}

impl<'a> Tree<'a> {
    fn new(report: &'a FlowReport) -> Self {
        let mut children: HashMap<i64, Vec<&FlowStep>> = HashMap::new();
        for e in &report.edges {
            children
                .entry(Self::near(report.direction, e))
                .or_default()
                .push(e);
        }
        let mut open: HashMap<i64, Vec<&OpenEnd>> = HashMap::new();
        for o in &report.open_ends {
            open.entry(o.source).or_default().push(o);
        }
        Self {
            report,
            labels: report
                .nodes
                .iter()
                .map(|n| (n.entity.entity, n.entity.label()))
                .collect(),
            children,
            open,
            frontier: report.frontier.iter().copied().collect(),
        }
    }

    fn near(direction: Direction, e: &FlowStep) -> i64 {
        match direction {
            Direction::Outgoing => e.source,
            Direction::Incoming => e.target,
        }
    }

    fn far(&self, e: &FlowStep) -> (i64, String) {
        let (id, name) = match self.report.direction {
            Direction::Outgoing => (e.target, &e.target_name),
            Direction::Incoming => (e.source, &e.source_name),
        };
        (
            id,
            self.labels
                .get(&id)
                .cloned()
                .unwrap_or_else(|| name.clone()),
        )
    }

    fn render(&self, out: &mut dyn Write, id: i64, path: &mut Vec<i64>) -> io::Result<()> {
        let pad = "  ".repeat(path.len() + 1);
        path.push(id);
        for e in self.children.get(&id).into_iter().flatten() {
            let (far, name) = self.far(e);
            if e.revisit {
                let mark = if path.contains(&far) {
                    "cycle"
                } else {
                    "shown elsewhere"
                };
                writeln!(out, "{pad}{name}  ({mark}){}", notes(e))?;
            } else {
                writeln!(out, "{pad}{name}{}", notes(e))?;
                self.render(out, far, path)?;
            }
        }
        if let Some(ends) = self.open.get(&id) {
            let names = |resolution: &str| {
                let mut list: Vec<&str> = ends
                    .iter()
                    .filter(|o| o.resolution == resolution)
                    .map(|o| o.target.as_str())
                    .collect();
                list.sort_unstable();
                list.dedup();
                list
            };
            for (resolution, label) in [("unresolved", "unresolved"), ("external", "external")] {
                let list = names(resolution);
                if !list.is_empty() {
                    writeln!(out, "{pad}? {label}: {}", list.join(", "))?;
                }
            }
        }
        if self.frontier.contains(&id) {
            writeln!(out, "{pad}... (not expanded: limit reached)")?;
        }
        path.pop();
        Ok(())
    }
}

impl Report for FlowReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        let what = match self.direction {
            Direction::Outgoing => "Callees",
            Direction::Incoming => "Callers",
        };
        writeln!(
            out,
            "{what} of {} in snap:{}",
            self.root.label(),
            self.snapshot
        )?;
        Tree::new(self).render(out, self.root.entity, &mut Vec::new())?;
        if let Some(reason) = self.truncated {
            writeln!(out, "\nStopped early: {reason}")?;
        }
        Ok(())
    }
}

impl Report for PathsReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "{} paths from {} to {} in snap:{}",
            self.paths.len(),
            self.from.label(),
            self.to.label(),
            self.snapshot
        )?;
        for (i, p) in self.paths.iter().enumerate() {
            let candidate = if p.candidate { ", uses candidates" } else { "" };
            writeln!(
                out,
                "\n#{} length {}, {} confidence{candidate}",
                i + 1,
                p.length,
                p.confidence
            )?;
            for s in &p.steps {
                writeln!(out, "  {}", step_text(s))?;
            }
        }
        if let Some(reason) = self.truncated {
            writeln!(out, "\nStopped early: {reason}")?;
        }
        Ok(())
    }
}

fn entities(out: &mut dyn Write, title: &str, list: &[FlowEntity]) -> io::Result<()> {
    if !list.is_empty() {
        writeln!(out, "\n{title}")?;
        for n in list {
            writeln!(out, "  {}  (depth {})", n.entity.label(), n.depth)?;
        }
    }
    Ok(())
}

fn steps(out: &mut dyn Write, title: &str, list: &[FlowStep]) -> io::Result<()> {
    if !list.is_empty() {
        writeln!(out, "\n{title}")?;
        for s in list {
            writeln!(out, "  {}", step_text(s))?;
        }
    }
    Ok(())
}

impl Report for FlowDiffReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        let what = match self.direction {
            Direction::Outgoing => "callees",
            Direction::Incoming => "callers",
        };
        writeln!(
            out,
            "Flow ({what}) of {}: {} = snap:{} -> {} = snap:{}",
            self.root.label(),
            self.from.revision,
            self.from.snapshot,
            self.to.revision,
            self.to.snapshot
        )?;
        match self.exists {
            [false, true] => writeln!(out, "The symbol is new in the target.")?,
            [true, false] => writeln!(out, "The symbol was removed in the target.")?,
            _ => {}
        }
        if !self.changed() {
            writeln!(out, "No flow changes.")?;
        }
        entities(out, "Now reachable", &self.added_nodes)?;
        entities(out, "No longer reachable", &self.removed_nodes)?;
        steps(out, "Added relationships", &self.added_edges)?;
        steps(out, "Removed relationships", &self.removed_edges)?;
        if !self.changed_edges.is_empty() {
            writeln!(out, "\nChanged resolution")?;
            for c in &self.changed_edges {
                writeln!(
                    out,
                    "  {} -> {}: {} {} -> {} {}",
                    c.after.source_name,
                    c.after.target_name,
                    c.before.resolution,
                    c.before.confidence,
                    c.after.resolution,
                    c.after.confidence
                )?;
            }
        }
        for (title, list) in [
            ("New open ends", &self.added_open_ends),
            ("Resolved or removed open ends", &self.removed_open_ends),
        ] {
            if !list.is_empty() {
                writeln!(out, "\n{title}")?;
                for o in list {
                    writeln!(out, "  {}: {}", o.source_name, open_end(o))?;
                }
            }
        }
        entities(
            out,
            "Callers that may observe the change",
            &self.affected_callers,
        )?;
        if let Some(reason) = self.truncated {
            writeln!(out, "\nStopped early: {reason}")?;
        }
        Ok(())
    }
}

fn budget(depth: u32, max_nodes: usize, cancel: &CancellationToken) -> Budget {
    Budget::default()
        .with_depth(depth)
        .with_nodes(max_nodes)
        .with_cancel(cancel.clone())
}

/// Runs `flow`.
pub fn run(
    engine: &Engine,
    args: &FlowArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let kinds = kinds(&args.kinds);
    let budget = budget(args.depth, args.max_nodes, cancel);
    if let (Some(from), Some(to)) = (&args.from_symbol, &args.to_symbol) {
        let report =
            engine.flow_paths(&args.path, from, to, &kinds, &budget.with_paths(args.top_k))?;
        let truncated = report.truncated.is_some();
        out.emit("flow", &report, truncated, &[])?;
        return Ok(crate::exit::completed(truncated));
    }
    let symbol = args.symbol.as_deref().unwrap_or_default();
    let report = engine.flow(
        &args.path,
        symbol,
        direction(args.direction),
        &kinds,
        &budget,
    )?;
    let truncated = report.truncated.is_some();
    out.emit("flow", &report, truncated, &[])?;
    Ok(crate::exit::completed(truncated))
}

/// Runs `flow-diff`.
pub fn diff(
    engine: &Engine,
    args: &FlowDiffArgs,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let request = FlowDiffRequest {
        from: args.from.clone(),
        to: args.to.clone(),
        symbol: args.symbol.clone(),
        direction: direction(args.direction),
        kinds: kinds(&args.kinds),
    };
    let report = engine.flow_diff(
        &args.path,
        &config,
        &request,
        &budget(args.depth, args.max_nodes, cancel),
    )?;
    let truncated = report.truncated.is_some();
    out.emit("flow-diff", &report, truncated, &[])?;
    Ok(crate::exit::completed(truncated))
}
