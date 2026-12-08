//! Rust extractor.
//!
//! Declarations: functions, methods, structs, enums and variants, traits,
//! impl blocks, inline modules, constants, statics, type aliases, macros.
//! Imports: `use` trees (flattened) and `mod name;` declarations.
//! References: calls (free, path, and method calls), type uses, and trait
//! implementations. Macros are not expanded.

use std::path::Path;

use repomap_core::{Language, SymbolKind};
use tree_sitter::Node;

use super::common::{Builder, named_children};
use crate::model::{Extraction, Import, ImportKind, ImportedName, ReferenceKind};
use crate::parse::{Ctx, Extractor, span};

/// Extractor for Rust sources.
pub struct RustExtractor;

impl Extractor for RustExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn version(&self) -> u32 {
        1
    }

    fn grammar(&self, _path: &Path) -> tree_sitter::Language {
        tree_sitter_rust::LANGUAGE.into()
    }

    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction {
        let mut b = Builder::new(ctx, "::");
        visit_items(&mut b, root, Container::Module);
        b.finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Module,
    Impl,
    Trait,
}

fn is_pub(node: Node<'_>) -> bool {
    named_children(node)
        .iter()
        .any(|c| c.kind() == "visibility_modifier")
}

fn visit_items(b: &mut Builder<'_, '_>, node: Node<'_>, container: Container) {
    for child in named_children(node) {
        visit_item(b, child, container);
    }
}

fn visit_item(b: &mut Builder<'_, '_>, node: Node<'_>, container: Container) {
    let ctx = b.ctx;
    match node.kind() {
        "function_item" | "function_signature_item" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let kind = if container == Container::Module {
                SymbolKind::Function
            } else {
                SymbolKind::Method
            };
            let body = node.child_by_field_name("body");
            let exported = is_pub(node) || container == Container::Trait;
            let decl = b.declare(node, name, kind, exported, body);
            b.within(decl, |b| {
                for field in ["parameters", "return_type"] {
                    if let Some(n) = node.child_by_field_name(field) {
                        visit_types(b, n);
                    }
                }
                if let Some(body) = body {
                    visit_expressions(b, body);
                }
            });
        }
        "struct_item" | "union_item" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Struct, is_pub(node), body);
            if let Some(body) = body {
                b.within(decl, |b| visit_types(b, body));
            }
        }
        "enum_item" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Enum, is_pub(node), body);
            if let Some(body) = body {
                b.within(decl, |b| {
                    for variant in named_children(body) {
                        if variant.kind() == "enum_variant"
                            && let Some(vname) = ctx.field_text(variant, "name")
                        {
                            b.declare(variant, vname, SymbolKind::Variant, true, None);
                            visit_types(b, variant);
                        }
                    }
                });
            }
        }
        "trait_item" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Trait, is_pub(node), body);
            if let Some(body) = body {
                b.within(decl, |b| visit_items(b, body, Container::Trait));
            }
        }
        "impl_item" => visit_impl(b, node),
        "mod_item" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            match node.child_by_field_name("body") {
                Some(body) => {
                    let decl = b.declare(node, name, SymbolKind::Module, is_pub(node), Some(body));
                    b.within(decl, |b| visit_items(b, body, Container::Module));
                }
                None => b.import(Import {
                    module: name.to_owned(),
                    kind: ImportKind::ModuleDecl,
                    names: Vec::new(),
                    reexport: is_pub(node),
                    span: span(node),
                }),
            }
        }
        "const_item" | "static_item" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let value = node.child_by_field_name("value");
            let decl = b.declare(node, name, SymbolKind::Constant, is_pub(node), value);
            b.within(decl, |b| {
                if let Some(t) = node.child_by_field_name("type") {
                    visit_types(b, t);
                }
                if let Some(v) = value {
                    visit_expressions(b, v);
                }
            });
        }
        "type_item" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let value = node.child_by_field_name("type");
            let decl = b.declare(node, name, SymbolKind::TypeAlias, is_pub(node), value);
            if let Some(v) = value {
                b.within(decl, |b| visit_types(b, v));
            }
        }
        "macro_definition" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            // `#[macro_export]` cannot be seen here without attributes; treat
            // macros as exported so dependents are re-checked conservatively.
            b.declare(node, name, SymbolKind::Macro, true, None);
        }
        "use_declaration" => {
            if let Some(arg) = node.child_by_field_name("argument") {
                let mut flat = Vec::new();
                flatten_use(ctx, arg, &[], &mut flat);
                emit_use_imports(b, node, flat, is_pub(node));
            }
        }
        "attribute_item" | "inner_attribute_item" | "line_comment" | "block_comment" => {}
        _ => {}
    }
}

fn visit_impl(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let Some(type_node) = node.child_by_field_name("type") else {
        return;
    };
    let self_type = last_type_segment(ctx, type_node);
    let trait_node = node.child_by_field_name("trait");
    let body = node.child_by_field_name("body");
    let qualified = match trait_node {
        Some(t) => format!("impl {} for {self_type}", ctx.text(t)),
        None => format!("impl {self_type}"),
    };
    let decl = b.declare_qualified(node, &self_type, qualified, SymbolKind::Impl, false, body);
    b.within(decl, |b| {
        if let Some(t) = trait_node {
            let path = type_path(ctx, t);
            b.reference(ReferenceKind::Implement, path, None, t);
        }
        visit_types(b, type_node);
        if let Some(body) = body {
            // Methods are qualified by the self type, not the impl block.
            for item in named_children(body) {
                if matches!(item.kind(), "function_item" | "function_signature_item") {
                    visit_method(b, item, &self_type);
                } else {
                    visit_item(b, item, Container::Impl);
                }
            }
        }
    });
}

fn visit_method(b: &mut Builder<'_, '_>, node: Node<'_>, self_type: &str) {
    let ctx = b.ctx;
    let Some(name) = ctx.field_text(node, "name") else {
        return;
    };
    let body = node.child_by_field_name("body");
    let qualified = format!("{self_type}::{name}");
    let decl = b.declare_qualified(
        node,
        name,
        qualified,
        SymbolKind::Method,
        is_pub(node),
        body,
    );
    b.within(decl, |b| {
        for field in ["parameters", "return_type"] {
            if let Some(n) = node.child_by_field_name(field) {
                visit_types(b, n);
            }
        }
        if let Some(body) = body {
            visit_expressions(b, body);
        }
    });
}

/// Records type uses inside a type, signature, or field list.
fn visit_types(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "type_identifier" => {
                let name = ctx.text(n);
                if !is_builtin_type(name) {
                    b.reference(ReferenceKind::TypeUse, vec![name.to_owned()], None, n);
                }
            }
            "scoped_type_identifier" => {
                b.reference(ReferenceKind::TypeUse, type_path(ctx, n), None, n);
            }
            _ => stack.extend(n.named_children(&mut cursor)),
        }
    }
}

/// Records calls and type uses inside expressions and nested items.
fn visit_expressions(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "call_expression" => {
                if let Some(function) = n.child_by_field_name("function") {
                    record_call(b, function, n);
                    // Still descend into the callee for nested calls in
                    // receivers, and into arguments.
                    if function.kind() == "field_expression"
                        && let Some(value) = function.child_by_field_name("value")
                    {
                        stack.push(value);
                    }
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    stack.push(args);
                }
            }
            "function_item" | "struct_item" | "enum_item" | "impl_item" | "trait_item"
            | "mod_item" | "const_item" | "static_item" | "use_declaration" => {
                visit_item(b, n, Container::Module);
            }
            "let_declaration" => {
                if let Some(t) = n.child_by_field_name("type") {
                    visit_types(b, t);
                }
                if let Some(v) = n.child_by_field_name("value") {
                    stack.push(v);
                }
            }
            "struct_expression" => {
                if let Some(name) = n.child_by_field_name("name") {
                    b.reference(ReferenceKind::TypeUse, type_path(ctx, name), None, name);
                }
                if let Some(body) = n.child_by_field_name("body") {
                    stack.push(body);
                }
            }
            "macro_invocation" | "line_comment" | "block_comment" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

fn record_call(b: &mut Builder<'_, '_>, function: Node<'_>, call: Node<'_>) {
    let ctx = b.ctx;
    match function.kind() {
        "identifier" => {
            b.reference(
                ReferenceKind::Call,
                vec![ctx.text(function).to_owned()],
                None,
                call,
            );
        }
        "scoped_identifier" => b.reference(
            ReferenceKind::Call,
            path_segments(ctx, function),
            None,
            call,
        ),
        "field_expression" => {
            let Some(field) = function.child_by_field_name("field") else {
                return;
            };
            let receiver = function
                .child_by_field_name("value")
                .map(|v| ctx.text(v).to_owned());
            b.reference(
                ReferenceKind::Call,
                vec![ctx.text(field).to_owned()],
                receiver,
                call,
            );
        }
        "generic_function" => {
            if let Some(inner) = function.child_by_field_name("function") {
                record_call(b, inner, call);
            }
        }
        _ => {}
    }
}

/// Splits `a::b::c` (including `crate`, `self`, `super`) into segments.
fn path_segments(ctx: &Ctx<'_>, node: Node<'_>) -> Vec<String> {
    let mut segments = Vec::new();
    collect_path(ctx, node, &mut segments);
    segments
}

fn collect_path(ctx: &Ctx<'_>, node: Node<'_>, out: &mut Vec<String>) {
    match node.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            if let Some(path) = node.child_by_field_name("path") {
                collect_path(ctx, path, out);
            }
            if let Some(name) = node.child_by_field_name("name") {
                out.push(ctx.text(name).to_owned());
            }
        }
        "generic_type" => {
            if let Some(t) = node.child_by_field_name("type") {
                collect_path(ctx, t, out);
            }
        }
        _ => out.push(ctx.text(node).to_owned()),
    }
}

fn type_path(ctx: &Ctx<'_>, node: Node<'_>) -> Vec<String> {
    path_segments(ctx, node)
}

fn last_type_segment(ctx: &Ctx<'_>, node: Node<'_>) -> String {
    match node.kind() {
        "generic_type" => node
            .child_by_field_name("type")
            .map_or_else(|| ctx.text(node).to_owned(), |t| last_type_segment(ctx, t)),
        "scoped_type_identifier" => node
            .child_by_field_name("name")
            .map_or_else(|| ctx.text(node).to_owned(), |n| ctx.text(n).to_owned()),
        "reference_type" => node
            .child_by_field_name("type")
            .map_or_else(|| ctx.text(node).to_owned(), |t| last_type_segment(ctx, t)),
        _ => ctx.text(node).to_owned(),
    }
}

/// One flattened `use` path.
struct UsePath {
    segments: Vec<String>,
    alias: Option<String>,
    glob: bool,
}

fn flatten_use(ctx: &Ctx<'_>, node: Node<'_>, prefix: &[String], out: &mut Vec<UsePath>) {
    let join = |extra: Vec<String>| {
        let mut segments = prefix.to_vec();
        segments.extend(extra);
        segments
    };
    match node.kind() {
        "use_as_clause" => {
            let path = node
                .child_by_field_name("path")
                .map(|p| path_segments(ctx, p));
            let alias = ctx.field_text(node, "alias").map(str::to_owned);
            if let Some(path) = path {
                out.push(UsePath {
                    segments: join(path),
                    alias,
                    glob: false,
                });
            }
        }
        "use_list" => {
            for child in named_children(node) {
                flatten_use(ctx, child, prefix, out);
            }
        }
        "scoped_use_list" => {
            let base = node
                .child_by_field_name("path")
                .map(|p| path_segments(ctx, p))
                .unwrap_or_default();
            let new_prefix = join(base);
            if let Some(list) = node.child_by_field_name("list") {
                flatten_use(ctx, list, &new_prefix, out);
            }
        }
        "use_wildcard" => {
            let base = named_children(node)
                .first()
                .map(|p| path_segments(ctx, *p))
                .unwrap_or_default();
            out.push(UsePath {
                segments: join(base),
                alias: None,
                glob: true,
            });
        }
        "self" if !prefix.is_empty() => {
            // `use a::b::{self}` imports the module `a::b` itself.
            out.push(UsePath {
                segments: prefix.to_vec(),
                alias: None,
                glob: false,
            });
        }
        _ => out.push(UsePath {
            segments: join(path_segments(ctx, node)),
            alias: None,
            glob: false,
        }),
    }
}

fn emit_use_imports(b: &mut Builder<'_, '_>, node: Node<'_>, paths: Vec<UsePath>, reexport: bool) {
    for path in paths {
        if path.glob {
            b.import(Import {
                module: path.segments.join("::"),
                kind: ImportKind::Glob,
                names: Vec::new(),
                reexport,
                span: span(node),
            });
            continue;
        }
        let Some((name, module)) = path.segments.split_last() else {
            continue;
        };
        b.import(Import {
            module: module.join("::"),
            kind: ImportKind::Named,
            names: vec![ImportedName {
                name: name.clone(),
                alias: path.alias,
            }],
            reexport,
            span: span(node),
        });
    }
}

fn is_builtin_type(name: &str) -> bool {
    matches!(
        name,
        "Self"
            | "String"
            | "Vec"
            | "Option"
            | "Result"
            | "Box"
            | "Rc"
            | "Arc"
            | "HashMap"
            | "HashSet"
            | "BTreeMap"
            | "BTreeSet"
            | "Cow"
            | "RefCell"
            | "Cell"
            | "Mutex"
            | "RwLock"
            | "Path"
            | "PathBuf"
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repomap_core::{Language, SourceText};

    use crate::model::{ImportKind, ParsedFile, ReferenceKind};
    use crate::parse::parse_file;

    fn parse(src: &str) -> ParsedFile {
        parse_file(
            Path::new("src/lib.rs"),
            Language::Rust,
            &SourceText::from_bytes(src.as_bytes()),
        )
        .unwrap()
    }

    fn summary(file: &ParsedFile) -> String {
        let mut out = String::new();
        for d in &file.declarations {
            out.push_str(&format!(
                "decl {} {} {}{}\n",
                d.kind,
                d.qualified_name,
                d.span,
                if d.exported { " pub" } else { "" }
            ));
        }
        for i in &file.imports {
            let names: Vec<String> = i.names.iter().map(|n| n.local().to_owned()).collect();
            out.push_str(&format!(
                "import {:?} {} [{}]{}\n",
                i.kind,
                i.module,
                names.join(", "),
                if i.reexport { " reexport" } else { "" }
            ));
        }
        for r in &file.references {
            let from = r.enclosing.map_or("<file>".to_owned(), |e| {
                file.declarations[e as usize].qualified_name.clone()
            });
            out.push_str(&format!(
                "ref {:?} {} from {} {}{}\n",
                r.kind,
                r.path.join("::"),
                from,
                r.span,
                r.receiver
                    .as_ref()
                    .map(|x| format!(" recv={x}"))
                    .unwrap_or_default()
            ));
        }
        out
    }

    const SAMPLE: &str = r#"
use std::collections::HashMap;
use crate::store::{Store, cache::{self, Cache as C}, prelude::*};
pub use crate::model::User;
mod store;
pub mod model;

/// Authenticates users.
pub struct AuthService {
    store: Store,
}

pub trait Verifier {
    fn verify(&self, user: &User) -> bool;
}

impl AuthService {
    pub fn new(store: Store) -> Self {
        AuthService { store }
    }

    pub fn login(&self, name: &str) -> bool {
        let user = store::find_user(name);
        self.store.touch();
        helper(user)
    }
}

impl Verifier for AuthService {
    fn verify(&self, user: &User) -> bool {
        user.active
    }
}

fn helper(user: User) -> bool {
    println!("{}", user.name);
    validate::<User>(&user)
}

pub enum Role { Admin, Guest(String) }
const MAX: usize = 3;
mod inline { pub fn nested() {} }
"#;

    #[test]
    fn extracts_rust_declarations_imports_and_references() {
        insta::assert_snapshot!(summary(&parse(SAMPLE)));
    }

    #[test]
    fn body_changes_keep_declaration_fingerprint() {
        let a = parse("pub fn f(x: u32) -> u32 { x + 1 }");
        let b = parse("pub fn f(x: u32) -> u32 {\n    // comment\n    x + 2\n}");
        let c = parse("pub fn f(x: u64) -> u32 { x + 1 }");
        let (da, db, dc) = (&a.declarations[0], &b.declarations[0], &c.declarations[0]);
        assert_eq!(da.decl_fingerprint, db.decl_fingerprint);
        assert_ne!(da.body_fingerprint, db.body_fingerprint);
        assert_ne!(da.decl_fingerprint, dc.decl_fingerprint);
        assert_eq!(a.interface_fingerprint, b.interface_fingerprint);
        assert_ne!(a.interface_fingerprint, c.interface_fingerprint);
    }

    #[test]
    fn whitespace_and_comments_do_not_change_fingerprints() {
        let a = parse("fn f() { g(1, 2) }");
        let b = parse("fn f() {\n    // call g\n    g( 1,\n       2 )\n}\n");
        assert_eq!(
            a.declarations[0].body_fingerprint,
            b.declarations[0].body_fingerprint
        );
    }

    #[test]
    fn tolerates_syntax_errors() {
        let file = parse("fn ok() {}\nfn broken( {\nfn after() { ok() }\n");
        assert!(!file.errors.is_empty());
        assert!(file.declarations.iter().any(|d| d.name == "ok"));
    }

    #[test]
    fn mod_declarations_become_imports() {
        let file = parse("mod a;\npub mod b;\n");
        assert_eq!(file.imports.len(), 2);
        assert!(
            file.imports
                .iter()
                .all(|i| i.kind == ImportKind::ModuleDecl)
        );
        assert!(file.imports[1].reexport);
    }

    #[test]
    fn method_calls_record_receivers() {
        let file = parse("fn f(s: S) { s.go(); }");
        let call = file
            .references
            .iter()
            .find(|r| r.kind == ReferenceKind::Call)
            .unwrap();
        assert_eq!(call.name(), "go");
        assert_eq!(call.receiver.as_deref(), Some("s"));
    }
}
