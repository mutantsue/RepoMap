//! JavaScript and TypeScript extractor.
//!
//! One extractor serves both languages; TypeScript adds interfaces, type
//! aliases, enums, namespaces, `implements` clauses, and type annotations.
//! Imports cover ES modules (static `import`, `export ... from`) and CommonJS
//! `require` calls with a literal argument. Dynamic `import()` with a
//! computed specifier and property access on `module.exports` are not
//! followed.

use std::path::Path;

use repomap_core::{Language, SymbolKind};
use tree_sitter::Node;

use super::common::{Builder, named_children};
use crate::model::{Extraction, Import, ImportKind, ImportedName, ReferenceKind};
use crate::parse::{Ctx, Extractor, span};

/// Extractor for JavaScript or TypeScript sources.
pub struct EcmaExtractor {
    language: Language,
}

impl EcmaExtractor {
    /// Extractor for JavaScript (including JSX).
    pub const JAVASCRIPT: Self = Self {
        language: Language::JavaScript,
    };
    /// Extractor for TypeScript (including TSX).
    pub const TYPESCRIPT: Self = Self {
        language: Language::TypeScript,
    };
}

impl Extractor for EcmaExtractor {
    fn language(&self) -> Language {
        self.language
    }

    fn version(&self) -> u32 {
        3
    }

    fn grammar(&self, path: &Path) -> tree_sitter::Language {
        match self.language {
            Language::TypeScript => {
                let tsx = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("tsx"));
                if tsx {
                    tree_sitter_typescript::LANGUAGE_TSX.into()
                } else {
                    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
                }
            }
            _ => tree_sitter_javascript::LANGUAGE.into(),
        }
    }

    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction {
        let mut b = Builder::new(ctx, ".");
        for child in named_children(root) {
            statement(&mut b, child, Scope::Module, false);
        }
        b.finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Module,
    Namespace,
    Function,
}

fn statement(b: &mut Builder<'_, '_>, node: Node<'_>, scope: Scope, exported: bool) {
    let ctx = b.ctx;
    match node.kind() {
        "export_statement" => export_statement(b, node, scope),
        "import_statement" => import_statement(b, node),
        "function_declaration" | "generator_function_declaration" | "function_signature" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            function_like(b, node, name, SymbolKind::Function, exported);
        }
        "class_declaration" | "abstract_class_declaration" | "class" => {
            let Some(name) = ctx.field_text(node, "name") else {
                expressions(b, node);
                return;
            };
            class(b, node, name, exported);
        }
        "interface_declaration" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Interface, exported, body);
            b.within(decl, |b| {
                for child in named_children(node) {
                    if child.kind() == "extends_type_clause" {
                        heritage_types(b, child, ReferenceKind::Inherit);
                    }
                }
                if let Some(body) = body {
                    for member in named_children(body) {
                        class_member(b, member);
                    }
                }
            });
        }
        "type_alias_declaration" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let value = node.child_by_field_name("value");
            let decl = b.declare(node, name, SymbolKind::TypeAlias, exported, value);
            b.within(decl, |b| {
                if let Some(v) = value {
                    types(b, v);
                }
            });
        }
        "enum_declaration" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Enum, exported, body);
            b.within(decl, |b| {
                if let Some(body) = body {
                    for member in named_children(body) {
                        let name_node = match member.kind() {
                            "property_identifier" => Some(member),
                            "enum_assignment" => member.child_by_field_name("name"),
                            _ => None,
                        };
                        if let Some(n) = name_node {
                            let name = ctx.text(n);
                            b.declare(member, name, SymbolKind::Variant, exported, None);
                        }
                    }
                }
            });
        }
        "internal_module" | "module" => {
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let name = ctx.text(name_node).trim_matches(|c| c == '"' || c == '\'');
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Module, exported, body);
            b.within(decl, |b| {
                if let Some(body) = body {
                    for child in named_children(body) {
                        statement(b, child, Scope::Namespace, false);
                    }
                }
            });
        }
        "ambient_declaration" => {
            for child in named_children(node) {
                statement(b, child, scope, exported);
            }
        }
        "lexical_declaration" | "variable_declaration" if scope != Scope::Function => {
            let constant = node.child(0).is_some_and(|k| ctx.text(k) == "const");
            for declarator in named_children(node) {
                if declarator.kind() == "variable_declarator" {
                    variable(b, declarator, constant, exported);
                }
            }
        }
        "expression_statement" => {
            for child in named_children(node) {
                if !commonjs_export(b, child) {
                    expressions(b, child);
                }
            }
        }
        "comment" | "empty_statement" => {}
        _ => expressions(b, node),
    }
}

fn function_like(
    b: &mut Builder<'_, '_>,
    node: Node<'_>,
    name: &str,
    kind: SymbolKind,
    exported: bool,
) {
    let body = node.child_by_field_name("body");
    let decl = b.declare(node, name, kind, exported, body);
    b.within(decl, |b| {
        signature(b, node);
        if let Some(body) = body {
            body_statements(b, body);
        }
    });
}

/// Parameters, type parameters, and return type of a function-like node.
fn signature(b: &mut Builder<'_, '_>, node: Node<'_>) {
    for field in ["parameters", "return_type", "type_parameters"] {
        if let Some(n) = node.child_by_field_name(field) {
            types(b, n);
            if field == "parameters" {
                for param in named_children(n) {
                    if let Some(v) = param.child_by_field_name("value") {
                        expressions(b, v);
                    }
                }
            }
        }
    }
}

fn body_statements(b: &mut Builder<'_, '_>, body: Node<'_>) {
    if body.kind() == "statement_block" {
        for child in named_children(body) {
            statement(b, child, Scope::Function, false);
        }
    } else {
        // Arrow function with an expression body.
        expressions(b, body);
    }
}

fn class(b: &mut Builder<'_, '_>, node: Node<'_>, name: &str, exported: bool) {
    let body = node.child_by_field_name("body");
    let decl = b.declare(node, name, SymbolKind::Class, exported, body);
    b.within(decl, |b| {
        for child in named_children(node) {
            if child.kind() == "class_heritage" {
                heritage(b, child);
            }
        }
        if let Some(body) = body {
            for member in named_children(body) {
                class_member(b, member);
            }
        }
    });
}

fn heritage(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    for child in named_children(node) {
        match child.kind() {
            "extends_clause" => {
                let mut cursor = child.walk();
                for value in child.children_by_field_name("value", &mut cursor) {
                    if let Some(path) = dotted(ctx, value) {
                        b.reference(ReferenceKind::Inherit, path, None, value);
                    }
                }
            }
            "implements_clause" => heritage_types(b, child, ReferenceKind::Implement),
            // JavaScript: `class A extends B` puts the expression directly
            // under `class_heritage`.
            _ => {
                if let Some(path) = dotted(ctx, child) {
                    b.reference(ReferenceKind::Inherit, path, None, child);
                } else {
                    expressions(b, child);
                }
            }
        }
    }
}

fn heritage_types(b: &mut Builder<'_, '_>, node: Node<'_>, kind: ReferenceKind) {
    let ctx = b.ctx;
    for ty in named_children(node) {
        let target = if ty.kind() == "generic_type" {
            ty.child_by_field_name("name").unwrap_or(ty)
        } else {
            ty
        };
        if let Some(path) = type_path(ctx, target) {
            b.reference(kind, path, None, ty);
        }
        if ty.kind() == "generic_type"
            && let Some(args) = ty.child_by_field_name("type_arguments")
        {
            types(b, args);
        }
    }
}

fn class_member(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    match node.kind() {
        "method_definition" | "method_signature" | "abstract_method_signature" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let private = name.starts_with('#') || has_modifier(ctx, node, "private");
            function_like(b, node, name, SymbolKind::Method, !private);
        }
        "public_field_definition" | "field_definition" | "property_signature" => {
            let name_node = node
                .child_by_field_name("name")
                .or_else(|| node.child_by_field_name("property"));
            let Some(name_node) = name_node else { return };
            let name = ctx.text(name_node);
            let private = name.starts_with('#') || has_modifier(ctx, node, "private");
            let value = node.child_by_field_name("value");
            if let Some(func) = value.filter(|v| is_function(*v)) {
                // `handler = () => { ... }` behaves like a method.
                let decl = b.declare(
                    node,
                    name,
                    SymbolKind::Method,
                    !private,
                    func.child_by_field_name("body"),
                );
                b.within(decl, |b| {
                    signature(b, func);
                    if let Some(body) = func.child_by_field_name("body") {
                        body_statements(b, body);
                    }
                });
                return;
            }
            let decl = b.declare(node, name, SymbolKind::Field, !private, value);
            b.within(decl, |b| {
                if let Some(t) = node.child_by_field_name("type") {
                    types(b, t);
                }
                if let Some(v) = value {
                    expressions(b, v);
                }
            });
        }
        "class_static_block" => {
            if let Some(body) = node.child_by_field_name("body") {
                body_statements(b, body);
            }
        }
        "decorator" => expressions(b, node),
        _ => {}
    }
}

fn has_modifier(ctx: &Ctx<'_>, node: Node<'_>, modifier: &str) -> bool {
    named_children(node)
        .iter()
        .any(|c| c.kind() == "accessibility_modifier" && ctx.text(*c) == modifier)
}

fn is_function(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

fn variable(b: &mut Builder<'_, '_>, declarator: Node<'_>, constant: bool, exported: bool) {
    let ctx = b.ctx;
    let value = declarator.child_by_field_name("value");
    let Some(name_node) = declarator.child_by_field_name("name") else {
        return;
    };
    if name_node.kind() != "identifier" {
        // Destructuring: `const { a } = require("x")` is still an import.
        if let Some(v) = value
            && !require_import(b, v, Some(name_node), declarator)
        {
            expressions(b, v);
        }
        return;
    }
    let name = ctx.text(name_node);
    if let Some(v) = value {
        if require_import(b, v, Some(name_node), declarator) {
            return;
        }
        if is_function(v) {
            let decl = b.declare(
                declarator,
                name,
                SymbolKind::Function,
                exported,
                v.child_by_field_name("body"),
            );
            b.within(decl, |b| {
                signature(b, v);
                if let Some(body) = v.child_by_field_name("body") {
                    body_statements(b, body);
                }
            });
            return;
        }
        if v.kind() == "class" {
            class(b, v, name, exported);
            return;
        }
    }
    let kind = if constant {
        SymbolKind::Constant
    } else {
        SymbolKind::Variable
    };
    let decl = b.declare(declarator, name, kind, exported, value);
    b.within(decl, |b| {
        if let Some(t) = declarator.child_by_field_name("type") {
            types(b, t);
        }
        if let Some(v) = value {
            expressions(b, v);
        }
    });
}

/// Recognises `require("literal")`, optionally bound to a name or pattern.
fn require_import(
    b: &mut Builder<'_, '_>,
    value: Node<'_>,
    binding: Option<Node<'_>>,
    site: Node<'_>,
) -> bool {
    let ctx = b.ctx;
    let Some(module) = require_target(ctx, value) else {
        return false;
    };
    let mut names = Vec::new();
    let mut kind = ImportKind::Module;
    if let Some(binding) = binding {
        match binding.kind() {
            "identifier" => names.push(ImportedName {
                name: ctx.text(binding).to_owned(),
                alias: None,
            }),
            "object_pattern" => {
                kind = ImportKind::Named;
                for prop in named_children(binding) {
                    match prop.kind() {
                        "shorthand_property_identifier_pattern" => names.push(ImportedName {
                            name: ctx.text(prop).to_owned(),
                            alias: None,
                        }),
                        "pair_pattern" => names.push(ImportedName {
                            name: ctx.field_text(prop, "key").unwrap_or_default().to_owned(),
                            alias: ctx.field_text(prop, "value").map(str::to_owned),
                        }),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    b.import(Import {
        module,
        kind,
        names,
        reexport: false,
        span: span(site),
    });
    true
}

fn require_target(ctx: &Ctx<'_>, node: Node<'_>) -> Option<String> {
    if node.kind() != "call_expression" {
        return None;
    }
    let function = node.child_by_field_name("function")?;
    if function.kind() != "identifier" || ctx.text(function) != "require" {
        return None;
    }
    let args = node.child_by_field_name("arguments")?;
    let first = named_children(args).into_iter().next()?;
    string_literal(ctx, first)
}

fn string_literal(ctx: &Ctx<'_>, node: Node<'_>) -> Option<String> {
    match node.kind() {
        "string" => {
            let text = ctx.text(node);
            Some(text.get(1..text.len().saturating_sub(1))?.to_owned())
        }
        "template_string" if named_children(node).is_empty() => {
            let text = ctx.text(node);
            Some(text.get(1..text.len().saturating_sub(1))?.to_owned())
        }
        _ => None,
    }
}

/// `module.exports = ...` and `exports.name = ...` mark CommonJS exports;
/// the assigned functions become declarations.
fn commonjs_export(b: &mut Builder<'_, '_>, node: Node<'_>) -> bool {
    let ctx = b.ctx;
    if node.kind() != "assignment_expression" {
        return false;
    }
    let (Some(left), Some(right)) = (
        node.child_by_field_name("left"),
        node.child_by_field_name("right"),
    ) else {
        return false;
    };
    let path = dotted(ctx, left).unwrap_or_default();
    let name = match path.as_slice() {
        [m, e, name] if m == "module" && e == "exports" => name.clone(),
        [e, name] if e == "exports" => name.clone(),
        _ => return false,
    };
    if !is_function(right) {
        return false;
    }
    let decl = b.declare(
        node,
        &name,
        SymbolKind::Function,
        true,
        right.child_by_field_name("body"),
    );
    b.within(decl, |b| {
        signature(b, right);
        if let Some(body) = right.child_by_field_name("body") {
            body_statements(b, body);
        }
    });
    true
}

fn export_statement(b: &mut Builder<'_, '_>, node: Node<'_>, scope: Scope) {
    let ctx = b.ctx;
    let source = node
        .child_by_field_name("source")
        .and_then(|s| string_literal(ctx, s));
    let is_default = (0..node.child_count())
        .filter_map(|i| node.child(i as u32))
        .any(|c| c.kind() == "default");
    if let Some(decl) = node.child_by_field_name("declaration") {
        if is_default && let Some(name) = ctx.field_text(decl, "name") {
            default_alias(b, node, name);
        }
        statement(b, decl, scope, true);
        return;
    }
    if is_default {
        if let Some(value) = node.child_by_field_name("value") {
            if is_function(value) || value.kind() == "class" {
                let name = value
                    .child_by_field_name("name")
                    .map_or("default", |n| ctx.text(n));
                if name != "default" {
                    default_alias(b, node, name);
                }
                if value.kind() == "class" {
                    class(b, value, name, true);
                } else {
                    let body = value.child_by_field_name("body");
                    let decl = b.declare(value, name, SymbolKind::Function, true, body);
                    b.within(decl, |b| {
                        signature(b, value);
                        if let Some(body) = body {
                            body_statements(b, body);
                        }
                    });
                }
            } else if value.kind() == "identifier" {
                // `export default Widget` re-exports a local binding.
                b.import(Import {
                    module: String::new(),
                    kind: ImportKind::Named,
                    names: vec![ImportedName {
                        name: ctx.text(value).to_owned(),
                        alias: Some("default".to_owned()),
                    }],
                    reexport: true,
                    span: span(node),
                });
            } else {
                expressions(b, value);
            }
        }
        return;
    }
    let mut names = Vec::new();
    let mut glob = false;
    for child in named_children(node) {
        match child.kind() {
            "export_clause" => {
                for spec in named_children(child) {
                    if spec.kind() == "export_specifier" {
                        names.push(ImportedName {
                            name: ctx.field_text(spec, "name").unwrap_or_default().to_owned(),
                            alias: ctx.field_text(spec, "alias").map(str::to_owned),
                        });
                    }
                }
            }
            "namespace_export" => {
                glob = false;
                if let Some(id) = named_children(child).into_iter().next() {
                    names.push(ImportedName {
                        name: "*".to_owned(),
                        alias: Some(ctx.text(id).to_owned()),
                    });
                }
            }
            _ => {}
        }
    }
    if source.is_some() && names.is_empty() {
        glob = true;
    }
    b.import(Import {
        // A local `export { a }` has no source module; the resolver treats an
        // empty module as the current file.
        module: source.unwrap_or_default(),
        kind: if glob {
            ImportKind::Glob
        } else {
            ImportKind::Named
        },
        names,
        reexport: true,
        span: span(node),
    });
}

/// `export default function handler` is importable as `default` and is
/// still `handler` locally.
fn default_alias(b: &mut Builder<'_, '_>, node: Node<'_>, name: &str) {
    b.import(Import {
        module: String::new(),
        kind: ImportKind::Named,
        names: vec![ImportedName {
            name: name.to_owned(),
            alias: Some("default".to_owned()),
        }],
        reexport: true,
        span: span(node),
    });
}

fn import_statement(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let Some(module) = node
        .child_by_field_name("source")
        .and_then(|s| string_literal(ctx, s))
    else {
        return;
    };
    let clause = named_children(node)
        .into_iter()
        .find(|c| c.kind() == "import_clause");
    let Some(clause) = clause else {
        // Side-effect import: `import "./polyfill"`.
        b.import(Import {
            module,
            kind: ImportKind::Module,
            names: Vec::new(),
            reexport: false,
            span: span(node),
        });
        return;
    };
    for part in named_children(clause) {
        match part.kind() {
            "identifier" => b.import(Import {
                module: module.clone(),
                kind: ImportKind::Default,
                names: vec![ImportedName {
                    name: "default".to_owned(),
                    alias: Some(ctx.text(part).to_owned()),
                }],
                reexport: false,
                span: span(node),
            }),
            "namespace_import" => {
                if let Some(id) = named_children(part).into_iter().next() {
                    b.import(Import {
                        module: module.clone(),
                        kind: ImportKind::Module,
                        names: vec![ImportedName {
                            name: ctx.text(id).to_owned(),
                            alias: None,
                        }],
                        reexport: false,
                        span: span(node),
                    });
                }
            }
            "named_imports" => {
                let names = named_children(part)
                    .into_iter()
                    .filter(|s| s.kind() == "import_specifier")
                    .map(|s| ImportedName {
                        name: ctx.field_text(s, "name").unwrap_or_default().to_owned(),
                        alias: ctx.field_text(s, "alias").map(str::to_owned),
                    })
                    .collect();
                b.import(Import {
                    module: module.clone(),
                    kind: ImportKind::Named,
                    names,
                    reexport: false,
                    span: span(node),
                });
            }
            _ => {}
        }
    }
}

/// Type references inside annotations, generics, and type expressions.
fn types(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "type_identifier" | "nested_type_identifier" => {
                if let Some(path) = type_path(ctx, n)
                    && !is_builtin_type(&path[0])
                    && !is_type_parameter(&path)
                {
                    b.reference(ReferenceKind::TypeUse, path, None, n);
                }
            }
            // Default values and other expressions are handled elsewhere.
            "identifier" | "string" | "number" | "comment" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

fn type_path(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "type_identifier" | "identifier" => Some(vec![ctx.text(node).to_owned()]),
        "nested_type_identifier" => {
            let mut path = dotted(ctx, node.child_by_field_name("module")?)?;
            path.push(ctx.field_text(node, "name")?.to_owned());
            Some(path)
        }
        "member_expression" => dotted(ctx, node),
        _ => None,
    }
}

/// Single capital letters (`T`, `K`) are almost always generic parameters.
fn is_type_parameter(path: &[String]) -> bool {
    matches!(path, [name] if name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase())
}

fn is_builtin_type(name: &str) -> bool {
    matches!(
        name,
        "Array"
            | "Promise"
            | "Record"
            | "Partial"
            | "Readonly"
            | "Pick"
            | "Omit"
            | "Map"
            | "Set"
            | "Date"
            | "Error"
            | "RegExp"
            | "Function"
            | "Object"
            | "Required"
            | "ReturnType"
    )
}

/// Records calls and `new` expressions; nested functions and classes in
/// expression position are walked for their calls.
fn expressions(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "call_expression" | "new_expression" => {
                let field = if n.kind() == "call_expression" {
                    "function"
                } else {
                    "constructor"
                };
                if let Some(target) = n.child_by_field_name(field) {
                    call(b, n, target, &mut stack);
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    stack.push(args);
                }
                if n.kind() == "call_expression"
                    && let Some(module) = require_target(ctx, n)
                {
                    b.import(Import {
                        module,
                        kind: ImportKind::Module,
                        names: Vec::new(),
                        reexport: false,
                        span: span(n),
                    });
                }
            }
            // `${...}` substitutions are code; the literal parts are not.
            "template_string" => {
                let parts: Vec<_> = n
                    .named_children(&mut cursor)
                    .filter(|c| c.kind() == "template_substitution")
                    .collect();
                stack.extend(parts.into_iter().rev());
            }
            "comment" | "string" | "regex" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

fn call<'t>(b: &mut Builder<'_, '_>, site: Node<'t>, target: Node<'t>, stack: &mut Vec<Node<'t>>) {
    let ctx = b.ctx;
    match target.kind() {
        "identifier" => {
            let name = ctx.text(target);
            if name != "require" {
                b.reference(ReferenceKind::Call, vec![name.to_owned()], None, site);
            }
        }
        "member_expression" => {
            let Some(property) = ctx.field_text(target, "property") else {
                return;
            };
            let object = target.child_by_field_name("object");
            let receiver = object.map(|o| ctx.text(o).to_owned());
            let path = match object.and_then(|o| dotted(ctx, o)) {
                Some(mut p) if p.first().is_some_and(|f| f != "this") => {
                    p.push(property.to_owned());
                    p
                }
                _ => vec![property.to_owned()],
            };
            b.reference(ReferenceKind::Call, path, receiver, site);
            if let Some(o) = object {
                stack.push(o);
            }
        }
        _ => stack.push(target),
    }
}

/// `a.b.c` member chains of plain identifiers as path segments.
fn dotted(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "identifier" | "this" | "type_identifier" => Some(vec![ctx.text(node).to_owned()]),
        "member_expression" => {
            let mut path = dotted(ctx, node.child_by_field_name("object")?)?;
            path.push(ctx.field_text(node, "property")?.to_owned());
            Some(path)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repomap_core::{Language, SourceText};

    use crate::languages::tests::summary;
    use crate::model::ParsedFile;
    use crate::parse::parse_file;

    fn parse(path: &str, language: Language, src: &str) -> ParsedFile {
        parse_file(
            Path::new(path),
            language,
            &SourceText::from_bytes(src.as_bytes()),
        )
        .unwrap()
    }

    const JS: &str = r#"
import React, { useState as useLocalState } from "react";
import * as api from "./api.js";
import "./polyfill";
const fs = require("fs");
const { join, resolve: res } = require("path");

export const MAX = 10;
let counter = 0;

export function render(props) {
  const [value] = useLocalState(api.load(props.id));
  return helper(value);
}

const helper = (v) => format(v);

class Widget extends Base {
  #secret = 1;
  handler = () => this.update();

  update() {
    fs.readFileSync(join("a", "b"));
    return new Model(this.#secret);
  }
}

module.exports.legacy = function () { return render({}); };
export default Widget;
export { helper as format2 };
export * from "./types.js";
"#;

    const TS: &str = r#"
import type { User } from "./model";
import { Service } from "@app/core";

export interface Repo<T> extends Base<T>, Disposable {
  find(id: string): Promise<T>;
  readonly name: string;
}

export type Id = string | UserId;

export enum Role { Admin, User = "user" }

export namespace Auth {
  export function token(): Token { return issue(); }
}

export abstract class UserRepo extends Service implements Repo<User> {
  private cache: Map<string, User> = new Map();
  constructor(private readonly db: Db) { super(); }

  async find(id: string): Promise<User> {
    return this.db.query<User>(sql(id));
  }

  private evict(): void {}
}
"#;

    #[test]
    fn extracts_javascript() {
        let file = parse("web/widget.js", Language::JavaScript, JS);
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        insta::assert_snapshot!(summary(&file));
    }

    #[test]
    fn extracts_typescript() {
        let file = parse("web/repo.ts", Language::TypeScript, TS);
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        insta::assert_snapshot!(summary(&file));
    }

    #[test]
    fn tsx_uses_the_tsx_grammar() {
        let file = parse(
            "web/App.tsx",
            Language::TypeScript,
            "export function App(): JSX.Element { return <div onClick={() => go()} />; }\n",
        );
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        assert_eq!(file.declarations[0].qualified_name, "App");
        assert!(file.references.iter().any(|r| r.name() == "go"));
    }

    #[test]
    fn calls_inside_template_substitutions_are_references() {
        let file = parse(
            "web/greet.ts",
            Language::TypeScript,
            "export function greet(n: string) { return `Hi ${formatName(n)}, not callMe()`; }\n",
        );
        let names: Vec<_> = file.references.iter().map(|r| r.name()).collect();
        assert_eq!(names, vec!["formatName"]);
    }
}
