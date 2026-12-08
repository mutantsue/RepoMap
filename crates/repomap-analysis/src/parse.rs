//! Tree-sitter parsing framework shared by all extractors.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use repomap_core::hash::Hasher;
use repomap_core::source::{SourceText, count_lines};
use repomap_core::{AnalysisLevel, ContentHash, Language, Span};
use tree_sitter::{Node, Parser, Tree};

use crate::languages;
use crate::model::{Extraction, ParsedFile, SyntaxError, SyntaxErrorKind};

/// Maximum syntax errors recorded per file.
const MAX_ERRORS: usize = 20;

/// Turns a syntax tree into declarations, references, and imports.
pub trait Extractor: Send + Sync {
    /// Language handled.
    fn language(&self) -> Language;
    /// Version of the extraction rules; bump when output changes.
    fn version(&self) -> u32;
    /// The Tree-sitter grammar for a path (TypeScript and TSX differ).
    fn grammar(&self, path: &Path) -> tree_sitter::Language;
    /// Extracts facts from a parsed tree.
    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction;
}

/// Source text shared by helper functions during extraction.
pub struct Ctx<'a> {
    /// Decoded source text.
    pub source: &'a str,
    /// Language being extracted.
    pub language: Language,
}

impl<'a> Ctx<'a> {
    /// Text of a node.
    pub fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    /// Text of a named field child.
    pub fn field_text(&self, node: Node<'_>, field: &str) -> Option<&'a str> {
        node.child_by_field_name(field).map(|n| self.text(n))
    }

    /// Hash of the node's leaf tokens, ignoring whitespace and comments.
    pub fn token_hash(&self, node: Option<Node<'_>>) -> ContentHash {
        let mut hasher = Hasher::new();
        if let Some(node) = node {
            self.hash_tokens(node, &mut hasher);
        }
        hasher.finish()
    }

    /// Hash of the tokens between the start of `node` and the start of
    /// `body` (the declaration header).
    pub fn header_hash(&self, node: Node<'_>, body: Option<Node<'_>>) -> ContentHash {
        let end = body.map_or(node.end_byte(), |b| b.start_byte());
        let mut hasher = Hasher::new();
        let mut cursor = node.walk();
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if n.start_byte() >= end || is_comment(n) {
                continue;
            }
            if n.child_count() == 0 {
                hasher.part(self.text(n).as_bytes());
                continue;
            }
            let children: Vec<_> = n.children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
        hasher.finish()
    }

    fn hash_tokens(&self, node: Node<'_>, hasher: &mut Hasher) {
        let mut cursor = node.walk();
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if is_comment(n) {
                continue;
            }
            if n.child_count() == 0 {
                hasher.part(self.text(n).as_bytes());
                continue;
            }
            let children: Vec<_> = n.children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
    }
}

fn is_comment(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "comment" | "line_comment" | "block_comment" | "doc_comment"
    )
}

/// Converts a node's position to a [`Span`] (1-based lines).
pub fn span(node: Node<'_>) -> Span {
    let start = node.start_position();
    let mut end = node.end_position();
    // A node ending at column 0 ends on the previous line.
    if end.column == 0 && end.row > start.row {
        end.row -= 1;
    }
    Span::new(
        u32::try_from(node.start_byte()).unwrap_or(u32::MAX),
        u32::try_from(node.end_byte()).unwrap_or(u32::MAX),
        u32::try_from(start.row + 1).unwrap_or(u32::MAX),
        u32::try_from(end.row + 1).unwrap_or(u32::MAX),
    )
}

thread_local! {
    static PARSERS: RefCell<HashMap<(usize, usize), Parser>> = RefCell::new(HashMap::new());
}

fn parse_tree(grammar: &tree_sitter::Language, source: &str) -> Option<Tree> {
    // One parser per grammar per thread; parsers are expensive to create.
    // Node-kind and field counts identify a grammar well enough as a key.
    let key = (grammar.node_kind_count(), grammar.field_count());
    PARSERS.with(|cell| {
        let mut parsers = cell.borrow_mut();
        let parser = parsers.entry(key).or_insert_with(Parser::new);
        parser.set_language(grammar).ok()?;
        parser.parse(source, None)
    })
}

/// Parses and extracts a file. Returns `None` when no extractor exists for
/// the language (the file stays at L1).
pub fn parse_file(path: &Path, language: Language, source: &SourceText) -> Option<ParsedFile> {
    let extractor = languages::extractor(language)?;
    let grammar = extractor.grammar(path);
    let tree = parse_tree(&grammar, &source.text)?;
    let root = tree.root_node();
    let ctx = Ctx {
        source: &source.text,
        language,
    };
    let extraction = extractor.extract(&ctx, root);
    let errors = collect_errors(root);
    let interface_fingerprint = interface_fingerprint(&extraction);
    Some(ParsedFile {
        path: path.to_path_buf(),
        language,
        level: AnalysisLevel::Syntax,
        content_hash: source.hash,
        line_count: u32::try_from(count_lines(&source.text)).unwrap_or(u32::MAX),
        declarations: extraction.declarations,
        references: extraction.references,
        imports: extraction.imports,
        errors,
        interface_fingerprint,
        extractor_version: extractor.version(),
    })
}

fn collect_errors(root: Node<'_>) -> Vec<SyntaxError> {
    let mut errors = Vec::new();
    if !root.has_error() {
        return errors;
    }
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if errors.len() >= MAX_ERRORS {
            break;
        }
        if node.is_error() {
            errors.push(SyntaxError {
                span: span(node),
                kind: SyntaxErrorKind::Error,
            });
            continue;
        }
        if node.is_missing() {
            errors.push(SyntaxError {
                span: span(node),
                kind: SyntaxErrorKind::Missing,
            });
            continue;
        }
        if node.has_error() {
            let children: Vec<_> = node.children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
    }
    errors
}

fn interface_fingerprint(extraction: &Extraction) -> ContentHash {
    let mut items: Vec<(String, &'static str, ContentHash)> = extraction
        .declarations
        .iter()
        .filter(|d| d.exported)
        .map(|d| {
            (
                d.qualified_name.clone(),
                d.kind.as_str(),
                d.decl_fingerprint,
            )
        })
        .collect();
    items.sort();
    let mut hasher = Hasher::new();
    for (name, kind, fp) in &items {
        hasher
            .part(name.as_bytes())
            .part(kind.as_bytes())
            .part(fp.as_bytes());
    }
    let mut imports: Vec<String> = extraction
        .imports
        .iter()
        .map(|i| {
            let names: Vec<&str> = i.names.iter().map(|n| n.local()).collect();
            format!(
                "{:?}|{}|{}|{}",
                i.kind,
                i.module,
                names.join(","),
                i.reexport
            )
        })
        .collect();
    imports.sort();
    for import in &imports {
        hasher.part(import.as_bytes());
    }
    hasher.finish()
}
