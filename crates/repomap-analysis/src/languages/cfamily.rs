//! C and C++ extractor.
//!
//! Declarations: function definitions (out-of-class definitions such as
//! `Service::login` are methods of `Service`), namespaces (modules),
//! classes, structs, unions, enums with their enumerators, typedefs and
//! `using` aliases (an anonymous struct named by a typedef is a struct),
//! fields, global variables, and macros. Prototypes and `extern`
//! declarations are not declarations of their own: the definition is.
//! `static` functions and variables, members that are not public, and
//! anything in an anonymous namespace are not exported.
//! Imports: `#include "file"` and `#include <file>` (globs over the
//! included file), `using namespace N;` (a glob over the namespace), and
//! `using N::name;`.
//! References: calls (`f()`, `ns::f()`, `obj.m()`, `this->m()`), `new`,
//! base classes, and named types in signatures, fields, and locals.
//! Code inside preprocessor conditionals is read as if every branch were
//! compiled.
//!
//! Headers (`.h`) are parsed with the C++ grammar, which also reads C, so
//! that C++ headers keep their classes and namespaces.

use std::path::Path;

use repomap_core::{Language, SymbolKind};
use tree_sitter::Node;

use super::common::{Builder, named_children};
use crate::model::{Extraction, Import, ImportKind, ImportedName, ReferenceKind};
use crate::parse::{Ctx, Extractor, span};

/// Extractor for C or C++ sources.
pub struct CFamilyExtractor {
    language: Language,
}

impl CFamilyExtractor {
    /// The C extractor.
    pub const C: Self = Self {
        language: Language::C,
    };
    /// The C++ extractor.
    pub const CPP: Self = Self {
        language: Language::Cpp,
    };
}

impl Extractor for CFamilyExtractor {
    fn language(&self) -> Language {
        self.language
    }

    fn version(&self) -> u32 {
        1
    }

    fn grammar(&self, path: &Path) -> tree_sitter::Language {
        let header = path.extension().is_some_and(|e| e == "h");
        if self.language == Language::C && !header {
            tree_sitter_c::LANGUAGE.into()
        } else {
            tree_sitter_cpp::LANGUAGE.into()
        }
    }

    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction {
        let mut b = Builder::new(ctx, "::");
        let mut v = Visitor { hidden: false };
        v.scope(&mut b, root);
        b.finish()
    }
}

/// Namespace prefix for `using namespace` imports, telling them apart from
/// included files.
pub(crate) const NAMESPACE_PREFIX: &str = "namespace ";

struct Visitor {
    /// Inside an anonymous namespace.
    hidden: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Public,
    Private,
}

fn storage(ctx: &Ctx<'_>, node: Node<'_>, word: &str) -> bool {
    named_children(node)
        .into_iter()
        .any(|c| c.kind() == "storage_class_specifier" && ctx.text(c) == word)
}

fn qualifier(ctx: &Ctx<'_>, node: Node<'_>, word: &str) -> bool {
    named_children(node)
        .into_iter()
        .any(|c| c.kind() == "type_qualifier" && ctx.text(c) == word)
}

impl Visitor {
    /// Visits the declarations of a translation unit, namespace, or
    /// linkage block.
    fn scope(&mut self, b: &mut Builder<'_, '_>, node: Node<'_>) {
        for child in named_children(node) {
            self.top_level(b, child);
        }
    }

    fn top_level(&mut self, b: &mut Builder<'_, '_>, node: Node<'_>) {
        let ctx = b.ctx;
        match node.kind() {
            "preproc_include" => {
                let Some(path) = node.child_by_field_name("path") else {
                    return;
                };
                let module = match path.kind() {
                    "string_literal" => ctx.text(path).trim_matches('"').to_owned(),
                    _ => ctx.text(path).to_owned(),
                };
                if module.is_empty() {
                    return;
                }
                b.import(Import {
                    module,
                    kind: ImportKind::Glob,
                    names: Vec::new(),
                    reexport: false,
                    span: span(node),
                });
            }
            "preproc_def" | "preproc_function_def" => {
                let Some(name) = ctx.field_text(node, "name") else {
                    return;
                };
                let value = node.child_by_field_name("value");
                b.declare(node, name, SymbolKind::Macro, !self.hidden, value);
            }
            "preproc_if" | "preproc_ifdef" | "preproc_elif" | "preproc_else"
            | "preproc_elifdef" => {
                for child in named_children(node) {
                    if Some(child) != node.child_by_field_name("condition") {
                        self.top_level(b, child);
                    }
                }
            }
            "namespace_definition" => {
                let body = node.child_by_field_name("body");
                match ctx.field_text(node, "name") {
                    Some(name) => {
                        let decl = b.declare(node, name, SymbolKind::Module, true, None);
                        b.within(decl, |b| {
                            if let Some(body) = body {
                                self.scope(b, body);
                            }
                        });
                    }
                    None => {
                        let hidden = std::mem::replace(&mut self.hidden, true);
                        if let Some(body) = body {
                            self.scope(b, body);
                        }
                        self.hidden = hidden;
                    }
                }
            }
            "linkage_specification" => {
                if let Some(body) = node.child_by_field_name("body") {
                    if body.kind() == "declaration_list" {
                        self.scope(b, body);
                    } else {
                        self.top_level(b, body);
                    }
                }
            }
            "template_declaration" => {
                for child in named_children(node) {
                    if child.kind() != "template_parameter_list" {
                        self.top_level(b, child);
                    }
                }
            }
            "function_definition" => self.function(b, node, None),
            "declaration" => self.declaration(b, node),
            "type_definition" => self.typedef(b, node),
            "struct_specifier" | "union_specifier" | "class_specifier" | "enum_specifier" => {
                self.record(b, node, None, true);
            }
            "alias_declaration" => {
                let Some(name) = ctx.field_text(node, "name") else {
                    return;
                };
                let ty = node.child_by_field_name("type");
                let decl = b.declare(node, name, SymbolKind::TypeAlias, !self.hidden, None);
                b.within(decl, |b| {
                    if let Some(t) = ty {
                        visit_types(b, t);
                    }
                });
            }
            "using_declaration" => using(b, node),
            "expression_statement" => expressions(b, node),
            _ => {}
        }
    }

    /// A function definition; `access` is set inside a class body.
    fn function(&mut self, b: &mut Builder<'_, '_>, node: Node<'_>, access: Option<Access>) {
        let ctx = b.ctx;
        let Some(declarator) = node
            .child_by_field_name("declarator")
            .and_then(function_declarator)
        else {
            return;
        };
        let Some(name_node) = declarator.child_by_field_name("declarator") else {
            return;
        };
        let path =
            qualified_path(ctx, name_node).unwrap_or_else(|| vec![ctx.text(name_node).to_owned()]);
        let Some((name, scope)) = path.split_last() else {
            return;
        };
        let kind = if access.is_some() || !scope.is_empty() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        };
        let exported = !self.hidden
            && !storage(ctx, node, "static")
            && access.is_none_or(|a| a == Access::Public);
        let body = node.child_by_field_name("body");
        let decl = if scope.is_empty() {
            b.declare(node, name, kind, exported, body)
        } else {
            let written = path.join("::");
            let qualified = match b.enclosing_qualified() {
                Some(parent) => format!("{parent}::{written}"),
                None => written,
            };
            b.declare_qualified(node, name, qualified, kind, exported, body)
        };
        b.within(decl, |b| {
            if let Some(t) = node.child_by_field_name("type") {
                visit_types(b, t);
            }
            if let Some(params) = declarator.child_by_field_name("parameters") {
                visit_types(b, params);
            }
            for child in named_children(node) {
                if child.kind() == "field_initializer_list" {
                    expressions(b, child);
                }
            }
            if let Some(body) = body {
                expressions(b, body);
            }
        });
    }

    fn declaration(&mut self, b: &mut Builder<'_, '_>, node: Node<'_>) {
        let ctx = b.ctx;
        let ty = node.child_by_field_name("type");
        if let Some(t) = ty
            && matches!(
                t.kind(),
                "struct_specifier" | "union_specifier" | "class_specifier" | "enum_specifier"
            )
        {
            self.record(b, t, None, true);
        }
        if storage(ctx, node, "extern") {
            return;
        }
        let constant = qualifier(ctx, node, "const") || qualifier(ctx, node, "constexpr");
        let kind = if constant {
            SymbolKind::Constant
        } else {
            SymbolKind::Variable
        };
        let exported = !self.hidden && !storage(ctx, node, "static");
        let mut cursor = node.walk();
        let declarators: Vec<Node<'_>> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for declarator in declarators {
            // Prototypes are not declarations of their own.
            if function_declarator(declarator).is_some() {
                continue;
            }
            let value = declarator.child_by_field_name("value");
            let Some(name) = declared_name(ctx, declarator) else {
                continue;
            };
            let decl = b.declare(declarator, name, kind, exported, value);
            b.within(decl, |b| {
                if let Some(t) = ty
                    && !matches!(
                        t.kind(),
                        "struct_specifier"
                            | "union_specifier"
                            | "class_specifier"
                            | "enum_specifier"
                    )
                {
                    visit_types(b, t);
                }
                if let Some(v) = value {
                    expressions(b, v);
                }
            });
        }
    }

    fn typedef(&mut self, b: &mut Builder<'_, '_>, node: Node<'_>) {
        let ctx = b.ctx;
        let ty = node.child_by_field_name("type");
        let mut cursor = node.walk();
        let names: Vec<&str> = node
            .children_by_field_name("declarator", &mut cursor)
            .filter_map(|d| declared_name(ctx, d))
            .collect();
        if let Some(t) = ty
            && matches!(
                t.kind(),
                "struct_specifier" | "union_specifier" | "class_specifier" | "enum_specifier"
            )
            && t.child_by_field_name("body").is_some()
        {
            if t.child_by_field_name("name").is_none() {
                // `typedef struct { ... } point_t;` names the struct.
                self.record(b, t, names.first().copied(), true);
                for name in names.iter().skip(1) {
                    b.declare(node, name, SymbolKind::TypeAlias, !self.hidden, None);
                }
                return;
            }
            self.record(b, t, None, true);
        }
        for name in names {
            let decl = b.declare(node, name, SymbolKind::TypeAlias, !self.hidden, None);
            b.within(decl, |b| {
                if let Some(t) = ty {
                    let named = t.child_by_field_name("name");
                    match named {
                        Some(n) if t.child_by_field_name("body").is_some() => {
                            if let Some(path) = type_path(ctx, n) {
                                b.reference(ReferenceKind::TypeUse, path, None, n);
                            }
                        }
                        _ => visit_types(b, t),
                    }
                }
            });
        }
    }

    /// A struct, union, class, or enum with a body.
    fn record(
        &mut self,
        b: &mut Builder<'_, '_>,
        node: Node<'_>,
        name: Option<&str>,
        visible: bool,
    ) {
        let ctx = b.ctx;
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let name = match name {
            Some(name) => name.to_owned(),
            None => match node
                .child_by_field_name("name")
                .and_then(|n| qualified_path(ctx, n))
                .and_then(|mut p| p.pop())
            {
                Some(name) => name,
                None => return,
            },
        };
        let kind = match node.kind() {
            "class_specifier" => SymbolKind::Class,
            "enum_specifier" => SymbolKind::Enum,
            _ => SymbolKind::Struct,
        };
        let decl = b.declare(node, &name, kind, visible && !self.hidden, Some(body));
        b.within(decl, |b| {
            for child in named_children(node) {
                if child.kind() == "base_class_clause" {
                    for base in named_children(child) {
                        if let Some(path) = type_path(ctx, base) {
                            b.reference(ReferenceKind::Inherit, path, None, base);
                        }
                    }
                }
            }
            if kind == SymbolKind::Enum {
                for enumerator in named_children(body) {
                    if enumerator.kind() != "enumerator" {
                        continue;
                    }
                    if let Some(variant) = ctx.field_text(enumerator, "name") {
                        let value = enumerator.child_by_field_name("value");
                        b.declare(
                            enumerator,
                            variant,
                            SymbolKind::Variant,
                            visible && !self.hidden,
                            value,
                        );
                    }
                }
                return;
            }
            let mut access = if kind == SymbolKind::Class {
                Access::Private
            } else {
                Access::Public
            };
            self.members(b, body, &mut access);
        });
    }

    fn members(&mut self, b: &mut Builder<'_, '_>, body: Node<'_>, access: &mut Access) {
        let ctx = b.ctx;
        for member in named_children(body) {
            match member.kind() {
                "access_specifier" => {
                    *access = if ctx.text(member).starts_with("public") {
                        Access::Public
                    } else {
                        Access::Private
                    };
                }
                "function_definition" => self.function(b, member, Some(*access)),
                "template_declaration" => {
                    for child in named_children(member) {
                        if child.kind() == "function_definition" {
                            self.function(b, child, Some(*access));
                        }
                    }
                }
                "field_declaration" => {
                    let ty = member.child_by_field_name("type");
                    if let Some(t) = ty
                        && matches!(
                            t.kind(),
                            "struct_specifier"
                                | "union_specifier"
                                | "class_specifier"
                                | "enum_specifier"
                        )
                    {
                        self.record(b, t, None, *access == Access::Public);
                    }
                    let mut cursor = member.walk();
                    let declarators: Vec<Node<'_>> = member
                        .children_by_field_name("declarator", &mut cursor)
                        .collect();
                    for declarator in declarators {
                        if function_declarator(declarator).is_some() {
                            continue;
                        }
                        let Some(name) = declared_name(ctx, declarator) else {
                            continue;
                        };
                        let value = member.child_by_field_name("default_value");
                        let decl = b.declare(
                            declarator,
                            name,
                            SymbolKind::Field,
                            *access == Access::Public && !self.hidden,
                            None,
                        );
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
                "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" => {
                    self.members(b, member, access);
                }
                "alias_declaration" | "type_definition" | "using_declaration" => {
                    self.top_level(b, member);
                }
                _ => {}
            }
        }
    }
}

fn using(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    let namespace = children.iter().any(|c| c.kind() == "namespace");
    let Some(target) = children
        .iter()
        .find(|c| c.is_named())
        .and_then(|n| qualified_path(ctx, *n))
    else {
        return;
    };
    let import = if namespace {
        Import {
            module: format!("{NAMESPACE_PREFIX}{}", target.join("::")),
            kind: ImportKind::Glob,
            names: Vec::new(),
            reexport: false,
            span: span(node),
        }
    } else {
        let Some((name, scope)) = target.split_last() else {
            return;
        };
        Import {
            module: format!("{NAMESPACE_PREFIX}{}", scope.join("::")),
            kind: ImportKind::Named,
            names: vec![ImportedName {
                name: name.clone(),
                alias: None,
            }],
            reexport: false,
            span: span(node),
        }
    };
    b.import(import);
}

/// The function declarator inside pointer, reference, and parenthesized
/// declarators.
fn function_declarator(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "function_declarator" => Some(node),
        "pointer_declarator"
        | "reference_declarator"
        | "parenthesized_declarator"
        | "attributed_declarator" => {
            let inner = node
                .child_by_field_name("declarator")
                .or_else(|| named_children(node).into_iter().last())?;
            function_declarator(inner)
        }
        _ => None,
    }
}

/// The name declared by a (possibly initialized, pointer, or array)
/// declarator.
fn declared_name<'s>(ctx: &Ctx<'s>, node: Node<'_>) -> Option<&'s str> {
    match node.kind() {
        "identifier" | "field_identifier" | "type_identifier" => Some(ctx.text(node)),
        "init_declarator"
        | "pointer_declarator"
        | "reference_declarator"
        | "array_declarator"
        | "parenthesized_declarator"
        | "attributed_declarator"
        | "bitfield_clause" => {
            let inner = node.child_by_field_name("declarator").or_else(|| {
                named_children(node)
                    .into_iter()
                    .find(|c| c.kind().ends_with("identifier") || c.kind().ends_with("declarator"))
            })?;
            declared_name(ctx, inner)
        }
        _ => None,
    }
}

/// `a::b::c` as path segments; a template's arguments are dropped.
fn qualified_path(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "identifier"
        | "field_identifier"
        | "type_identifier"
        | "namespace_identifier"
        | "destructor_name"
        | "operator_name"
        | "primitive_type" => Some(vec![ctx.text(node).to_owned()]),
        "template_type" | "template_function" | "template_method" => {
            qualified_path(ctx, node.child_by_field_name("name")?)
        }
        "qualified_identifier" | "qualified_type_identifier" | "qualified_field_identifier" => {
            let mut path = match node.child_by_field_name("scope") {
                Some(scope) => qualified_path(ctx, scope)?,
                None => Vec::new(),
            };
            path.extend(qualified_path(ctx, node.child_by_field_name("name")?)?);
            Some(path)
        }
        "nested_namespace_specifier" => {
            let mut path = Vec::new();
            for part in named_children(node) {
                path.extend(qualified_path(ctx, part)?);
            }
            Some(path)
        }
        _ => None,
    }
}

fn type_path(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    let path = qualified_path(ctx, node)?;
    let builtin = match path.as_slice() {
        [one] => is_builtin_type(one),
        [first, ..] => first == "std",
        [] => true,
    };
    (!builtin).then_some(path)
}

/// Records every named type inside a type or parameter list.
fn visit_types(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "type_identifier" | "qualified_identifier" | "template_type" => {
                if let Some(path) = type_path(ctx, n) {
                    b.reference(ReferenceKind::TypeUse, path, None, n);
                }
                if n.kind() == "template_type"
                    && let Some(args) = n.child_by_field_name("arguments")
                {
                    stack.push(args);
                }
            }
            "struct_specifier" | "union_specifier" | "class_specifier" | "enum_specifier" => {
                if let Some(name) = n.child_by_field_name("name")
                    && let Some(path) = type_path(ctx, name)
                {
                    b.reference(ReferenceKind::TypeUse, path, None, name);
                }
            }
            "identifier" | "field_identifier" | "primitive_type" | "comment" | "number_literal"
            | "string_literal" => {}
            "optional_parameter_declaration" => {
                if let Some(t) = n.child_by_field_name("type") {
                    stack.push(t);
                }
                if let Some(v) = n.child_by_field_name("default_value") {
                    expressions(b, v);
                }
            }
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// Records calls and type uses inside a function body or initializer.
fn expressions(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "call_expression" => {
                if let Some(function) = n.child_by_field_name("function") {
                    match function.kind() {
                        "identifier" | "qualified_identifier" | "template_function" => {
                            if let Some(path) = qualified_path(ctx, function) {
                                b.reference(ReferenceKind::Call, path, None, n);
                            }
                        }
                        "field_expression" => {
                            let field = function
                                .child_by_field_name("field")
                                .and_then(|f| qualified_path(ctx, f))
                                .and_then(|p| p.last().cloned())
                                .unwrap_or_default();
                            let argument = function.child_by_field_name("argument");
                            match argument {
                                Some(a) if a.kind() == "this" => b.reference(
                                    ReferenceKind::Call,
                                    vec![field],
                                    Some("this".to_owned()),
                                    n,
                                ),
                                Some(a) => {
                                    b.reference(
                                        ReferenceKind::Call,
                                        vec![field],
                                        Some(ctx.text(a).to_owned()),
                                        n,
                                    );
                                    stack.push(a);
                                }
                                None => b.reference(ReferenceKind::Call, vec![field], None, n),
                            }
                        }
                        _ => stack.push(function),
                    }
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    stack.push(args);
                }
            }
            "new_expression" => {
                if let Some(t) = n.child_by_field_name("type") {
                    if let Some(path) = type_path(ctx, t) {
                        b.reference(ReferenceKind::Call, path, None, n);
                    }
                    if t.kind() == "template_type" {
                        visit_types(b, t);
                    }
                }
                for field in ["arguments", "placement"] {
                    if let Some(x) = n.child_by_field_name(field) {
                        stack.push(x);
                    }
                }
            }
            "declaration"
            | "cast_expression"
            | "sizeof_expression"
            | "parameter_declaration"
            | "type_descriptor"
            | "compound_literal_expression" => {
                let ty = n.child_by_field_name("type");
                if let Some(t) = ty {
                    visit_types(b, t);
                }
                for child in named_children(n) {
                    if Some(child) != ty {
                        stack.push(child);
                    }
                }
            }
            "comment" | "string_literal" | "raw_string_literal" | "char_literal" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

fn is_builtin_type(name: &str) -> bool {
    matches!(
        name,
        "size_t"
            | "ssize_t"
            | "ptrdiff_t"
            | "intptr_t"
            | "uintptr_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "FILE"
            | "va_list"
            | "bool"
            | "wchar_t"
            | "auto"
            | "string"
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repomap_core::{Language, SourceText};

    use crate::languages::tests::summary;
    use crate::parse::parse_file;

    const C_SAMPLE: &str = r#"#include <stdio.h>
#include "store.h"
#define MAX 3
#define SQUARE(x) ((x) * (x))
typedef struct user { int id; } user_t;
typedef struct { int x, y; } point_t;
enum mode { MODE_A, MODE_B };
static int counter = 0;
extern int shared;
int load(const char *name);
static int helper(user_t *u) { return u->id; }
int main(int argc, char **argv) {
    struct point p;
    if (argc > 1) { load(argv[1]); }
    printf("%d", SQUARE(2));
    return helper(NULL) ? 0 : store_open(MAX);
}
"#;

    const CPP_SAMPLE: &str = r#"#ifndef AUTH_HPP
#define AUTH_HPP
#include "store.hpp"
#include <vector>
namespace app {
namespace auth {
class Service : public Base, private Mixin {
public:
    explicit Service(Store* s) : store_(s) {}
    int login(const std::string& name);
    void check() { this->login("x"); }
private:
    Store* store_;
    void hidden() {}
};
int Service::login(const std::string& name) {
    store_->find(name);
    auto* r = new Result(name);
    return util::parse(name) + std::stoi(name);
}
template <typename T> T identity(T v) { return v; }
struct Pair { int a; };
using Id = int;
namespace { int internal() { return 1; } }
}
}
using namespace app;
using app::auth::Service;
#endif
"#;

    #[test]
    fn extracts_c() {
        let file = parse_file(
            Path::new("src/main.c"),
            Language::C,
            &SourceText::from_bytes(C_SAMPLE.as_bytes()),
        )
        .unwrap();
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        insta::assert_snapshot!(summary(&file));
    }

    #[test]
    fn extracts_cpp() {
        let file = parse_file(
            Path::new("include/auth.hpp"),
            Language::Cpp,
            &SourceText::from_bytes(CPP_SAMPLE.as_bytes()),
        )
        .unwrap();
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        insta::assert_snapshot!(summary(&file));
    }

    #[test]
    fn headers_keep_cpp_classes() {
        let file = parse_file(
            Path::new("include/shape.h"),
            Language::C,
            &SourceText::from_bytes(b"namespace geo { class Shape { public: int area(); }; }\n"),
        )
        .unwrap();
        assert!(file.errors.is_empty());
        let names: Vec<&str> = file
            .declarations
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(names, ["geo", "geo::Shape"]);
    }
}
