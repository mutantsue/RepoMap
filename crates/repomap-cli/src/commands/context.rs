//! `repomap context`.

use std::io::{self, Write};

use anyhow::Result;
use repomap_core::Diagnostic;
use repomap_engine::context::{self, Style};
use repomap_engine::{ContextBundle, ContextRequest, Engine, Target};
use serde::{Serialize, Serializer};

use crate::args::{ContextArgs, ContextStyle, GlobalArgs};
use crate::output::{Output, Report};

/// A bundle with its text rendering choice; JSON is the bundle itself.
struct Rendered {
    bundle: ContextBundle,
    style: Style,
}

impl Serialize for Rendered {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.bundle.serialize(serializer)
    }
}

impl Report for Rendered {
    fn write_text(&self, out: &mut dyn Write) -> io::Result<()> {
        out.write_all(context::render(&self.bundle, self.style).as_bytes())
    }
}

/// Runs `context`.
pub fn run(
    engine: &Engine,
    args: &ContextArgs,
    global: &GlobalArgs,
    out: &mut Output,
) -> Result<u8> {
    let config = super::load_config(engine, Some(&args.path), global)?;
    let target = match (&args.symbol, &args.file) {
        (Some(symbol), _) => Target::Symbol(symbol.clone()),
        (None, Some(file)) => Target::File(file.clone()),
        (None, None) => anyhow::bail!("pass --symbol or --file"),
    };
    let request = ContextRequest {
        target,
        max_tokens: args.budget.unwrap_or(config.context.max_tokens),
        include_flow: args.include_flow || args.style == ContextStyle::Mermaid,
        include_history: args.include_history,
        include_tests: config.context.include_tests && !args.no_tests,
        depth: args.depth,
        preview: args.preview,
    };
    let bundle = engine.context(&args.path, &request)?;
    let mut diagnostics = Vec::new();
    if !bundle.redactions.is_empty() {
        diagnostics.push(Diagnostic::warning(
            "secrets-redacted",
            format!(
                "{} values that look like secrets were replaced with [REDACTED:...]",
                bundle.redactions.len()
            ),
        ));
    }
    let omitted_by_budget = bundle
        .omitted
        .iter()
        .filter(|o| o.reason == "budget")
        .count();
    let truncated = omitted_by_budget > 0 || bundle.sections.iter().any(|s| s.truncated);
    let style = match args.style {
        ContextStyle::Markdown => Style::Markdown,
        ContextStyle::Text => Style::Text,
        ContextStyle::Mermaid => Style::Mermaid,
    };
    out.emit(
        "context",
        &Rendered { bundle, style },
        truncated,
        &diagnostics,
    )?;
    // Leaving candidates out is the point of a budget, not a failure.
    Ok(0)
}
