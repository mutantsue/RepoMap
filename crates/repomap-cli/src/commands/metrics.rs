//! `repomap metrics`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_core::{CancellationToken, Diagnostic, SnapshotKind};
use repomap_engine::metrics::{FileMetrics, FunctionMetrics, Summary};
use repomap_engine::{Engine, MetricsReport, MetricsRequest};

use super::diff::describe;
use crate::args::{GlobalArgs, MetricsArgs};
use crate::output::{Output, Report};

fn flags(f: &FunctionMetrics) -> String {
    if f.flags.is_empty() {
        return String::new();
    }
    let labels: Vec<&str> = f.flags.iter().map(|x| x.label()).collect();
    format!("  [{}]", labels.join(", "))
}

fn write_functions(out: &mut dyn Write, title: &str, rows: &[FunctionMetrics]) -> io::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    writeln!(out, "\n{title}")?;
    writeln!(
        out,
        "  {:>5} {:>5} {:>5} {:>4} {:>4}  function",
        "cc", "nest", "lines", "in", "out"
    )?;
    for f in rows {
        writeln!(
            out,
            "  {:>5} {:>5} {:>5} {:>4} {:>4}  {} ({}:{}){}",
            f.complexity,
            f.nesting,
            f.lines,
            f.fan_in,
            f.fan_out,
            f.qualified_name,
            f.path,
            f.line,
            flags(f)
        )?;
    }
    Ok(())
}

fn write_files(out: &mut dyn Write, rows: &[FileMetrics], git: bool) -> io::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    writeln!(out, "\nFiles")?;
    write!(
        out,
        "  {:>6} {:>5} {:>5} {:>5} {:>4} {:>4}",
        "cc", "max", "funcs", "lines", "in", "out"
    )?;
    if git {
        write!(out, " {:>7}", "changes")?;
    }
    writeln!(out, "  path")?;
    for f in rows {
        write!(
            out,
            "  {:>6} {:>5} {:>5} {:>5} {:>4} {:>4}",
            f.complexity, f.max_complexity, f.functions, f.lines, f.fan_in, f.fan_out
        )?;
        if git {
            write!(out, " {:>7}", f.changes)?;
        }
        writeln!(out, "  {}", f.path)?;
    }
    Ok(())
}

fn write_summary(out: &mut dyn Write, s: &Summary) -> io::Result<()> {
    writeln!(
        out,
        "{} files, {} lines, {} functions; complexity mean {:.1}, max {}",
        s.files, s.lines, s.functions, s.average_complexity, s.max_complexity
    )?;
    writeln!(
        out,
        "{} large, {} complex, {} deeply nested",
        s.large_functions, s.complex_functions, s.deeply_nested
    )?;
    if s.unmeasured > 0 {
        writeln!(out, "{}", unmeasured(s.unmeasured))?;
    }
    Ok(())
}

fn unmeasured(count: u32) -> String {
    format!("{count} functions were analyzed before complexity was recorded and are left out")
}

impl Report for MetricsReport {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        write!(out, "Metrics of {}", describe(&self.target))?;
        if let Some(scope) = &self.scope {
            write!(out, " under {scope}/")?;
        }
        writeln!(out)?;
        write_summary(out, &self.summary)?;
        let t = &self.thresholds;
        writeln!(
            out,
            "Flags: large > {} lines, complex >= {}, deep >= {} levels",
            t.large_function_lines, t.complex_function, t.deep_nesting
        )?;
        write_functions(out, "Most complex functions", &self.functions)?;
        write_functions(out, "Largest functions", &self.largest)?;
        write_files(out, &self.files, self.history.is_some())?;
        match (&self.history, &self.history_note) {
            (Some(h), _) => {
                let more = if h.truncated { ", more not read" } else { "" };
                writeln!(
                    out,
                    "\nHotspots (changes x complexity over {} commits from {}{more})",
                    h.commits,
                    h.head.chars().take(12).collect::<String>()
                )?;
                if self.hotspots.is_empty() {
                    writeln!(out, "  none: no file in scope changed")?;
                }
                for f in &self.hotspots {
                    writeln!(
                        out,
                        "  {:>8.0}  {:>4} changes  cc {:>4}  {}",
                        f.hotspot, f.changes, f.complexity, f.path
                    )?;
                }
            }
            (None, Some(note)) => writeln!(out, "\nHotspots: {note}")?,
            (None, None) => {}
        }
        if let Some(c) = &self.comparison {
            writeln!(out, "\nCompared with {}", describe(&c.base))?;
            let (a, b) = (&c.summary, &self.summary);
            writeln!(
                out,
                "  functions {} -> {}, complexity mean {:.1} -> {:.1}, max {} -> {}, complex {} -> {}",
                a.functions,
                b.functions,
                a.average_complexity,
                b.average_complexity,
                a.max_complexity,
                b.max_complexity,
                a.complex_functions,
                b.complex_functions
            )?;
            if c.summary.unmeasured > 0 {
                writeln!(out, "  base: {}", unmeasured(c.summary.unmeasured))?;
            }
            if c.functions.is_empty() {
                writeln!(out, "  no function changed complexity")?;
            }
            for d in &c.functions {
                let show = |v: Option<u32>| v.map_or("-".to_owned(), |v| v.to_string());
                writeln!(
                    out,
                    "  {:>+4}  {:>3} -> {:<3}  {} ({})",
                    d.complexity_change(),
                    show(d.before),
                    show(d.after),
                    d.qualified_name,
                    d.path
                )?;
            }
            if c.changed > c.functions.len() {
                writeln!(out, "  and {} more", c.changed - c.functions.len())?;
            }
        }
        Ok(())
    }
}

/// Runs `metrics`.
pub fn run(
    engine: &Engine,
    args: &MetricsArgs,
    global: &GlobalArgs,
    cancel: &CancellationToken,
    out: &mut Output,
) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let request = MetricsRequest {
        revision: args.rev.clone(),
        compare: args.compare.clone(),
        scope: args.scope.clone(),
        limit: args.limit,
        history_commits: args.history,
        include_candidates: args.include_candidates,
    };
    let report = engine.metrics(&args.path, &config, &request, cancel)?;
    let mut notes = Vec::new();
    let mut refs = vec![&report.target];
    if let Some(c) = &report.comparison {
        refs.push(&c.base);
    }
    for r in refs {
        if r.analyzed_now && r.kind == SnapshotKind::GitCommit {
            notes.push(Diagnostic::info(
                "analyzed-on-demand",
                format!(
                    "{} had not been analyzed; analyzed it from Git objects",
                    r.revision
                ),
            ));
        }
    }
    out.emit("metrics", &report, false, &notes)?;
    Ok(0)
}
