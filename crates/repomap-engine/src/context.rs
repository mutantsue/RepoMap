//! AI context bundles: the code around a symbol or file, ranked by
//! relevance and packed into a token budget.
//!
//! A bundle contains the target's source, what it calls, what calls it,
//! related tests, an optional flow summary with a Mermaid diagram, and the
//! symbol's history. Candidates are ranked, then included until the budget
//! is spent; everything left out is listed with the reason. Source text
//! comes from disk only when it still matches the snapshot, and every piece
//! of text passes the secret scanner before it is included.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use repomap_analysis::algo;
use repomap_core::secrets;
use repomap_core::{
    AppDirs, Budget, Confidence, ContentHash, Direction, EdgeKind, EntityId, EntityKind, GraphRead,
    SnapshotId,
};
use repomap_storage::paths::display_path;
use repomap_storage::{GraphIndex, StoredEntity};
use rusqlite::Connection;
use serde::Serialize;

use crate::error::{Error, Result};
use crate::target::{EntityRef, Target};

/// Longest snippet, in lines, before it is shortened.
const MAX_SNIPPET_LINES: usize = 300;
/// Estimated tokens for a section heading and fences.
const SECTION_OVERHEAD: usize = 12;

/// Estimates tokens as one per four characters (rounded up). Real
/// tokenizers differ by model; the estimate is deliberately simple and
/// slightly pessimistic for code.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// What to put in the bundle.
#[derive(Debug, Clone)]
pub struct ContextRequest {
    /// The symbol or file the bundle is about.
    pub target: Target,
    /// Token budget.
    pub max_tokens: usize,
    /// Add a flow summary and Mermaid diagram.
    pub include_flow: bool,
    /// Add the symbol's history.
    pub include_history: bool,
    /// Add related tests.
    pub include_tests: bool,
    /// How far to look for callers and callees.
    pub depth: u32,
    /// Plan only: report sections and token estimates without content.
    pub preview: bool,
}

/// The role of a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    /// What the bundle is about.
    Overview,
    /// The target's source.
    Target,
    /// The declaration that contains the target.
    Container,
    /// Call flow summary.
    Flow,
    /// Something the target calls.
    Callee,
    /// Something that calls or uses the target.
    Caller,
    /// A related test.
    Test,
    /// How the target changed over time.
    History,
}

/// One part of the bundle.
#[derive(Debug, Clone, Serialize)]
pub struct Section {
    /// Role.
    pub kind: SectionKind,
    /// Heading.
    pub title: String,
    /// Why it is relevant.
    pub reason: String,
    /// The entity it shows, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<EntityRef>,
    /// Line range of the shown source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
    /// Source language, for code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<&'static str>,
    /// Relevance score used for ranking.
    pub relevance: f64,
    /// Estimated tokens.
    pub tokens: usize,
    /// Whether the content was shortened.
    pub truncated: bool,
    /// The content (empty in a preview).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content: String,
}

/// A candidate that was left out.
#[derive(Debug, Clone, Serialize)]
pub struct Omission {
    /// Heading it would have had.
    pub title: String,
    /// `budget`, `source-unavailable`, or `changed-since-snapshot`.
    pub reason: &'static str,
    /// Estimated tokens, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<usize>,
}

/// A value replaced by the secret scanner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextRedaction {
    /// File.
    pub path: String,
    /// Line in the file.
    pub line: u32,
    /// What was found.
    pub kind: &'static str,
}

/// A context bundle.
#[derive(Debug, Clone, Serialize)]
pub struct ContextBundle {
    /// Snapshot the bundle describes.
    pub snapshot: i64,
    /// The target.
    pub target: EntityRef,
    /// Token budget.
    pub max_tokens: usize,
    /// Estimated tokens used by the included sections.
    pub used_tokens: usize,
    /// Whether this is a preview without content.
    pub preview: bool,
    /// Included sections, in reading order.
    pub sections: Vec<Section>,
    /// Candidates left out, most relevant first.
    pub omitted: Vec<Omission>,
    /// Redacted secrets.
    pub redactions: Vec<ContextRedaction>,
    /// Mermaid diagram of the local call flow (with `include_flow`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mermaid: Option<String>,
}

struct Candidate {
    section: Section,
    redactions: Vec<ContextRedaction>,
}

/// Reads source text for the snapshot, only when it still matches.
struct Sources<'a> {
    root: &'a Path,
    hashes: HashMap<PathBuf, ContentHash>,
    cache: HashMap<PathBuf, std::result::Result<String, &'static str>>,
}

impl Sources<'_> {
    fn text(&mut self, path: &Path) -> std::result::Result<&str, &'static str> {
        if !self.cache.contains_key(path) {
            let loaded = match (std::fs::read(self.root.join(path)), self.hashes.get(path)) {
                (Ok(bytes), Some(hash)) if ContentHash::of(&bytes) == *hash => {
                    Ok(repomap_core::SourceText::from_bytes(&bytes).text)
                }
                (Ok(_), Some(_)) => Err("changed-since-snapshot"),
                _ => Err("source-unavailable"),
            };
            self.cache.insert(path.to_path_buf(), loaded);
        }
        match &self.cache[path] {
            Ok(text) => Ok(text),
            Err(reason) => Err(reason),
        }
    }
}

fn language_name(entity: &StoredEntity) -> Option<&'static str> {
    entity.language.map(|l| l.as_str())
}

fn confidence_weight(c: Confidence) -> f64 {
    match c {
        Confidence::Exact => 1.0,
        Confidence::High => 0.9,
        Confidence::Medium => 0.7,
        Confidence::Low => 0.5,
    }
}

struct Builder<'a> {
    graph: &'a GraphIndex<'a>,
    entities: HashMap<EntityId, &'a StoredEntity>,
    sources: Sources<'a>,
    candidates: Vec<Candidate>,
    omitted: Vec<Omission>,
    taken: HashMap<EntityId, usize>,
}

impl Builder<'_> {
    fn title(&self, id: EntityId) -> String {
        EntityRef::of(self.graph, id).map_or_else(|| format!("id:{}", id.get()), |r| r.label())
    }

    /// Adds the source of `id` as a candidate section.
    fn code(&mut self, id: EntityId, kind: SectionKind, reason: String, relevance: f64) {
        if let Some(&at) = self.taken.get(&id) {
            if self.candidates[at].section.relevance < relevance {
                self.candidates[at].section.relevance = relevance;
            }
            return;
        }
        let Some(entity) = self.entities.get(&id).copied() else {
            return;
        };
        let Some(path) = entity.path.clone() else {
            return;
        };
        let title = self.title(id);
        let text = match self.sources.text(&path) {
            Ok(text) => text,
            Err(reason) => {
                self.omitted.push(Omission {
                    title,
                    reason,
                    tokens: None,
                });
                return;
            }
        };
        let all: Vec<&str> = text.lines().collect();
        let (first, last) = match (entity.kind, entity.span) {
            (EntityKind::File, _) | (_, None) => (1, all.len().max(1)),
            (_, Some(span)) => (
                span.start_line as usize,
                (span.end_line as usize).max(span.start_line as usize),
            ),
        };
        let first = first.clamp(1, all.len().max(1));
        let last = last.clamp(first, all.len().max(first));
        let mut body: Vec<&str> = all
            .get(first - 1..last)
            .map(<[&str]>::to_vec)
            .unwrap_or_default();
        let truncated = body.len() > MAX_SNIPPET_LINES;
        let hidden = body.len().saturating_sub(MAX_SNIPPET_LINES);
        body.truncate(MAX_SNIPPET_LINES);
        let mut content = body.join("\n");
        if truncated {
            let _ = write!(content, "\n… {hidden} more lines");
        }
        let (content, found) = secrets::redact(&content);
        let display = display_path(&path);
        let redactions = found
            .into_iter()
            .map(|r| ContextRedaction {
                path: display.clone(),
                line: u32::try_from(first + r.line - 1).unwrap_or(u32::MAX),
                kind: r.kind,
            })
            .collect();
        self.taken.insert(id, self.candidates.len());
        self.candidates.push(Candidate {
            section: Section {
                kind,
                title,
                reason,
                entity: EntityRef::of(self.graph, id),
                lines: Some((
                    u32::try_from(first).unwrap_or(u32::MAX),
                    u32::try_from(first + body.len().max(1) - 1).unwrap_or(u32::MAX),
                )),
                language: language_name(entity),
                relevance,
                tokens: estimate_tokens(&content) + SECTION_OVERHEAD,
                truncated,
                content,
            },
            redactions,
        });
    }

    /// Adds a generated text section.
    fn text(
        &mut self,
        kind: SectionKind,
        title: String,
        reason: String,
        relevance: f64,
        content: String,
    ) {
        let (content, _) = secrets::redact(&content);
        self.candidates.push(Candidate {
            section: Section {
                kind,
                title,
                reason,
                entity: None,
                lines: None,
                language: None,
                relevance,
                tokens: estimate_tokens(&content) + SECTION_OVERHEAD,
                truncated: false,
                content,
            },
            redactions: Vec::new(),
        });
    }
}

fn mermaid_label(text: &str) -> String {
    text.replace('"', "#quot;")
}

fn mermaid(
    graph: &GraphIndex<'_>,
    target: EntityId,
    callees: &algo::Trace,
    callers: &[(EntityId, EntityId, bool)],
) -> String {
    let mut out = String::from("flowchart LR\n");
    let mut declared: BTreeMap<i64, String> = BTreeMap::new();
    let mut node = |id: EntityId, out: &mut String| {
        if let std::collections::btree_map::Entry::Vacant(e) = declared.entry(id.get()) {
            let name = graph
                .node(id)
                .map(|n| n.qualified_name.to_owned())
                .unwrap_or_default();
            let _ = writeln!(out, "    n{}[\"{}\"]", id.get(), mermaid_label(&name));
            e.insert(name);
        }
    };
    node(target, &mut out);
    let _ = writeln!(out, "    style n{} stroke-width:3px", target.get());
    for e in &callees.edges {
        node(e.source, &mut out);
        node(e.target, &mut out);
    }
    for &(source, dest, _) in callers {
        node(source, &mut out);
        node(dest, &mut out);
    }
    for e in &callees.edges {
        let arrow = if e.resolution == repomap_core::Resolution::Candidates {
            "-.->"
        } else {
            "-->"
        };
        let _ = writeln!(out, "    n{} {arrow} n{}", e.source.get(), e.target.get());
    }
    for &(source, dest, candidate) in callers {
        let arrow = if candidate { "-.->" } else { "-->" };
        let _ = writeln!(out, "    n{} {arrow} n{}", source.get(), dest.get());
    }
    out
}

/// Builds a context bundle from the current snapshot.
pub fn build(
    dirs: &AppDirs,
    conn: &Connection,
    root: &Path,
    snapshot: SnapshotId,
    request: &ContextRequest,
) -> Result<ContextBundle> {
    let stored = repomap_storage::load_graph(conn, snapshot)?;
    let graph = GraphIndex::new(&stored);
    let target = request.target.find(&graph, root)?.ok_or_else(|| {
        Error::Usage(format!(
            "{} is not in snapshot snap:{}",
            request.target.describe(),
            snapshot.get()
        ))
    })?;
    let target_ref =
        EntityRef::of(&graph, target).ok_or_else(|| Error::Usage("target vanished".to_owned()))?;
    let hashes = stored
        .entities
        .iter()
        .filter(|e| e.kind == EntityKind::File)
        .filter_map(|e| Some((e.path.clone()?, e.content_hash?)))
        .collect();
    let mut b = Builder {
        graph: &graph,
        entities: stored.entities.iter().map(|e| (e.id, e)).collect(),
        sources: Sources {
            root,
            hashes,
            cache: HashMap::new(),
        },
        candidates: Vec::new(),
        omitted: Vec::new(),
        taken: HashMap::new(),
    };
    let depth = request.depth.max(1);
    let budget = Budget::default().with_depth(depth).with_nodes(500);

    b.code(target, SectionKind::Target, "the target".to_owned(), 900.0);

    if let Some(parent) = graph.node(target).and_then(|n| n.parent)
        && graph
            .node(parent)
            .is_some_and(|p| p.kind == EntityKind::Symbol)
        && let Some(entity) = b.entities.get(&parent).copied()
        && let (Some(path), Some(span)) = (entity.path.clone(), entity.span)
        && let Ok(text) = b.sources.text(&path)
        && let Some(line) = text
            .lines()
            .nth(span.start_line.saturating_sub(1) as usize)
            .map(|l| l.trim_end().to_owned())
    {
        let title = b.title(parent);
        let content = line;
        let language = language_name(entity);
        b.text(
            SectionKind::Container,
            title,
            "declares the target".to_owned(),
            600.0,
            content,
        );
        if let Some(last) = b.candidates.last_mut() {
            last.section.language = language;
            last.section.entity = EntityRef::of(&graph, parent);
            last.section.lines = Some((span.start_line, span.start_line));
        }
    }

    // Callees: what the target (and what it contains) calls.
    let seeds = algo::expand(&graph, &[target]);
    let callees = algo::trace(&graph, target, Direction::Outgoing, &[], &budget);
    // Candidate resolutions are guesses: rank them below resolved calls.
    let mut edge_weight: HashMap<EntityId, f64> = HashMap::new();
    for e in &callees.edges {
        let candidate = if e.resolution == repomap_core::Resolution::Candidates {
            0.5
        } else {
            1.0
        };
        edge_weight
            .entry(e.target)
            .or_insert(confidence_weight(e.confidence) * candidate);
    }
    for n in callees.nodes.iter().skip(1) {
        if seeds.contains(&n.id)
            || graph
                .node(n.id)
                .is_none_or(|x| x.kind != EntityKind::Symbol)
        {
            continue;
        }
        let weight = edge_weight.get(&n.id).copied().unwrap_or(0.5);
        let reason = if n.depth == 1 {
            "called by the target".to_owned()
        } else {
            format!("reached from the target in {} calls", n.depth)
        };
        b.code(
            n.id,
            SectionKind::Callee,
            reason,
            500.0 / f64::from(n.depth) * weight,
        );
    }

    // Callers and users, and tests among them.
    let users = algo::impact(
        &graph,
        &seeds,
        &[
            EdgeKind::Calls,
            EdgeKind::References,
            EdgeKind::Inherits,
            EdgeKind::Implements,
        ],
        &Budget::default().with_depth(depth + 2).with_nodes(500),
    );
    let mut direct_callers: Vec<(EntityId, EntityId, bool)> = Vec::new();
    for r in &users.reached {
        let Some(node) = graph.node(r.id) else {
            continue;
        };
        if node.kind != EntityKind::Symbol {
            continue;
        }
        let test = algo::is_test_symbol(&node);
        let weight = confidence_weight(r.confidence) * if r.candidate { 0.5 } else { 1.0 };
        if test {
            if request.include_tests {
                let reason = format!("test that reaches the target in {} steps", r.depth);
                b.code(
                    r.id,
                    SectionKind::Test,
                    reason,
                    300.0 / f64::from(r.depth) * weight,
                );
            }
        } else if r.depth <= depth {
            let via = r.path.first().map_or("uses", |s| s.kind.as_str());
            let reason = if r.depth == 1 {
                format!("{} the target", via.to_lowercase())
            } else {
                format!("depends on the target through {} steps", r.depth)
            };
            b.code(
                r.id,
                SectionKind::Caller,
                reason,
                450.0 / f64::from(r.depth) * weight,
            );
        }
        if r.depth == 1
            && let Some(step) = r.path.first()
        {
            direct_callers.push((r.id, step.target, r.candidate));
        }
    }
    if request.include_tests {
        let subjects: Vec<String> = seeds
            .iter()
            .filter_map(|&id| graph.node(id)?.path)
            .filter(|p| !algo::is_test_path(p))
            .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect();
        for file in graph.files() {
            let Some(path) = graph.node(file).and_then(|n| n.path) else {
                continue;
            };
            if algo::test_subject(path).is_some_and(|s| subjects.contains(&s)) {
                b.code(
                    file,
                    SectionKind::Test,
                    "test file named after the target's module".to_owned(),
                    150.0,
                );
            }
        }
    }

    let mut mermaid_text = None;
    if request.include_flow {
        let mut summary = String::new();
        let names = |id: EntityId| {
            graph
                .node(id)
                .map(|n| n.qualified_name.to_owned())
                .unwrap_or_default()
        };
        let mut children: BTreeMap<EntityId, Vec<&algo::FlowEdge>> = BTreeMap::new();
        for e in callees.edges.iter().filter(|e| !e.revisit) {
            children.entry(e.source).or_default().push(e);
        }
        fn walk(
            out: &mut String,
            id: EntityId,
            indent: usize,
            children: &BTreeMap<EntityId, Vec<&algo::FlowEdge>>,
            names: &dyn Fn(EntityId) -> String,
        ) {
            for e in children.get(&id).into_iter().flatten() {
                let mark = if e.resolution == repomap_core::Resolution::Candidates {
                    " (candidate)"
                } else {
                    ""
                };
                let _ = writeln!(out, "{}- {}{mark}", "  ".repeat(indent), names(e.target));
                walk(out, e.target, indent + 1, children, names);
            }
        }
        let _ = writeln!(summary, "{} calls:", names(target));
        walk(&mut summary, target, 0, &children, &names);
        if children.is_empty() {
            summary.push_str("- (nothing inside the project)\n");
        }
        let open = callees.dangling.len();
        if open > 0 {
            let _ = writeln!(
                summary,
                "\n{open} calls leave the project or are unresolved."
            );
        }
        if !direct_callers.is_empty() {
            let _ = writeln!(summary, "\nCalled by:");
            for (caller, _, candidate) in &direct_callers {
                let mark = if *candidate { " (candidate)" } else { "" };
                let _ = writeln!(summary, "- {}{mark}", names(*caller));
            }
        }
        b.text(
            SectionKind::Flow,
            "Call flow".to_owned(),
            "static call flow around the target".to_owned(),
            800.0,
            summary,
        );
        mermaid_text = Some(mermaid(&graph, target, &callees, &direct_callers));
    }

    if request.include_history && target_ref.kind == "symbol" {
        match crate::changes::history(dirs, root, &format!("id:{}", target.get())) {
            Ok(history) => {
                let mut text = String::new();
                if history.names.len() > 1 {
                    let _ = writeln!(text, "Names: {}", history.names.join(" → "));
                }
                if history.paths.len() > 1 {
                    let paths: Vec<String> =
                        history.paths.iter().map(|p| display_path(p)).collect();
                    let _ = writeln!(text, "Files: {}", paths.join(" → "));
                }
                for e in &history.entries {
                    let commit = e
                        .git_commit
                        .as_deref()
                        .map(|c| format!(" {}", &c[..c.len().min(12)]))
                        .unwrap_or_default();
                    let _ = writeln!(
                        text,
                        "- snap:{}{commit}: {} {}",
                        e.snapshot, e.change, e.qualified_name
                    );
                }
                for r in &history.related {
                    let _ = writeln!(
                        text,
                        "- {} {} {} ({})",
                        r.direction,
                        r.relation.to_lowercase(),
                        r.qualified_name,
                        r.confidence
                    );
                }
                b.text(
                    SectionKind::History,
                    "History".to_owned(),
                    "how the target changed".to_owned(),
                    350.0,
                    text,
                );
            }
            Err(e) => tracing::debug!(error = %e, "no history for context target"),
        }
    }

    // Overview: always first and always included.
    let count = |kind: SectionKind| {
        b.candidates
            .iter()
            .filter(|c| c.section.kind == kind)
            .count()
    };
    let overview = format!(
        "{} `{}`{} in snapshot snap:{}.\nCandidates: {} callees, {} callers, {} tests.",
        target_ref.symbol_kind.unwrap_or(target_ref.kind),
        if target_ref.kind == "file" {
            target_ref.path.clone().unwrap_or_default()
        } else {
            target_ref.qualified_name.clone()
        },
        target_ref
            .path
            .as_deref()
            .filter(|_| target_ref.kind != "file")
            .map(|p| format!(" in {p}"))
            .unwrap_or_default(),
        snapshot.get(),
        count(SectionKind::Callee),
        count(SectionKind::Caller),
        count(SectionKind::Test),
    );
    b.text(
        SectionKind::Overview,
        "Overview".to_owned(),
        "what this bundle is about".to_owned(),
        f64::INFINITY,
        overview,
    );

    // Pack by relevance.
    let Builder {
        candidates,
        mut omitted,
        ..
    } = b;
    let mut ranked = candidates;
    ranked.sort_by(|a, b| b.section.relevance.total_cmp(&a.section.relevance));
    let mut used = 0usize;
    let mut sections = Vec::new();
    let mut redactions = Vec::new();
    for mut c in ranked {
        let remaining = request.max_tokens.saturating_sub(used);
        if c.section.tokens > remaining {
            // The target is worth shortening rather than dropping.
            if c.section.kind == SectionKind::Target && remaining > SECTION_OVERHEAD + 16 {
                let keep_chars = (remaining - SECTION_OVERHEAD - 8) * 4;
                let cut: String = c.section.content.chars().take(keep_chars).collect();
                let cut = match cut.rfind('\n') {
                    Some(at) => cut[..at].to_owned(),
                    None => cut,
                };
                c.section.content = format!("{cut}\n… shortened to fit the budget");
                c.section.tokens = estimate_tokens(&c.section.content) + SECTION_OVERHEAD;
                c.section.truncated = true;
            } else if c.section.kind != SectionKind::Overview {
                omitted.push(Omission {
                    title: c.section.title,
                    reason: "budget",
                    tokens: Some(c.section.tokens),
                });
                continue;
            }
        }
        used += c.section.tokens;
        redactions.extend(c.redactions);
        sections.push(c.section);
    }
    sections.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| b.relevance.total_cmp(&a.relevance))
    });
    if request.preview {
        for s in &mut sections {
            s.content.clear();
        }
    }
    for s in &mut sections {
        if !s.relevance.is_finite() {
            s.relevance = 1000.0;
        }
        s.relevance = (s.relevance * 10.0).round() / 10.0;
    }
    Ok(ContextBundle {
        snapshot: snapshot.get(),
        target: target_ref,
        max_tokens: request.max_tokens,
        used_tokens: used,
        preview: request.preview,
        sections,
        omitted,
        redactions,
        mermaid: mermaid_text,
    })
}

/// How to render a bundle as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Markdown with fenced code blocks (for pasting into AI tools).
    Markdown,
    /// Plain text.
    Text,
    /// Only the Mermaid diagram.
    Mermaid,
}

fn fence(content: &str) -> &'static str {
    if content.contains("```") {
        "~~~~"
    } else {
        "```"
    }
}

/// Renders a bundle.
pub fn render(bundle: &ContextBundle, style: Style) -> String {
    let mut out = String::new();
    match style {
        Style::Mermaid => {
            out.push_str(bundle.mermaid.as_deref().unwrap_or("flowchart LR\n"));
        }
        Style::Markdown => {
            let _ = writeln!(out, "# Context: {}\n", bundle.target.label());
            for s in &bundle.sections {
                let lines = s
                    .lines
                    .map(|(a, b)| format!(" (lines {a}-{b})"))
                    .unwrap_or_default();
                let heading = match s.kind {
                    SectionKind::Overview => "Overview".to_owned(),
                    _ => format!("{}: {}{lines}", kind_label(s.kind), s.title),
                };
                let _ = writeln!(out, "## {heading}\n");
                if s.kind != SectionKind::Overview {
                    let _ = writeln!(out, "_{}_\n", s.reason);
                }
                if bundle.preview {
                    let _ = writeln!(out, "≈{} tokens\n", s.tokens);
                } else if s.language.is_some()
                    || matches!(
                        s.kind,
                        SectionKind::Target
                            | SectionKind::Callee
                            | SectionKind::Caller
                            | SectionKind::Test
                    )
                {
                    let f = fence(&s.content);
                    let _ = writeln!(out, "{f}{}\n{}\n{f}\n", s.language.unwrap_or(""), s.content);
                } else {
                    let _ = writeln!(out, "{}\n", s.content.trim_end());
                }
            }
            if let Some(m) = bundle.mermaid.as_deref().filter(|_| !bundle.preview) {
                let _ = writeln!(out, "## Diagram\n\n```mermaid\n{}```\n", m);
            }
            if !bundle.omitted.is_empty() {
                let _ = writeln!(out, "## Omitted\n");
                for o in bundle.omitted.iter().take(OMITTED_SHOWN) {
                    let tokens = o
                        .tokens
                        .map(|t| format!(", ≈{t} tokens"))
                        .unwrap_or_default();
                    let _ = writeln!(out, "- {} ({}{tokens})", o.title, o.reason);
                }
                more(&mut out, bundle.omitted.len());
                out.push('\n');
            }
            if !bundle.redactions.is_empty() {
                let _ = writeln!(out, "## Redacted\n");
                for r in &bundle.redactions {
                    let _ = writeln!(out, "- {}:{} {}", r.path, r.line, r.kind);
                }
                out.push('\n');
            }
            let _ = writeln!(
                out,
                "---\n≈{} of {} tokens, snapshot snap:{}",
                bundle.used_tokens, bundle.max_tokens, bundle.snapshot
            );
        }
        Style::Text => {
            let _ = writeln!(out, "Context: {}", bundle.target.label());
            for s in &bundle.sections {
                let lines = s
                    .lines
                    .map(|(a, b)| format!(" (lines {a}-{b})"))
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "\n== {}: {}{lines} — {}",
                    kind_label(s.kind),
                    s.title,
                    s.reason
                );
                if bundle.preview {
                    let _ = writeln!(out, "≈{} tokens", s.tokens);
                } else {
                    let _ = writeln!(out, "{}", s.content.trim_end());
                }
            }
            if !bundle.omitted.is_empty() {
                let _ = writeln!(out, "\n== Omitted");
                for o in bundle.omitted.iter().take(OMITTED_SHOWN) {
                    let _ = writeln!(out, "- {} ({})", o.title, o.reason);
                }
                more(&mut out, bundle.omitted.len());
            }
            if !bundle.redactions.is_empty() {
                let _ = writeln!(out, "\n== Redacted {} values", bundle.redactions.len());
            }
            let _ = writeln!(
                out,
                "\n≈{} of {} tokens",
                bundle.used_tokens, bundle.max_tokens
            );
        }
    }
    out
}

/// Omitted candidates listed in text renderings (JSON lists all).
const OMITTED_SHOWN: usize = 15;

fn more(out: &mut String, total: usize) {
    if total > OMITTED_SHOWN {
        let _ = writeln!(out, "- … and {} more", total - OMITTED_SHOWN);
    }
}

fn kind_label(kind: SectionKind) -> &'static str {
    match kind {
        SectionKind::Overview => "Overview",
        SectionKind::Target => "Target",
        SectionKind::Container => "Declared in",
        SectionKind::Flow => "Flow",
        SectionKind::Callee => "Calls",
        SectionKind::Caller => "Used by",
        SectionKind::Test => "Test",
        SectionKind::History => "History",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_estimate_rounds_up() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("가나다라"), 1);
    }

    #[test]
    fn fences_avoid_collisions() {
        assert_eq!(fence("let x = 1;"), "```");
        assert_eq!(fence("doc ``` inside"), "~~~~");
    }
}
