//! Per-file extraction results.
//!
//! An extractor turns one file's syntax tree into declarations, references,
//! and imports. Nothing here is resolved yet: references carry names and
//! paths as written, and resolution happens later with project-wide
//! knowledge by the module resolvers.

use std::path::PathBuf;

use repomap_core::{AnalysisLevel, ContentHash, Language, Span, SymbolKind};
use serde::{Deserialize, Serialize};

use crate::metrics::Complexity;

/// Index of a declaration within its file's [`ParsedFile::declarations`].
pub type DeclIndex = u32;

/// A declared symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declaration {
    /// Simple name as written.
    pub name: String,
    /// Name qualified within the file, e.g. `AuthService::login`.
    pub qualified_name: String,
    /// Symbol kind.
    pub kind: SymbolKind,
    /// Full range of the declaration.
    pub span: Span,
    /// Enclosing declaration, if any.
    pub parent: Option<DeclIndex>,
    /// Visible outside its module (Rust `pub`, exported JS/TS, public Python name).
    pub exported: bool,
    /// Hash of the normalized declaration header (name, parameters, types).
    pub decl_fingerprint: ContentHash,
    /// Hash of the normalized body tokens (comments and whitespace ignored).
    pub body_fingerprint: ContentHash,
    /// Complexity of functions and methods that have a body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complexity: Option<Complexity>,
}

/// What a reference does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceKind {
    /// A call site.
    Call,
    /// A type or value use that is not a call.
    TypeUse,
    /// Class inheritance (`extends`, Python base class).
    Inherit,
    /// Interface or trait implementation.
    Implement,
}

/// A use of a name that may refer to a declaration elsewhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    /// What the reference does.
    pub kind: ReferenceKind,
    /// Path segments as written; the last one is the referenced name.
    /// `auth::AuthService::new` becomes `["auth", "AuthService", "new"]`.
    pub path: Vec<String>,
    /// For method calls, the receiver expression text (`self`, `service`).
    pub receiver: Option<String>,
    /// Location of the reference.
    pub span: Span,
    /// Innermost enclosing declaration (the caller for calls).
    pub enclosing: Option<DeclIndex>,
}

impl Reference {
    /// The referenced name (last path segment).
    pub fn name(&self) -> &str {
        self.path.last().map_or("", String::as_str)
    }
}

/// How an import binds names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportKind {
    /// Binds specific names (`use a::b`, `from m import x`, `import { x }`).
    Named,
    /// Binds every public name (`use a::*`, `from m import *`, `export *`).
    Glob,
    /// Binds the module itself (`import m`, `import * as m`, `require("m")`).
    Module,
    /// Binds the default export (`import x from "m"`).
    Default,
    /// Declares a submodule file (Rust `mod name;`).
    ModuleDecl,
}

/// One imported name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedName {
    /// Name in the source module.
    pub name: String,
    /// Local alias, when renamed.
    pub alias: Option<String>,
}

impl ImportedName {
    /// The name bound locally.
    pub fn local(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// An import, `use`, `require`, or re-export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Import {
    /// Module specifier as written (`crate::auth`, `./util`, `app.service`).
    pub module: String,
    /// Binding style.
    pub kind: ImportKind,
    /// Names bound by a `Named` import; the local name for `Module`/`Default`.
    pub names: Vec<ImportedName>,
    /// True for re-exports (`pub use`, `export ... from`).
    pub reexport: bool,
    /// Location.
    pub span: Span,
}

/// A syntax error found while parsing; analysis continues around it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxError {
    /// Location of the erroneous or missing node.
    pub span: Span,
    /// Whether the parser found unexpected input or a missing token.
    pub kind: SyntaxErrorKind,
}

/// Kind of syntax error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntaxErrorKind {
    /// Input the grammar could not parse.
    Error,
    /// A token the grammar expected but did not find.
    Missing,
}

/// Everything extracted from one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedFile {
    /// Path relative to the project root.
    pub path: PathBuf,
    /// Language.
    pub language: Language,
    /// Level reached for this file.
    pub level: AnalysisLevel,
    /// Hash of the raw file content.
    pub content_hash: ContentHash,
    /// Lines in the file.
    pub line_count: u32,
    /// Declarations in source order.
    pub declarations: Vec<Declaration>,
    /// References in source order.
    pub references: Vec<Reference>,
    /// Imports in source order.
    pub imports: Vec<Import>,
    /// Syntax errors (capped).
    pub errors: Vec<SyntaxError>,
    /// Hash of the file's public surface: exported declarations and imports.
    /// Unchanged interface fingerprints let incremental analysis skip
    /// re-resolving dependents.
    pub interface_fingerprint: ContentHash,
    /// Extractor version that produced this result.
    pub extractor_version: u32,
}

/// Raw output of an extractor before file-level facts are attached.
#[derive(Debug, Default)]
pub struct Extraction {
    /// Declarations.
    pub declarations: Vec<Declaration>,
    /// References.
    pub references: Vec<Reference>,
    /// Imports.
    pub imports: Vec<Import>,
}
