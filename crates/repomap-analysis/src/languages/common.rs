//! Helpers shared by language extractors.

use repomap_core::{ContentHash, SymbolKind};
use tree_sitter::Node;

use crate::metrics;
use crate::model::{DeclIndex, Declaration, Extraction, Import, Reference, ReferenceKind};
use crate::parse::{Ctx, span};

/// Accumulates extraction results while tracking the enclosing declaration.
pub struct Builder<'c, 's> {
    /// Source context.
    pub ctx: &'c Ctx<'s>,
    out: Extraction,
    stack: Vec<DeclIndex>,
    separator: &'static str,
}

impl<'c, 's> Builder<'c, 's> {
    /// Creates an empty builder; qualified names are joined with `separator`.
    pub fn new(ctx: &'c Ctx<'s>, separator: &'static str) -> Self {
        Self {
            ctx,
            out: Extraction::default(),
            stack: Vec::new(),
            separator,
        }
    }

    /// Current enclosing declaration.
    pub fn enclosing(&self) -> Option<DeclIndex> {
        self.stack.last().copied()
    }

    /// Qualified name of the current enclosing declaration.
    pub fn enclosing_qualified(&self) -> Option<&str> {
        self.enclosing()
            .map(|i| self.out.declarations[i as usize].qualified_name.as_str())
    }

    /// Records a declaration as a child of the current enclosing one.
    pub fn declare(
        &mut self,
        node: Node<'_>,
        name: &str,
        kind: SymbolKind,
        exported: bool,
        body: Option<Node<'_>>,
    ) -> DeclIndex {
        let qualified = match self.enclosing_qualified() {
            Some(parent) => format!("{parent}{}{name}", self.separator()),
            None => name.to_owned(),
        };
        self.declare_qualified(node, name, qualified, kind, exported, body)
    }

    /// Records a declaration with an explicit qualified name.
    pub fn declare_qualified(
        &mut self,
        node: Node<'_>,
        name: &str,
        qualified_name: String,
        kind: SymbolKind,
        exported: bool,
        body: Option<Node<'_>>,
    ) -> DeclIndex {
        let decl_fingerprint = self.ctx.header_hash(node, body);
        let body_fingerprint: ContentHash = self.ctx.token_hash(body);
        let complexity = body
            .filter(|_| metrics::measured(kind))
            .and_then(|b| metrics::measure(self.ctx.language, b));
        let index = u32::try_from(self.out.declarations.len()).unwrap_or(u32::MAX);
        self.out.declarations.push(Declaration {
            name: name.to_owned(),
            qualified_name,
            kind,
            span: span(node),
            parent: self.enclosing(),
            exported,
            decl_fingerprint,
            body_fingerprint,
            complexity,
        });
        index
    }

    fn separator(&self) -> &'static str {
        self.separator
    }

    /// Runs `f` with `decl` as the enclosing declaration.
    pub fn within<R>(&mut self, decl: DeclIndex, f: impl FnOnce(&mut Self) -> R) -> R {
        self.stack.push(decl);
        let result = f(self);
        self.stack.pop();
        result
    }

    /// Records a reference from the current enclosing declaration.
    pub fn reference(
        &mut self,
        kind: ReferenceKind,
        path: Vec<String>,
        receiver: Option<String>,
        node: Node<'_>,
    ) {
        if path.is_empty() || path.iter().any(String::is_empty) {
            return;
        }
        self.out.references.push(Reference {
            kind,
            path,
            receiver,
            span: span(node),
            enclosing: self.enclosing(),
        });
    }

    /// Records an import.
    pub fn import(&mut self, import: Import) {
        self.out.imports.push(import);
    }

    /// Returns the accumulated extraction.
    pub fn finish(self) -> Extraction {
        self.out
    }
}

/// Iterates the named children of a node.
pub fn named_children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}
