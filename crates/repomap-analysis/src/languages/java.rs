//! Java extractor.
//!
//! Declarations: the package (a module that contains the file's types),
//! classes, interfaces, enums with their constants, records, annotation
//! types, methods, constructors, and fields (`static final` fields are
//! constants). A declaration is exported when it is `public` or
//! `protected`, or a member of an interface.
//! Imports: `import a.b.C;`, `import a.b.*;`, and their `static` forms.
//! References: method calls, object creation, `extends` and `implements`,
//! and named types in signatures, fields, locals, casts, and `throws`.
//! Anonymous and local classes are declarations of their own.

use std::path::Path;

use repomap_core::{Language, SymbolKind};
use tree_sitter::Node;

use super::common::{Builder, named_children};
use crate::model::{Extraction, Import, ImportKind, ImportedName, ReferenceKind};
use crate::parse::{Ctx, Extractor, span};

/// Extractor for Java sources.
pub struct JavaExtractor;

impl Extractor for JavaExtractor {
    fn language(&self) -> Language {
        Language::Java
    }

    fn version(&self) -> u32 {
        1
    }

    fn grammar(&self, _path: &Path) -> tree_sitter::Language {
        tree_sitter_java::LANGUAGE.into()
    }

    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction {
        let mut b = Builder::new(ctx, ".");
        let children = named_children(root);
        let package = children
            .iter()
            .find(|c| c.kind() == "package_declaration")
            .copied();
        let package_name = package.and_then(|p| {
            named_children(p)
                .into_iter()
                .find(|c| matches!(c.kind(), "scoped_identifier" | "identifier"))
                .map(|n| ctx.text(n))
        });
        match (package, package_name) {
            (Some(node), Some(name)) => {
                let decl = b.declare(node, name, SymbolKind::Module, true, None);
                b.within(decl, |b| {
                    for child in children {
                        top_level(b, child);
                    }
                });
            }
            _ => {
                for child in children {
                    top_level(&mut b, child);
                }
            }
        }
        b.finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Class,
    Interface,
}

fn top_level(b: &mut Builder<'_, '_>, node: Node<'_>) {
    match node.kind() {
        "import_declaration" => import(b, node),
        "package_declaration" | "comment" | "line_comment" | "block_comment" => {}
        _ => member(b, node, Owner::Class),
    }
}

fn import(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    let glob = children.iter().any(|c| c.kind() == "asterisk");
    let Some(path) = children
        .iter()
        .find(|c| matches!(c.kind(), "scoped_identifier" | "identifier"))
        .map(|n| ctx.text(*n).to_owned())
    else {
        return;
    };
    // A static import names a member of a type: `a.b.T.m` binds `m` from
    // `a.b.T`, so both forms split the same way.
    let import = if glob {
        Import {
            module: path,
            kind: ImportKind::Glob,
            names: Vec::new(),
            reexport: false,
            span: span(node),
        }
    } else {
        let (module, name) = path.rsplit_once('.').unwrap_or(("", path.as_str()));
        Import {
            module: module.to_owned(),
            kind: ImportKind::Named,
            names: vec![ImportedName {
                name: name.to_owned(),
                alias: None,
            }],
            reexport: false,
            span: span(node),
        }
    };
    b.import(import);
}

fn modifiers(ctx: &Ctx<'_>, node: Node<'_>) -> String {
    named_children(node)
        .into_iter()
        .find(|c| c.kind() == "modifiers")
        .map(|m| ctx.text(m).to_owned())
        .unwrap_or_default()
}

fn has_modifier(modifiers: &str, word: &str) -> bool {
    modifiers.split_whitespace().any(|w| w == word)
}

fn visible(modifiers: &str, owner: Owner) -> bool {
    owner == Owner::Interface
        || has_modifier(modifiers, "public")
        || has_modifier(modifiers, "protected")
}

/// A type or member declaration inside a class body (or at the top level).
fn member(b: &mut Builder<'_, '_>, node: Node<'_>, owner: Owner) {
    let ctx = b.ctx;
    let kind = node.kind();
    let mods = modifiers(ctx, node);
    match kind {
        "class_declaration"
        | "interface_declaration"
        | "enum_declaration"
        | "record_declaration"
        | "annotation_type_declaration" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let symbol = match kind {
                "interface_declaration" | "annotation_type_declaration" => SymbolKind::Interface,
                "enum_declaration" => SymbolKind::Enum,
                _ => SymbolKind::Class,
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, symbol, visible(&mods, owner), body);
            b.within(decl, |b| {
                annotations(b, node);
                if let Some(params) = node.child_by_field_name("type_parameters") {
                    visit_types(b, params);
                }
                if let Some(superclass) = node.child_by_field_name("superclass") {
                    supertypes(b, superclass, ReferenceKind::Inherit);
                }
                if let Some(interfaces) = node.child_by_field_name("interfaces") {
                    supertypes(b, interfaces, ReferenceKind::Implement);
                }
                for child in named_children(node) {
                    if child.kind() == "extends_interfaces" {
                        supertypes(b, child, ReferenceKind::Inherit);
                    }
                }
                if kind == "record_declaration"
                    && let Some(params) = node.child_by_field_name("parameters")
                {
                    for param in named_children(params) {
                        let Some(field) = ctx.field_text(param, "name") else {
                            continue;
                        };
                        let decl = b.declare(param, field, SymbolKind::Field, true, None);
                        b.within(decl, |b| {
                            if let Some(t) = param.child_by_field_name("type") {
                                visit_types(b, t);
                            }
                        });
                    }
                }
                if let Some(body) = body {
                    let inner = if symbol == SymbolKind::Interface {
                        Owner::Interface
                    } else {
                        Owner::Class
                    };
                    class_body(b, body, inner);
                }
            });
        }
        "method_declaration" | "constructor_declaration" | "compact_constructor_declaration" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Method, visible(&mods, owner), body);
            b.within(decl, |b| {
                annotations(b, node);
                for field in ["type_parameters", "type", "parameters"] {
                    if let Some(n) = node.child_by_field_name(field) {
                        visit_types(b, n);
                    }
                }
                for child in named_children(node) {
                    if child.kind() == "throws" {
                        visit_types(b, child);
                    }
                }
                if let Some(body) = body {
                    expressions(b, body);
                }
            });
        }
        "field_declaration" | "constant_declaration" => {
            let ty = node.child_by_field_name("type");
            let constant = kind == "constant_declaration"
                || (has_modifier(&mods, "static") && has_modifier(&mods, "final"));
            let symbol = if constant {
                SymbolKind::Constant
            } else {
                SymbolKind::Field
            };
            let mut cursor = node.walk();
            let declarators: Vec<Node<'_>> = node
                .children_by_field_name("declarator", &mut cursor)
                .collect();
            for declarator in declarators {
                let Some(name) = ctx.field_text(declarator, "name") else {
                    continue;
                };
                let value = declarator.child_by_field_name("value");
                let decl = b.declare(declarator, name, symbol, visible(&mods, owner), value);
                b.within(decl, |b| {
                    if let Some(t) = ty {
                        visit_types(b, t);
                    }
                    if let Some(v) = value {
                        expressions(b, v);
                    }
                });
            }
        }
        "enum_constant" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, SymbolKind::Variant, true, body);
            b.within(decl, |b| {
                if let Some(args) = node.child_by_field_name("arguments") {
                    expressions(b, args);
                }
                if let Some(body) = body {
                    class_body(b, body, Owner::Class);
                }
            });
        }
        "static_initializer" | "block" => expressions(b, node),
        _ => {}
    }
}

fn class_body(b: &mut Builder<'_, '_>, body: Node<'_>, owner: Owner) {
    for child in named_children(body) {
        if child.kind() == "enum_body_declarations" {
            class_body(b, child, owner);
        } else {
            member(b, child, owner);
        }
    }
}

fn annotations(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let Some(mods) = named_children(node)
        .into_iter()
        .find(|c| c.kind() == "modifiers")
    else {
        return;
    };
    for annotation in named_children(mods) {
        if matches!(annotation.kind(), "marker_annotation" | "annotation")
            && let Some(path) = annotation
                .child_by_field_name("name")
                .and_then(|n| type_path(ctx, n))
        {
            b.reference(ReferenceKind::TypeUse, path, None, annotation);
        }
        if let Some(args) = annotation.child_by_field_name("arguments") {
            expressions(b, args);
        }
    }
}

fn supertypes(b: &mut Builder<'_, '_>, node: Node<'_>, kind: ReferenceKind) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "type_identifier" | "scoped_type_identifier" => {
                if let Some(path) = type_path(ctx, n) {
                    b.reference(kind, path, None, n);
                }
            }
            "generic_type" => {
                if let Some(base) = named_children(n).first()
                    && let Some(path) = type_path(ctx, *base)
                {
                    b.reference(kind, path, None, n);
                }
                for args in named_children(n)
                    .into_iter()
                    .filter(|c| c.kind() == "type_arguments")
                {
                    visit_types(b, args);
                }
            }
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// `a.b.C` written as identifiers or scoped identifiers.
fn name_path(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "identifier" | "type_identifier" => Some(vec![ctx.text(node).to_owned()]),
        "scoped_identifier" | "scoped_type_identifier" => {
            let children = named_children(node);
            let (last, scope) = children.split_last()?;
            let mut path = Vec::new();
            for part in scope {
                path.extend(name_path(ctx, *part)?);
            }
            path.extend(name_path(ctx, *last)?);
            Some(path)
        }
        _ => None,
    }
}

fn type_path(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    let path = name_path(ctx, node)?;
    (!(path.len() == 1 && is_builtin_type(&path[0]))).then_some(path)
}

/// Records every named type inside a type, parameter list, or `throws`.
fn visit_types(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "type_identifier" | "scoped_type_identifier" => {
                if let Some(path) = type_path(ctx, n) {
                    b.reference(ReferenceKind::TypeUse, path, None, n);
                }
            }
            "identifier" | "comment" | "line_comment" | "block_comment" => {}
            "marker_annotation" | "annotation" => {
                if let Some(path) = n
                    .child_by_field_name("name")
                    .and_then(|x| type_path(ctx, x))
                {
                    b.reference(ReferenceKind::TypeUse, path, None, n);
                }
            }
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// `a.b.c` field accesses of plain identifiers as path segments.
fn dotted(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "identifier" => Some(vec![ctx.text(node).to_owned()]),
        "field_access" => {
            let mut path = dotted(ctx, node.child_by_field_name("object")?)?;
            path.push(ctx.field_text(node, "field")?.to_owned());
            Some(path)
        }
        _ => None,
    }
}

/// Records calls and type uses inside a method body or initializer.
fn expressions(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "method_invocation" => {
                let name = ctx.field_text(n, "name").unwrap_or_default();
                let object = n.child_by_field_name("object");
                match object {
                    None => {
                        b.reference(ReferenceKind::Call, vec![name.to_owned()], None, n);
                    }
                    Some(o) if matches!(o.kind(), "this" | "super") => {
                        let receiver = if o.kind() == "this" { "this" } else { "super" };
                        b.reference(
                            ReferenceKind::Call,
                            vec![name.to_owned()],
                            Some(receiver.to_owned()),
                            n,
                        );
                    }
                    Some(o) => {
                        let path = match dotted(ctx, o) {
                            Some(mut p) => {
                                p.push(name.to_owned());
                                p
                            }
                            None => {
                                stack.push(o);
                                vec![name.to_owned()]
                            }
                        };
                        b.reference(ReferenceKind::Call, path, Some(ctx.text(o).to_owned()), n);
                    }
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    stack.push(args);
                }
            }
            "object_creation_expression" => {
                if let Some(t) = n.child_by_field_name("type") {
                    let base = if t.kind() == "generic_type" {
                        named_children(t).first().copied()
                    } else {
                        Some(t)
                    };
                    if let Some(path) = base.and_then(|x| type_path(ctx, x)) {
                        b.reference(ReferenceKind::Call, path, None, n);
                    }
                    if t.kind() == "generic_type" {
                        visit_types(b, t);
                    }
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    stack.push(args);
                }
                for child in named_children(n) {
                    if child.kind() == "class_body" {
                        anonymous(b, child);
                    }
                }
            }
            "local_variable_declaration"
            | "cast_expression"
            | "instanceof_expression"
            | "catch_formal_parameter"
            | "array_creation_expression"
            | "formal_parameter"
            | "type_pattern"
            | "record_pattern" => {
                for child in named_children(n) {
                    if matches!(
                        child.kind(),
                        "type_identifier"
                            | "scoped_type_identifier"
                            | "generic_type"
                            | "array_type"
                            | "catch_type"
                    ) {
                        visit_types(b, child);
                    } else {
                        stack.push(child);
                    }
                }
            }
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => member(b, n, Owner::Class),
            "comment" | "line_comment" | "block_comment" | "string_literal" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// The body of an anonymous class: its methods are visited for calls, not
/// declared (they have no name of their own outside the expression).
fn anonymous(b: &mut Builder<'_, '_>, body: Node<'_>) {
    for child in named_children(body) {
        if let Some(t) = child.child_by_field_name("type") {
            visit_types(b, t);
        }
        if let Some(inner) = child.child_by_field_name("body") {
            expressions(b, inner);
        } else {
            expressions(b, child);
        }
    }
}

fn is_builtin_type(name: &str) -> bool {
    matches!(
        name,
        "String"
            | "Object"
            | "Integer"
            | "Long"
            | "Short"
            | "Byte"
            | "Double"
            | "Float"
            | "Boolean"
            | "Character"
            | "Number"
            | "Void"
            | "Class"
            | "Enum"
            | "Record"
            | "Iterable"
            | "Comparable"
            | "Runnable"
            | "Thread"
            | "System"
            | "Math"
            | "StringBuilder"
            | "CharSequence"
            | "Exception"
            | "RuntimeException"
            | "Error"
            | "Throwable"
            | "Override"
            | "Deprecated"
            | "SuppressWarnings"
            | "FunctionalInterface"
            | "SafeVarargs"
            | "var"
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repomap_core::{Language, SourceText};

    use crate::languages::tests::summary;
    use crate::parse::parse_file;

    const SAMPLE: &str = r#"package com.app.auth;

import java.util.List;
import com.app.store.Store;
import com.app.util.*;
import static com.app.util.Strings.upper;

@Service
public class AuthService extends Base implements Finder, Closeable {
    private static final int MAX = 3;
    private Store store;

    public AuthService(Store store) { this.store = store; }

    @Override
    public User login(String name) throws AuthException {
        if (name == null) { throw new AuthException("empty"); }
        this.check(upper(name));
        List<User> users = Users.all();
        Runnable r = () -> audit(name);
        return store.find(name);
    }

    void check(String s) {}

    enum Mode { A, B }
    interface Hook { void run(Mode m); }
    record Pair(Store left, int right) {}
}
"#;

    #[test]
    fn extracts_java() {
        let file = parse_file(
            Path::new("src/main/java/com/app/auth/AuthService.java"),
            Language::Java,
            &SourceText::from_bytes(SAMPLE.as_bytes()),
        )
        .unwrap();
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        insta::assert_snapshot!(summary(&file));
    }
}
