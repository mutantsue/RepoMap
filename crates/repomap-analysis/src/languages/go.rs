//! Go extractor.
//!
//! Declarations: functions, methods (qualified by their receiver type),
//! struct and interface types with their fields and methods, type aliases
//! and definitions, and package-level constants and variables. A name is
//! exported when it starts with an upper-case letter.
//! Imports: `import "path"`, `import alias "path"`, `import . "path"` (a
//! glob), and `import _ "path"` (no binding). A package is bound to the last
//! element of its path, without a `/vN` major-version suffix.
//! References: calls (`f()`, `pkg.F()`, `recv.M()`), composite literals,
//! embedded types, and named types in signatures, fields, and conversions.
//! Calls on the method's own receiver variable are treated as calls on
//! `self`.

use std::path::Path;

use repomap_core::{Language, SymbolKind};
use tree_sitter::Node;

use super::common::{Builder, named_children};
use crate::model::{Extraction, Import, ImportKind, ImportedName, ReferenceKind};
use crate::parse::{Ctx, Extractor, span};

/// Extractor for Go sources.
pub struct GoExtractor;

impl Extractor for GoExtractor {
    fn language(&self) -> Language {
        Language::Go
    }

    fn version(&self) -> u32 {
        1
    }

    fn grammar(&self, _path: &Path) -> tree_sitter::Language {
        tree_sitter_go::LANGUAGE.into()
    }

    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction {
        let mut b = Builder::new(ctx, ".");
        let mut v = Visitor { receiver: None };
        for child in named_children(root) {
            v.top_level(&mut b, child);
        }
        b.finish()
    }
}

fn is_exported(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// The package name bound by an import path: its last element, skipping a
/// `/vN` major-version suffix.
pub(crate) fn package_name(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or(path);
    let is_version =
        last.len() > 1 && last.starts_with('v') && last[1..].chars().all(|c| c.is_ascii_digit());
    let name = match parts.next() {
        Some(previous) if is_version => previous,
        _ => last,
    };
    // `gopkg.in/yaml.v3` provides package `yaml`.
    match name.rsplit_once(".v") {
        Some((stem, version))
            if !stem.is_empty()
                && !version.is_empty()
                && version.chars().all(|c| c.is_ascii_digit()) =>
        {
            stem
        }
        _ => name,
    }
}

struct Visitor {
    /// Receiver variable of the method being visited.
    receiver: Option<String>,
}

impl Visitor {
    fn top_level(&mut self, b: &mut Builder<'_, '_>, node: Node<'_>) {
        let ctx = b.ctx;
        match node.kind() {
            "import_declaration" => {
                let mut specs = Vec::new();
                for child in named_children(node) {
                    match child.kind() {
                        "import_spec" => specs.push(child),
                        "import_spec_list" => specs.extend(
                            named_children(child)
                                .into_iter()
                                .filter(|c| c.kind() == "import_spec"),
                        ),
                        _ => {}
                    }
                }
                for spec in specs {
                    import(b, spec);
                }
            }
            "function_declaration" => {
                let Some(name) = ctx.field_text(node, "name") else {
                    return;
                };
                let body = node.child_by_field_name("body");
                let decl = b.declare(node, name, SymbolKind::Function, is_exported(name), body);
                b.within(decl, |b| self.signature_and_body(b, node, body));
            }
            "method_declaration" => {
                let Some(name) = ctx.field_text(node, "name") else {
                    return;
                };
                let receiver = node.child_by_field_name("receiver");
                let (variable, owner) = receiver
                    .and_then(|r| {
                        named_children(r)
                            .into_iter()
                            .find(|c| c.kind() == "parameter_declaration")
                    })
                    .map(|p| {
                        (
                            ctx.field_text(p, "name").map(str::to_owned),
                            p.child_by_field_name("type")
                                .and_then(|t| base_type(ctx, t)),
                        )
                    })
                    .unwrap_or_default();
                let qualified = match &owner {
                    Some(owner) => format!("{owner}.{name}"),
                    None => name.to_owned(),
                };
                let body = node.child_by_field_name("body");
                let kind = if owner.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let decl =
                    b.declare_qualified(node, name, qualified, kind, is_exported(name), body);
                let previous = std::mem::replace(&mut self.receiver, variable);
                b.within(decl, |b| {
                    if let Some(r) = receiver {
                        visit_types(b, r);
                    }
                    self.signature_and_body(b, node, body);
                });
                self.receiver = previous;
            }
            "type_declaration" => {
                for spec in named_children(node) {
                    if matches!(spec.kind(), "type_spec" | "type_alias") {
                        self.type_spec(b, spec);
                    }
                }
            }
            "const_declaration" | "var_declaration" => {
                let kind = if node.kind() == "const_declaration" {
                    SymbolKind::Constant
                } else {
                    SymbolKind::Variable
                };
                for spec in specs(node) {
                    self.value_spec(b, spec, kind);
                }
            }
            "package_clause" | "comment" => {}
            _ => self.expressions(b, node),
        }
    }

    fn signature_and_body(
        &mut self,
        b: &mut Builder<'_, '_>,
        node: Node<'_>,
        body: Option<Node<'_>>,
    ) {
        for field in ["type_parameters", "parameters", "result"] {
            if let Some(n) = node.child_by_field_name(field) {
                visit_types(b, n);
            }
        }
        if let Some(body) = body {
            self.expressions(b, body);
        }
    }

    fn type_spec(&mut self, b: &mut Builder<'_, '_>, spec: Node<'_>) {
        let ctx = b.ctx;
        let Some(name) = ctx.field_text(spec, "name") else {
            return;
        };
        let ty = spec.child_by_field_name("type");
        let kind = match ty.map(|t| t.kind()) {
            _ if spec.kind() == "type_alias" => SymbolKind::TypeAlias,
            Some("struct_type") => SymbolKind::Struct,
            Some("interface_type") => SymbolKind::Interface,
            _ => SymbolKind::TypeAlias,
        };
        let decl = b.declare(spec, name, kind, is_exported(name), ty);
        b.within(decl, |b| {
            if let Some(params) = spec.child_by_field_name("type_parameters") {
                visit_types(b, params);
            }
            let Some(ty) = ty else { return };
            match ty.kind() {
                "struct_type" => {
                    let fields = named_children(ty)
                        .into_iter()
                        .find(|c| c.kind() == "field_declaration_list");
                    for field in fields.map(named_children).unwrap_or_default() {
                        if field.kind() != "field_declaration" {
                            continue;
                        }
                        let field_type = field.child_by_field_name("type");
                        let mut cursor = field.walk();
                        let names: Vec<Node<'_>> = field
                            .children_by_field_name("name", &mut cursor)
                            .filter(|n| n.kind() == "field_identifier")
                            .collect();
                        if names.is_empty() {
                            // An embedded type.
                            if let Some(path) = field_type.and_then(|t| type_path(ctx, t)) {
                                b.reference(ReferenceKind::Inherit, path, None, field);
                            }
                            continue;
                        }
                        for n in names {
                            let field_name = ctx.text(n);
                            let decl = b.declare(
                                field,
                                field_name,
                                SymbolKind::Field,
                                is_exported(field_name),
                                None,
                            );
                            b.within(decl, |b| {
                                if let Some(t) = field_type {
                                    visit_types(b, t);
                                }
                            });
                        }
                    }
                }
                "interface_type" => {
                    for elem in named_children(ty) {
                        match elem.kind() {
                            "method_elem" => {
                                let Some(method) = ctx.field_text(elem, "name") else {
                                    continue;
                                };
                                let decl = b.declare(
                                    elem,
                                    method,
                                    SymbolKind::Method,
                                    is_exported(method),
                                    None,
                                );
                                b.within(decl, |b| {
                                    for field in ["parameters", "result"] {
                                        if let Some(n) = elem.child_by_field_name(field) {
                                            visit_types(b, n);
                                        }
                                    }
                                });
                            }
                            "type_elem" => {
                                // An embedded interface or a type constraint.
                                for t in named_children(elem) {
                                    if let Some(path) = type_path(ctx, t) {
                                        b.reference(ReferenceKind::Inherit, path, None, t);
                                    } else {
                                        visit_types(b, t);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => visit_types(b, ty),
            }
        });
    }

    fn value_spec(&mut self, b: &mut Builder<'_, '_>, spec: Node<'_>, kind: SymbolKind) {
        let ctx = b.ctx;
        let ty = spec.child_by_field_name("type");
        let value = spec.child_by_field_name("value");
        let mut cursor = spec.walk();
        let names: Vec<Node<'_>> = spec
            .children_by_field_name("name", &mut cursor)
            .filter(|n| n.kind() == "identifier")
            .collect();
        for n in names {
            let name = ctx.text(n);
            if name == "_" {
                continue;
            }
            let decl = b.declare(spec, name, kind, is_exported(name), value);
            b.within(decl, |b| {
                if let Some(t) = ty {
                    visit_types(b, t);
                }
                if let Some(v) = value {
                    self.expressions(b, v);
                }
            });
        }
    }

    /// Records calls and type uses inside statements and expressions.
    fn expressions(&mut self, b: &mut Builder<'_, '_>, node: Node<'_>) {
        let ctx = b.ctx;
        let mut cursor = node.walk();
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "call_expression" => {
                    if let Some(function) = n.child_by_field_name("function") {
                        match function.kind() {
                            "identifier" => {
                                let name = ctx.text(function);
                                if !is_builtin_function(name) {
                                    b.reference(
                                        ReferenceKind::Call,
                                        vec![name.to_owned()],
                                        None,
                                        n,
                                    );
                                }
                            }
                            "selector_expression" => {
                                let field = ctx.field_text(function, "field").unwrap_or_default();
                                let operand = function.child_by_field_name("operand");
                                let receiver_text = operand.map(|o| ctx.text(o).to_owned());
                                let own = receiver_text.is_some()
                                    && receiver_text == self.receiver
                                    && operand.is_some_and(|o| o.kind() == "identifier");
                                if own {
                                    b.reference(
                                        ReferenceKind::Call,
                                        vec![field.to_owned()],
                                        Some("self".to_owned()),
                                        n,
                                    );
                                } else {
                                    let path = match operand.and_then(|o| dotted(ctx, o)) {
                                        Some(mut p) => {
                                            p.push(field.to_owned());
                                            p
                                        }
                                        None => vec![field.to_owned()],
                                    };
                                    b.reference(ReferenceKind::Call, path, receiver_text, n);
                                    if let Some(o) = operand {
                                        stack.push(o);
                                    }
                                }
                            }
                            // Conversions such as `[]byte(s)` or `(*T)(p)`.
                            _ => stack.push(function),
                        }
                    }
                    if let Some(args) = n.child_by_field_name("arguments") {
                        stack.push(args);
                    }
                }
                "composite_literal" => {
                    if let Some(t) = n.child_by_field_name("type") {
                        visit_types(b, t);
                    }
                    if let Some(body) = n.child_by_field_name("body") {
                        stack.push(body);
                    }
                }
                "type_assertion_expression" | "type_conversion_expression" => {
                    if let Some(t) = n.child_by_field_name("type") {
                        visit_types(b, t);
                    }
                    if let Some(o) = n.child_by_field_name("operand") {
                        stack.push(o);
                    }
                }
                "var_declaration" | "const_declaration" => {
                    // Local declarations: only their types and values.
                    for spec in specs(n) {
                        if let Some(t) = spec.child_by_field_name("type") {
                            visit_types(b, t);
                        }
                        if let Some(v) = spec.child_by_field_name("value") {
                            stack.push(v);
                        }
                    }
                }
                "type_declaration" => {
                    for spec in named_children(n) {
                        if let Some(t) = spec.child_by_field_name("type") {
                            visit_types(b, t);
                        }
                    }
                }
                "type_case" => {
                    let mut cursor = n.walk();
                    for t in n.children_by_field_name("type", &mut cursor) {
                        visit_types(b, t);
                    }
                    for child in named_children(n) {
                        if child.kind() != "type_identifier" && child.kind() != "qualified_type" {
                            stack.push(child);
                        }
                    }
                }
                "func_literal" => {
                    if let Some(params) = n.child_by_field_name("parameters") {
                        visit_types(b, params);
                    }
                    if let Some(result) = n.child_by_field_name("result") {
                        visit_types(b, result);
                    }
                    if let Some(body) = n.child_by_field_name("body") {
                        stack.push(body);
                    }
                }
                "comment" | "interpreted_string_literal" | "raw_string_literal" => {}
                _ => {
                    let children: Vec<_> = n.named_children(&mut cursor).collect();
                    stack.extend(children.into_iter().rev());
                }
            }
        }
    }
}

fn specs(node: Node<'_>) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    for child in named_children(node) {
        match child.kind() {
            "const_spec" | "var_spec" => out.push(child),
            "var_spec_list" => out.extend(
                named_children(child)
                    .into_iter()
                    .filter(|c| c.kind() == "var_spec"),
            ),
            _ => {}
        }
    }
    out
}

fn import(b: &mut Builder<'_, '_>, spec: Node<'_>) {
    let ctx = b.ctx;
    let Some(path_node) = spec.child_by_field_name("path") else {
        return;
    };
    let module = ctx
        .text(path_node)
        .trim_matches(|c| c == '"' || c == '`')
        .to_owned();
    if module.is_empty() {
        return;
    }
    let name = spec.child_by_field_name("name");
    let (kind, names) = match name.map(|n| (n.kind(), ctx.text(n))) {
        Some(("dot", _)) => (ImportKind::Glob, Vec::new()),
        Some(("blank_identifier", _)) => (ImportKind::Module, Vec::new()),
        Some((_, alias)) => (
            ImportKind::Module,
            vec![ImportedName {
                name: alias.to_owned(),
                alias: None,
            }],
        ),
        None => (
            ImportKind::Module,
            vec![ImportedName {
                name: package_name(&module).to_owned(),
                alias: None,
            }],
        ),
    };
    b.import(Import {
        module,
        kind,
        names,
        reexport: false,
        span: span(spec),
    });
}

/// The type named by a receiver or embedded field, without pointers and
/// type arguments.
fn base_type(ctx: &Ctx<'_>, node: Node<'_>) -> Option<String> {
    match node.kind() {
        "type_identifier" => Some(ctx.text(node).to_owned()),
        "pointer_type" | "parenthesized_type" => named_children(node)
            .into_iter()
            .find_map(|c| base_type(ctx, c)),
        "generic_type" => node
            .child_by_field_name("type")
            .and_then(|t| base_type(ctx, t)),
        _ => None,
    }
}

/// Path of a named type: `T`, `pkg.T`, `*T`, `T[A]`.
fn type_path(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "type_identifier" => {
            let name = ctx.text(node);
            (!is_builtin_type(name)).then(|| vec![name.to_owned()])
        }
        "qualified_type" => Some(vec![
            ctx.field_text(node, "package")?.to_owned(),
            ctx.field_text(node, "name")?.to_owned(),
        ]),
        "pointer_type" => named_children(node)
            .into_iter()
            .find_map(|c| type_path(ctx, c)),
        "generic_type" => type_path(ctx, node.child_by_field_name("type")?),
        _ => None,
    }
}

/// Records every named type inside a type expression or parameter list.
fn visit_types(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "type_identifier" | "qualified_type" => {
                if let Some(path) = type_path(ctx, n) {
                    b.reference(ReferenceKind::TypeUse, path, None, n);
                }
            }
            "identifier" | "field_identifier" | "comment" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// `a.b.c` selector chains of plain identifiers as path segments.
fn dotted(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "identifier" => Some(vec![ctx.text(node).to_owned()]),
        "selector_expression" => {
            let mut path = dotted(ctx, node.child_by_field_name("operand")?)?;
            path.push(ctx.field_text(node, "field")?.to_owned());
            Some(path)
        }
        _ => None,
    }
}

fn is_builtin_type(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "byte"
            | "complex64"
            | "complex128"
            | "error"
            | "float32"
            | "float64"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "rune"
            | "string"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
            | "any"
            | "comparable"
    )
}

fn is_builtin_function(name: &str) -> bool {
    matches!(
        name,
        "append"
            | "cap"
            | "clear"
            | "close"
            | "complex"
            | "copy"
            | "delete"
            | "imag"
            | "len"
            | "make"
            | "max"
            | "min"
            | "new"
            | "panic"
            | "print"
            | "println"
            | "real"
            | "recover"
    ) || is_builtin_type(name)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repomap_core::{Language, SourceText};

    use super::package_name;
    use crate::languages::tests::summary;
    use crate::parse::parse_file;

    const SAMPLE: &str = r#"package auth

import (
	"fmt"
	str "strings"
	"example.com/app/store"
	. "example.com/app/util"
	_ "embed"
	yaml "gopkg.in/yaml.v3"
)

const Max, min = 3, 1

var cache = map[string]*store.Item{}

type Service struct {
	store *store.Store
	Name  string
	Logger
}

type Finder interface {
	Reader
	Find(name string) (*User, error)
}

type ID = int

func NewService(s *store.Store) *Service {
	return &Service{store: s}
}

func (s *Service) Login(name string) error {
	if name == "" {
		return fmt.Errorf("empty")
	}
	s.check(str.ToUpper(name))
	u := store.Load(name)
	helper(u, func() { Audit(name) })
	_ = yaml.Marshal(u)
	return nil
}

func (s Service) check(name string) {}
"#;

    #[test]
    fn extracts_go() {
        let file = parse_file(
            Path::new("auth/service.go"),
            Language::Go,
            &SourceText::from_bytes(SAMPLE.as_bytes()),
        )
        .unwrap();
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        insta::assert_snapshot!(summary(&file));
    }

    #[test]
    fn package_names_skip_major_versions() {
        assert_eq!(package_name("fmt"), "fmt");
        assert_eq!(package_name("example.com/app/store"), "store");
        assert_eq!(package_name("github.com/x/y/v2"), "y");
        assert_eq!(package_name("gopkg.in/yaml.v3"), "yaml");
    }
}
