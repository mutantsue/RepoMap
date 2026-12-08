//! C# extractor.
//!
//! Declarations: namespaces (block and file-scoped; modules that contain
//! their types), classes, structs, interfaces, enums with their members,
//! records, delegates (type aliases), methods, constructors, properties,
//! events, and fields (`const` fields are constants). Top-level types are
//! exported unless `private`; members when `public`, `protected`, or
//! `internal`, and always inside an interface.
//! Imports: `using A.B;` (a glob over the namespace), `using static A.B.T;`
//! (a glob over the type's members), and `using X = A.B.T;`.
//! References: invocations, object creation, base types (a base whose name
//! looks like `IName` is an implemented interface), and named types in
//! signatures, fields, locals, casts, and patterns.

use std::path::Path;

use repomap_core::{Language, SymbolKind};
use tree_sitter::Node;

use super::common::{Builder, named_children};
use crate::model::{Extraction, Import, ImportKind, ImportedName, ReferenceKind};
use crate::parse::{Ctx, Extractor, span};

/// Extractor for C# sources.
pub struct CSharpExtractor;

impl Extractor for CSharpExtractor {
    fn language(&self) -> Language {
        Language::CSharp
    }

    fn version(&self) -> u32 {
        1
    }

    fn grammar(&self, _path: &Path) -> tree_sitter::Language {
        tree_sitter_c_sharp::LANGUAGE.into()
    }

    fn extract(&self, ctx: &Ctx<'_>, root: Node<'_>) -> Extraction {
        let mut b = Builder::new(ctx, ".");
        declarations(&mut b, root, Owner::Namespace);
        b.finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Namespace,
    Type,
    Interface,
}

fn modifiers(ctx: &Ctx<'_>, node: Node<'_>) -> Vec<String> {
    named_children(node)
        .into_iter()
        .filter(|c| c.kind() == "modifier")
        .map(|m| ctx.text(m).to_owned())
        .collect()
}

fn visible(modifiers: &[String], owner: Owner) -> bool {
    let has = |w: &str| modifiers.iter().any(|m| m == w);
    match owner {
        Owner::Interface => true,
        Owner::Namespace => !has("private"),
        Owner::Type => has("public") || has("protected") || has("internal"),
    }
}

/// Visits the declarations of a compilation unit, namespace, or type body.
fn declarations(b: &mut Builder<'_, '_>, node: Node<'_>, owner: Owner) {
    let children = named_children(node);
    let mut i = 0;
    while i < children.len() {
        let child = children[i];
        if child.kind() == "file_scoped_namespace_declaration" {
            // Everything after `namespace A.B;` belongs to it.
            let rest = &children[i + 1..];
            namespace(b, child, |b| {
                for &c in rest {
                    declaration(b, c, Owner::Namespace);
                }
            });
            return;
        }
        declaration(b, child, owner);
        i += 1;
    }
}

fn namespace(b: &mut Builder<'_, '_>, node: Node<'_>, f: impl FnOnce(&mut Builder<'_, '_>)) {
    let ctx = b.ctx;
    let Some(name) = ctx.field_text(node, "name") else {
        f(b);
        return;
    };
    let decl = b.declare(node, name, SymbolKind::Module, true, None);
    b.within(decl, f);
}

fn declaration(b: &mut Builder<'_, '_>, node: Node<'_>, owner: Owner) {
    let ctx = b.ctx;
    let kind = node.kind();
    let mods = modifiers(ctx, node);
    match kind {
        "using_directive" => using(b, node),
        "namespace_declaration" => {
            let body = node.child_by_field_name("body");
            namespace(b, node, |b| {
                if let Some(body) = body {
                    declarations(b, body, Owner::Namespace);
                }
            });
        }
        "class_declaration"
        | "struct_declaration"
        | "interface_declaration"
        | "record_declaration"
        | "record_struct_declaration"
        | "enum_declaration" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let symbol = match kind {
                "struct_declaration" | "record_struct_declaration" => SymbolKind::Struct,
                "interface_declaration" => SymbolKind::Interface,
                "enum_declaration" => SymbolKind::Enum,
                _ => SymbolKind::Class,
            };
            let body = node.child_by_field_name("body");
            let decl = b.declare(node, name, symbol, visible(&mods, owner), body);
            b.within(decl, |b| {
                attributes(b, node);
                for child in named_children(node) {
                    match child.kind() {
                        "base_list" => bases(b, child, symbol),
                        "type_parameter_list" | "type_parameter_constraints_clause" => {
                            visit_types(b, child);
                        }
                        "parameter_list" => {
                            // Positional record parameters become properties.
                            for param in named_children(child) {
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
                        _ => {}
                    }
                }
                let Some(body) = body else { return };
                if symbol == SymbolKind::Enum {
                    for member in named_children(body) {
                        if member.kind() != "enum_member_declaration" {
                            continue;
                        }
                        if let Some(variant) = ctx.field_text(member, "name") {
                            let value = member.child_by_field_name("value");
                            let decl = b.declare(member, variant, SymbolKind::Variant, true, value);
                            b.within(decl, |b| {
                                if let Some(v) = value {
                                    expressions(b, v);
                                }
                            });
                        }
                    }
                } else {
                    let inner = if symbol == SymbolKind::Interface {
                        Owner::Interface
                    } else {
                        Owner::Type
                    };
                    declarations(b, body, inner);
                }
            });
        }
        "delegate_declaration" => {
            let Some(name) = ctx.field_text(node, "name") else {
                return;
            };
            let decl = b.declare(
                node,
                name,
                SymbolKind::TypeAlias,
                visible(&mods, owner),
                None,
            );
            b.within(decl, |b| {
                for field in ["type", "parameters"] {
                    if let Some(n) = node.child_by_field_name(field) {
                        visit_types(b, n);
                    }
                }
            });
        }
        "method_declaration"
        | "constructor_declaration"
        | "destructor_declaration"
        | "operator_declaration"
        | "conversion_operator_declaration" => {
            let name = ctx.field_text(node, "name").unwrap_or(match kind {
                "operator_declaration" => "operator",
                "conversion_operator_declaration" => "conversion",
                _ => "",
            });
            if name.is_empty() {
                return;
            }
            let body = node.child_by_field_name("body").or_else(|| {
                named_children(node)
                    .into_iter()
                    .find(|c| c.kind() == "arrow_expression_clause")
            });
            let decl = b.declare(node, name, SymbolKind::Method, visible(&mods, owner), body);
            b.within(decl, |b| {
                attributes(b, node);
                for field in ["returns", "type", "parameters", "type_parameters"] {
                    if let Some(n) = node.child_by_field_name(field) {
                        visit_types(b, n);
                    }
                }
                for child in named_children(node) {
                    if child.kind() == "constructor_initializer" {
                        expressions(b, child);
                    }
                }
                if let Some(body) = body {
                    expressions(b, body);
                }
            });
        }
        "property_declaration" | "event_declaration" | "indexer_declaration" => {
            let name = ctx.field_text(node, "name").unwrap_or("this");
            let accessors = node.child_by_field_name("accessors");
            let value = node.child_by_field_name("value").or_else(|| {
                named_children(node)
                    .into_iter()
                    .find(|c| c.kind() == "arrow_expression_clause")
            });
            let decl = b.declare(node, name, SymbolKind::Field, visible(&mods, owner), None);
            b.within(decl, |b| {
                attributes(b, node);
                for field in ["type", "parameters"] {
                    if let Some(n) = node.child_by_field_name(field) {
                        visit_types(b, n);
                    }
                }
                if let Some(a) = accessors {
                    expressions(b, a);
                }
                if let Some(v) = value {
                    expressions(b, v);
                }
            });
        }
        "field_declaration" | "event_field_declaration" => {
            let constant = mods.iter().any(|m| m == "const");
            let symbol = if constant {
                SymbolKind::Constant
            } else {
                SymbolKind::Field
            };
            let Some(variables) = named_children(node)
                .into_iter()
                .find(|c| c.kind() == "variable_declaration")
            else {
                return;
            };
            let ty = variables.child_by_field_name("type");
            for declarator in named_children(variables) {
                if declarator.kind() != "variable_declarator" {
                    continue;
                }
                let Some(name) = ctx.field_text(declarator, "name") else {
                    continue;
                };
                let value = named_children(declarator).into_iter().nth(1);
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
        "global_statement" => expressions(b, node),
        _ => {}
    }
}

fn using(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    let alias = node.child_by_field_name("name");
    let Some(target) = children
        .iter()
        .rev()
        .find(|c| {
            matches!(c.kind(), "qualified_name" | "identifier" | "generic_name")
                && Some(**c) != alias
        })
        .map(|n| ctx.text(*n).to_owned())
    else {
        return;
    };
    // `using static A.B.T;` is a glob over `A.B.T` like a namespace using;
    // the resolver tells namespaces from types.
    let import = match alias {
        Some(alias) => {
            let (module, name) = target.rsplit_once('.').unwrap_or(("", target.as_str()));
            Import {
                module: module.to_owned(),
                kind: ImportKind::Named,
                names: vec![ImportedName {
                    name: name.to_owned(),
                    alias: Some(ctx.text(alias).to_owned()),
                }],
                reexport: false,
                span: span(node),
            }
        }
        None => Import {
            module: target,
            kind: ImportKind::Glob,
            names: Vec::new(),
            reexport: false,
            span: span(node),
        },
    };
    b.import(import);
}

fn attributes(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    for list in named_children(node)
        .into_iter()
        .filter(|c| c.kind() == "attribute_list")
    {
        for attribute in named_children(list) {
            if attribute.kind() != "attribute" {
                continue;
            }
            if let Some(path) = attribute
                .child_by_field_name("name")
                .and_then(|n| type_path(ctx, n))
            {
                b.reference(ReferenceKind::TypeUse, path, None, attribute);
            }
            for args in named_children(attribute)
                .into_iter()
                .filter(|c| c.kind() == "attribute_argument_list")
            {
                expressions(b, args);
            }
        }
    }
}

/// Looks like an interface by .NET naming: `I` followed by a capital.
fn interface_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next() == Some('I') && chars.next().is_some_and(char::is_uppercase)
}

fn bases(b: &mut Builder<'_, '_>, list: Node<'_>, owner: SymbolKind) {
    let ctx = b.ctx;
    for base in named_children(list) {
        let ty = if base.kind() == "primary_constructor_base_type" {
            base.child_by_field_name("type").unwrap_or(base)
        } else {
            base
        };
        let Some(path) = type_path(ctx, ty) else {
            visit_types(b, ty);
            continue;
        };
        let last = path.last().map_or("", String::as_str);
        let kind = if owner == SymbolKind::Interface {
            ReferenceKind::Inherit
        } else if owner == SymbolKind::Struct || interface_name(last) {
            ReferenceKind::Implement
        } else {
            ReferenceKind::Inherit
        };
        b.reference(kind, path, None, base);
        if ty.kind() == "generic_name" {
            visit_types(b, ty);
        }
        if let Some(args) = named_children(base)
            .into_iter()
            .find(|c| c.kind() == "argument_list")
        {
            expressions(b, args);
        }
    }
}

/// `A.B.C` as identifiers, qualified names, or generic names.
fn type_path(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    let path = match node.kind() {
        "identifier" => vec![ctx.text(node).to_owned()],
        "generic_name" => vec![
            named_children(node)
                .into_iter()
                .find(|c| c.kind() == "identifier")
                .map(|n| ctx.text(n).to_owned())?,
        ],
        "qualified_name" => {
            let mut path = type_path(ctx, node.child_by_field_name("qualifier")?)?;
            path.extend(type_path(ctx, node.child_by_field_name("name")?)?);
            path
        }
        "alias_qualified_name" => type_path(ctx, node.child_by_field_name("name")?)?,
        _ => return None,
    };
    (!(path.len() == 1 && is_builtin_type(&path[0]))).then_some(path)
}

/// Records every named type inside a type or parameter list.
fn visit_types(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "identifier" | "qualified_name" | "generic_name" => {
                if let Some(path) = type_path(ctx, n) {
                    b.reference(ReferenceKind::TypeUse, path, None, n);
                }
                if n.kind() == "generic_name" {
                    for args in named_children(n)
                        .into_iter()
                        .filter(|c| c.kind() == "type_argument_list")
                    {
                        stack.push(args);
                    }
                }
            }
            "parameter" => {
                if let Some(t) = n.child_by_field_name("type") {
                    stack.push(t);
                }
                for list in named_children(n)
                    .into_iter()
                    .filter(|c| c.kind() == "attribute_list")
                {
                    stack.push(list);
                }
            }
            "type_parameter" | "predefined_type" | "comment" => {}
            _ => {
                let children: Vec<_> = n.named_children(&mut cursor).collect();
                stack.extend(children.into_iter().rev());
            }
        }
    }
}

/// `a.b.c` member accesses of plain identifiers as path segments.
fn dotted(ctx: &Ctx<'_>, node: Node<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "identifier" => Some(vec![ctx.text(node).to_owned()]),
        "member_access_expression" => {
            let mut path = dotted(ctx, node.child_by_field_name("expression")?)?;
            path.extend(type_path(ctx, node.child_by_field_name("name")?)?);
            Some(path)
        }
        _ => None,
    }
}

/// Records calls and type uses inside a body, initializer, or argument.
fn expressions(b: &mut Builder<'_, '_>, node: Node<'_>) {
    let ctx = b.ctx;
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "invocation_expression" => {
                if let Some(function) = n.child_by_field_name("function") {
                    match function.kind() {
                        "identifier" | "generic_name" => {
                            if let Some(name) = type_path(ctx, function)
                                .or_else(|| Some(vec![ctx.text(function).to_owned()]))
                                && !is_builtin_function(&name[0])
                            {
                                b.reference(ReferenceKind::Call, name, None, n);
                            }
                        }
                        "member_access_expression" => {
                            let name = function
                                .child_by_field_name("name")
                                .and_then(|x| {
                                    type_path(ctx, x).or_else(|| Some(vec![ctx.text(x).to_owned()]))
                                })
                                .unwrap_or_default();
                            let object = function.child_by_field_name("expression");
                            match object {
                                Some(o) if matches!(o.kind(), "this" | "base") => {
                                    let receiver = if o.kind() == "this" { "this" } else { "base" };
                                    b.reference(
                                        ReferenceKind::Call,
                                        name,
                                        Some(receiver.to_owned()),
                                        n,
                                    );
                                }
                                Some(o) => {
                                    let path = match dotted(ctx, o) {
                                        Some(mut p) => {
                                            p.extend(name);
                                            p
                                        }
                                        None => {
                                            stack.push(o);
                                            name
                                        }
                                    };
                                    b.reference(
                                        ReferenceKind::Call,
                                        path,
                                        Some(ctx.text(o).to_owned()),
                                        n,
                                    );
                                }
                                None => b.reference(ReferenceKind::Call, name, None, n),
                            }
                        }
                        _ => stack.push(function),
                    }
                }
                if let Some(args) = n.child_by_field_name("arguments") {
                    stack.push(args);
                }
            }
            "object_creation_expression" => {
                if let Some(t) = n.child_by_field_name("type") {
                    if let Some(path) = type_path(ctx, t) {
                        b.reference(ReferenceKind::Call, path, None, n);
                    }
                    if t.kind() == "generic_name" {
                        visit_types(b, t);
                    }
                }
                for field in ["arguments", "initializer"] {
                    if let Some(x) = n.child_by_field_name(field) {
                        stack.push(x);
                    }
                }
            }
            "variable_declaration"
            | "cast_expression"
            | "declaration_pattern"
            | "type_pattern"
            | "typeof_expression"
            | "default_expression"
            | "as_expression"
            | "is_expression"
            | "catch_declaration"
            | "array_creation_expression"
            | "local_function_statement" => {
                let ty = n.child_by_field_name("type");
                if let Some(t) = ty {
                    visit_types(b, t);
                }
                // `x as T`, `x is T`: the right side is a type.
                let right_is_type = matches!(n.kind(), "as_expression" | "is_expression");
                let right = n.child_by_field_name("right").filter(|_| right_is_type);
                if let Some(r) = right {
                    visit_types(b, r);
                }
                for child in named_children(n) {
                    if Some(child) != ty && Some(child) != right {
                        stack.push(child);
                    }
                }
            }
            "comment" | "string_literal" | "verbatim_string_literal" | "raw_string_literal" => {}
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
        "var"
            | "dynamic"
            | "nameof"
            | "String"
            | "Object"
            | "Int32"
            | "Int64"
            | "Boolean"
            | "Double"
            | "Decimal"
            | "DateTime"
            | "TimeSpan"
            | "Guid"
            | "Exception"
            | "Task"
            | "ValueTask"
            | "Action"
            | "Func"
            | "IEnumerable"
            | "IList"
            | "List"
            | "Dictionary"
            | "HashSet"
            | "IDisposable"
            | "Console"
            | "Math"
    )
}

fn is_builtin_function(name: &str) -> bool {
    matches!(name, "nameof" | "typeof" | "sizeof" | "default")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repomap_core::{Language, SourceText};

    use crate::languages::tests::summary;
    use crate::parse::parse_file;

    const SAMPLE: &str = r#"using System;
using App.Store;
using static App.Util.Strings;
using Db = App.Store.Database;

namespace App.Auth
{
    [Serializable]
    public class AuthService : BaseService, IFinder
    {
        private const int Max = 3;
        public string Name { get; set; }
        private Store store;

        public AuthService(Store store) { this.store = store; }

        public User Login(string name)
        {
            if (name == null) { throw new AuthException("empty"); }
            this.Check(Upper(name));
            var users = Users.All<User>();
            return App.Store.Users.Find(name);
        }

        void Check(string s) => Helper(s);
    }

    interface IFinder : IReader { User Find(string name); }
    struct Point : IComparable { int X; }
    enum Mode { A, B = 2 }
    record Pair(Store Left, int Right);
    delegate void Hook(Mode mode);
}
"#;

    #[test]
    fn extracts_csharp() {
        let file = parse_file(
            Path::new("src/Auth/AuthService.cs"),
            Language::CSharp,
            &SourceText::from_bytes(SAMPLE.as_bytes()),
        )
        .unwrap();
        assert!(file.errors.is_empty(), "{:?}", file.errors);
        insta::assert_snapshot!(summary(&file));
    }

    #[test]
    fn file_scoped_namespaces_contain_the_rest_of_the_file() {
        let file = parse_file(
            Path::new("Users.cs"),
            Language::CSharp,
            &SourceText::from_bytes(
                b"namespace App.Store;\npublic static class Users { public static User Find(string n) => null; }\n",
            ),
        )
        .unwrap();
        let names: Vec<&str> = file
            .declarations
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(
            names,
            ["App.Store", "App.Store.Users", "App.Store.Users.Find"]
        );
    }
}
