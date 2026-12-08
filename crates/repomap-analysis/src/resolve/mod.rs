//! Project-wide resolution of imports and references.
//!
//! The resolver takes every parsed file plus the project [`Layout`] and turns
//! names as written into graph edges. Every edge carries a resolution state,
//! a confidence grade, and a short evidence string, and nothing is dropped:
//! a reference that cannot be bound becomes an `unresolved` edge, and a name
//! that matches several declarations becomes one `candidates` edge per
//! declaration.
//!
//! Confidence grades:
//!
//! - **exact**: the target is determined syntactically (a declaration in the
//!   same file, containment, a relative module path).
//! - **high**: bound through an explicit import to an exported declaration.
//! - **medium**: bound through a glob import, a re-export chain, a
//!   non-exported target, or the only declaration with that name.
//! - **low**: one of several same-named declarations.
//!
//! Resolution also records which inputs each result depended on (names,
//! modules, files, configuration), so incremental analysis can re-resolve
//! only what a change can affect.

pub mod layout;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use repomap_core::{Confidence, EdgeKind, Language, Resolution, Span, SymbolKind};
use serde::Serialize;

pub use layout::{GoModule, GoResolution, JsResolution, Layout, RustCrate, TsPaths};

use crate::languages::cfamily::NAMESPACE_PREFIX;
use crate::model::{Import, ImportKind, ParsedFile, Reference, ReferenceKind};

/// Re-export chains longer than this are reported as unresolved.
const MAX_DEPTH: usize = 6;
/// Name matches above this count are too ambiguous to record as candidates.
const MAX_CANDIDATES: usize = 10;

/// Identity of a graph node produced by analysis.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeKey {
    /// A source file.
    File {
        /// Project-relative path.
        path: PathBuf,
    },
    /// A declaration inside a file.
    Symbol {
        /// Project-relative path of the declaring file.
        path: PathBuf,
        /// Qualified name within the file.
        qualified_name: String,
    },
}

impl NodeKey {
    /// Project-relative path of the node's file.
    pub fn path(&self) -> &Path {
        match self {
            Self::File { path } | Self::Symbol { path, .. } => path,
        }
    }
}

/// Destination of an edge.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Target {
    /// A node in this project.
    Node(NodeKey),
    /// Something outside the project: a package, standard library item, or
    /// language built-in.
    External(String),
    /// A name that could not be bound, as written.
    Unresolved(String),
}

impl Target {
    /// Destination key for targets without a node (`external:` or
    /// `unresolved:` prefixed).
    pub fn key(&self) -> Option<String> {
        match self {
            Self::Node(_) => None,
            Self::External(name) => Some(format!("external:{name}")),
            Self::Unresolved(name) => Some(format!("unresolved:{name}")),
        }
    }
}

/// Where in the source an edge was observed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Site {
    /// Project-relative path.
    pub path: PathBuf,
    /// Location of the import, call, or type use.
    pub span: Span,
}

/// A relationship with its resolution state and evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedEdge {
    /// Relationship kind.
    pub kind: EdgeKind,
    /// Source node.
    pub source: NodeKey,
    /// Destination.
    pub target: Target,
    /// Resolution state.
    pub resolution: Resolution,
    /// Confidence grade.
    pub confidence: Confidence,
    /// Short human-readable reason for the result.
    pub evidence: String,
    /// Number of alternatives when `resolution` is `candidates`.
    pub candidate_count: u32,
    /// First site where the relationship was observed.
    pub site: Option<Site>,
}

/// Kind of input a resolution result depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// A declaration name in a file (`path#name`), or any file (`*#name`).
    Name,
    /// A module specifier as written in an import.
    Module,
    /// A project file.
    File,
    /// A configuration file such as `tsconfig.json` or `Cargo.toml`.
    Config,
}

impl InputKind {
    /// Stable string form used in storage.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Module => "module",
            Self::File => "file",
            Self::Config => "config",
        }
    }
}

/// "The result for `consumer` depends on `key`."
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct Dependency {
    /// Node whose edges would change if the input changed.
    pub consumer: NodeKey,
    /// Input kind.
    pub kind: InputKind,
    /// Input key.
    pub key: String,
}

/// Output of project-wide resolution.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ResolvedGraph {
    /// Edges, sorted and de-duplicated by (kind, source, target).
    pub edges: Vec<ResolvedEdge>,
    /// Resolution dependencies, sorted and de-duplicated.
    pub dependencies: Vec<Dependency>,
}

impl ResolvedGraph {
    /// Number of edges in a resolution state (containment excluded).
    pub fn count(&self, resolution: Resolution) -> usize {
        self.edges
            .iter()
            .filter(|e| e.kind != EdgeKind::Contains && e.resolution == resolution)
            .count()
    }
}

/// Resolves imports and references across all parsed files.
pub fn resolve(files: &[ParsedFile], layout: &Layout) -> ResolvedGraph {
    Resolver::new(files, layout).run(None)
}

/// Resolves like [`resolve`] but only emits edges and dependencies whose
/// source lies in one of the `include` files. Symbol tables are still built
/// from every file, so the emitted edges equal those of a full resolution.
pub fn resolve_subset(
    files: &[ParsedFile],
    layout: &Layout,
    include: &HashSet<PathBuf>,
) -> ResolvedGraph {
    Resolver::new(files, layout).run(Some(include))
}

/// A module as seen from an import or a qualified path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Module {
    /// A parsed project file, optionally narrowed to an inline module or
    /// type prefix inside it.
    File { file: usize, prefix: String },
    /// A project file without extracted symbols (e.g. JSON, CSS).
    Opaque(PathBuf),
    /// A Python namespace package (a directory without `__init__.py`).
    Namespace(String),
    /// Declarations spread over several files: a Go package (keyed by its
    /// directory) or a Java package, C# namespace, or C++ namespace (keyed
    /// by its name). Members are looked up as `prefix` + name, so a prefix
    /// longer than the namespace names a type inside it (`import static`).
    Package {
        family: u8,
        namespace: String,
        prefix: String,
    },
    /// Outside the project; the separator joins member names.
    External(String, &'static str),
    /// A module specifier that names nothing in the project.
    Missing(String),
}

#[derive(Debug, Clone)]
enum Binding {
    Module(Module),
    Item { module: Module, name: String },
}

/// Result of looking a name up.
#[derive(Debug, Clone)]
enum Found {
    Decls {
        hits: Vec<(usize, u32)>,
        confidence: Confidence,
        evidence: String,
    },
    Module(Module),
    External(String, &'static str),
    Missing(String),
}

/// Per-file symbol table.
#[derive(Default)]
struct Table {
    sep: &'static str,
    by_qualified: HashMap<String, Vec<u32>>,
    /// Local name → binding, and whether the binding is re-exported.
    bindings: HashMap<String, (Binding, bool)>,
    /// Glob imports, and whether each is re-exported.
    globs: Vec<(Module, bool)>,
    rust_module: Option<(String, Vec<String>)>,
    python_module: Option<String>,
    python_is_package: bool,
}

struct Resolver<'a> {
    files: &'a [ParsedFile],
    layout: &'a Layout,
    by_path: HashMap<&'a Path, usize>,
    rust_modules: HashMap<String, usize>,
    rust_crates: HashSet<String>,
    python_modules: HashMap<String, usize>,
    python_packages: HashSet<String>,
    /// Files of each package or namespace, keyed by language family.
    packages: HashMap<(u8, String), Vec<usize>>,
    by_name: HashMap<&'a str, Vec<(usize, u32)>>,
    tables: Vec<Table>,
    edges: Vec<ResolvedEdge>,
    deps: Vec<Dependency>,
}

fn separator(language: Language) -> &'static str {
    if matches!(language, Language::Rust | Language::C | Language::Cpp) {
        "::"
    } else {
        "."
    }
}

const C_FAMILY: u8 = 4;
/// Extensions of C and C++ source (not header) files.
const SOURCE_EXTENSIONS: &[&str] = &["c", "cc", "cpp", "cxx", "c++"];
const GO: u8 = 5;
const JAVA: u8 = 6;
const CSHARP: u8 = 7;

fn family(language: Language) -> u8 {
    match language {
        Language::JavaScript | Language::TypeScript => 1,
        Language::Python => 2,
        Language::Rust => 3,
        Language::C | Language::Cpp => C_FAMILY,
        Language::Go => GO,
        Language::Java => JAVA,
        Language::CSharp => CSHARP,
        _ => 0,
    }
}

/// Families whose namespaces span files and are declared as modules.
fn has_namespaces(family: u8) -> bool {
    matches!(family, C_FAMILY | JAVA | CSHARP)
}

/// Families where a bare name inside a method also finds the members of
/// the enclosing type (an implicit `this`).
fn implicit_this(family: u8) -> bool {
    matches!(family, C_FAMILY | JAVA | CSHARP)
}

fn family_separator(family: u8) -> &'static str {
    if family == C_FAMILY { "::" } else { "." }
}

/// Package key of a Go file: its directory.
fn go_package(path: &Path) -> String {
    display(path.parent().unwrap_or_else(|| Path::new("")))
}

fn display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn is_type_container(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::Trait
            | SymbolKind::Interface
            | SymbolKind::Impl
    )
}

fn accepts(reference: ReferenceKind, kind: SymbolKind) -> bool {
    match reference {
        ReferenceKind::Call => matches!(
            kind,
            SymbolKind::Function
                | SymbolKind::Method
                | SymbolKind::Class
                | SymbolKind::Struct
                | SymbolKind::Variant
                | SymbolKind::Macro
        ),
        ReferenceKind::TypeUse | ReferenceKind::Inherit | ReferenceKind::Implement => matches!(
            kind,
            SymbolKind::Class
                | SymbolKind::Struct
                | SymbolKind::Enum
                | SymbolKind::Trait
                | SymbolKind::Interface
                | SymbolKind::TypeAlias
        ),
    }
}

fn edge_kind(reference: ReferenceKind) -> EdgeKind {
    match reference {
        ReferenceKind::Call => EdgeKind::Calls,
        ReferenceKind::TypeUse => EdgeKind::References,
        ReferenceKind::Inherit => EdgeKind::Inherits,
        ReferenceKind::Implement => EdgeKind::Implements,
    }
}

fn is_builtin(language: Language, name: &str) -> bool {
    match language {
        Language::Python => matches!(
            name,
            "print"
                | "len"
                | "range"
                | "str"
                | "int"
                | "float"
                | "bool"
                | "bytes"
                | "list"
                | "dict"
                | "set"
                | "tuple"
                | "open"
                | "isinstance"
                | "issubclass"
                | "super"
                | "enumerate"
                | "zip"
                | "map"
                | "filter"
                | "sorted"
                | "reversed"
                | "min"
                | "max"
                | "sum"
                | "any"
                | "all"
                | "abs"
                | "getattr"
                | "setattr"
                | "hasattr"
                | "type"
                | "object"
                | "iter"
                | "next"
                | "repr"
                | "hash"
                | "id"
                | "input"
                | "format"
                | "vars"
                | "dir"
                | "callable"
                | "round"
                | "divmod"
                | "property"
                | "staticmethod"
                | "classmethod"
                | "Exception"
                | "ValueError"
                | "TypeError"
                | "KeyError"
                | "IndexError"
                | "RuntimeError"
                | "NotImplementedError"
                | "AttributeError"
                | "OSError"
                | "StopIteration"
        ),
        Language::JavaScript | Language::TypeScript => matches!(
            name,
            "console"
                | "Math"
                | "JSON"
                | "Object"
                | "Array"
                | "Promise"
                | "String"
                | "Number"
                | "Boolean"
                | "Date"
                | "Error"
                | "TypeError"
                | "Map"
                | "Set"
                | "WeakMap"
                | "Symbol"
                | "BigInt"
                | "RegExp"
                | "URL"
                | "parseInt"
                | "parseFloat"
                | "isNaN"
                | "setTimeout"
                | "clearTimeout"
                | "setInterval"
                | "clearInterval"
                | "process"
                | "Buffer"
                | "fetch"
                | "window"
                | "document"
                | "globalThis"
                | "Reflect"
                | "encodeURIComponent"
                | "decodeURIComponent"
                | "structuredClone"
                | "queueMicrotask"
                | "super"
        ),
        Language::Rust => matches!(
            name,
            "Some"
                | "None"
                | "Ok"
                | "Err"
                | "Box"
                | "Vec"
                | "String"
                | "Option"
                | "Result"
                | "Default"
                | "drop"
                | "Rc"
                | "Arc"
                | "Cell"
                | "RefCell"
                | "HashMap"
                | "HashSet"
                | "BTreeMap"
                | "BTreeSet"
                | "Into"
                | "From"
                | "Iterator"
                | "std"
                | "core"
                | "alloc"
        ),
        // Built-in functions and types are filtered by the Go extractor;
        // these are predeclared identifiers that may still be referenced.
        Language::Go => matches!(name, "error" | "any" | "comparable" | "iota"),
        Language::Java => matches!(
            name,
            "String"
                | "Object"
                | "System"
                | "Math"
                | "Integer"
                | "Long"
                | "Double"
                | "Boolean"
                | "Character"
                | "Thread"
                | "StringBuilder"
                | "Objects"
                | "Arrays"
                | "Collections"
                | "List"
                | "Map"
                | "Set"
                | "Optional"
                | "Exception"
                | "RuntimeException"
                | "IllegalArgumentException"
                | "IllegalStateException"
                | "UnsupportedOperationException"
                | "NullPointerException"
        ),
        Language::CSharp => matches!(
            name,
            "Console"
                | "Math"
                | "String"
                | "Object"
                | "Convert"
                | "Guid"
                | "DateTime"
                | "TimeSpan"
                | "Task"
                | "Enumerable"
                | "List"
                | "Dictionary"
                | "HashSet"
                | "Exception"
                | "ArgumentException"
                | "ArgumentNullException"
                | "InvalidOperationException"
                | "NotImplementedException"
                | "NotSupportedException"
                | "nameof"
        ),
        Language::C | Language::Cpp => matches!(
            name,
            "printf"
                | "fprintf"
                | "sprintf"
                | "snprintf"
                | "vsnprintf"
                | "puts"
                | "fputs"
                | "putchar"
                | "getchar"
                | "scanf"
                | "sscanf"
                | "fopen"
                | "fclose"
                | "fread"
                | "fwrite"
                | "fgets"
                | "fflush"
                | "fseek"
                | "ftell"
                | "perror"
                | "malloc"
                | "calloc"
                | "realloc"
                | "free"
                | "memcpy"
                | "memmove"
                | "memset"
                | "memcmp"
                | "strlen"
                | "strcmp"
                | "strncmp"
                | "strcpy"
                | "strncpy"
                | "strcat"
                | "strchr"
                | "strrchr"
                | "strstr"
                | "strdup"
                | "atoi"
                | "atol"
                | "atof"
                | "strtol"
                | "strtoul"
                | "strtod"
                | "abs"
                | "exit"
                | "abort"
                | "assert"
                | "qsort"
                | "time"
                | "rand"
                | "srand"
                | "va_start"
                | "va_end"
                | "va_arg"
                | "static_cast"
                | "dynamic_cast"
                | "reinterpret_cast"
                | "const_cast"
                | "offsetof"
                | "std"
        ),
        _ => false,
    }
}

impl<'a> Resolver<'a> {
    fn new(files: &'a [ParsedFile], layout: &'a Layout) -> Self {
        let mut r = Self {
            files,
            layout,
            by_path: HashMap::new(),
            rust_modules: HashMap::new(),
            rust_crates: layout.rust_crates.iter().map(|c| c.name.clone()).collect(),
            python_modules: HashMap::new(),
            python_packages: HashSet::new(),
            packages: HashMap::new(),
            by_name: HashMap::new(),
            tables: Vec::with_capacity(files.len()),
            edges: Vec::new(),
            deps: Vec::new(),
        };
        for (fi, file) in files.iter().enumerate() {
            r.by_path.insert(file.path.as_path(), fi);
            let mut table = Table {
                sep: separator(file.language),
                ..Table::default()
            };
            for (di, decl) in file.declarations.iter().enumerate() {
                let di = u32::try_from(di).unwrap_or(u32::MAX);
                table
                    .by_qualified
                    .entry(decl.qualified_name.clone())
                    .or_default()
                    .push(di);
                if decl.kind != SymbolKind::Impl {
                    r.by_name
                        .entry(decl.name.as_str())
                        .or_default()
                        .push((fi, di));
                }
            }
            match file.language {
                Language::Rust => {
                    if let Some((krate, segments)) = layout.rust_module(&file.path) {
                        let key = std::iter::once(krate.as_str())
                            .chain(segments.iter().map(String::as_str))
                            .collect::<Vec<_>>()
                            .join("::");
                        let is_lib = file.path.file_name().is_some_and(|n| n == "lib.rs");
                        if is_lib || !r.rust_modules.contains_key(&key) {
                            r.rust_modules.insert(key, fi);
                        }
                        r.rust_crates.insert(krate.clone());
                        table.rust_module = Some((krate, segments));
                    }
                }
                Language::Python => {
                    if let Some(module) = layout.python_module(&file.path) {
                        let is_py = file.path.extension().is_some_and(|e| e == "py");
                        if is_py || !r.python_modules.contains_key(&module) {
                            r.python_modules.insert(module.clone(), fi);
                        }
                        let mut prefix = module.as_str();
                        while let Some((head, _)) = prefix.rsplit_once('.') {
                            r.python_packages.insert(head.to_owned());
                            prefix = head;
                        }
                        table.python_is_package =
                            file.path.file_stem().is_some_and(|s| s == "__init__");
                        if table.python_is_package {
                            r.python_packages.insert(module.clone());
                        }
                        table.python_module = Some(module);
                    }
                }
                Language::Go => {
                    r.packages
                        .entry((GO, go_package(&file.path)))
                        .or_default()
                        .push(fi);
                }
                language if has_namespaces(family(language)) => {
                    let fam = family(language);
                    let sep = separator(language);
                    for decl in &file.declarations {
                        if decl.kind != SymbolKind::Module {
                            continue;
                        }
                        // A namespace and every enclosing one.
                        let mut name = decl.qualified_name.as_str();
                        loop {
                            let files = r.packages.entry((fam, name.to_owned())).or_default();
                            if files.last() != Some(&fi) {
                                files.push(fi);
                            }
                            match name.rsplit_once(sep) {
                                Some((head, _)) => name = head,
                                None => break,
                            }
                        }
                    }
                }
                _ => {}
            }
            r.tables.push(table);
        }
        for files in r.packages.values_mut() {
            files.sort_unstable();
            files.dedup();
        }
        r
    }

    fn run(mut self, include: Option<&HashSet<PathBuf>>) -> ResolvedGraph {
        let included = |file: &ParsedFile| include.is_none_or(|set| set.contains(&file.path));
        for fi in 0..self.files.len() {
            if included(&self.files[fi]) {
                self.containment(fi);
            }
            self.bind_imports(fi);
        }
        for fi in 0..self.files.len() {
            if !included(&self.files[fi]) {
                continue;
            }
            for reference in &self.files[fi].references {
                self.resolve_reference(fi, reference);
            }
        }
        for config in self.layout.config_inputs() {
            let language = match config.file_name().and_then(|n| n.to_str()) {
                Some("Cargo.toml") => Language::Rust,
                Some("go.mod") => Language::Go,
                _ => continue,
            };
            {
                // Crate names and module paths come from manifests; every
                // file of the language depends on them.
                for (fi, file) in self.files.iter().enumerate() {
                    if file.language == language {
                        self.deps.push(Dependency {
                            consumer: self.file_key(fi),
                            kind: InputKind::Config,
                            key: display(&config),
                        });
                    }
                }
            }
        }
        let mut edges = self.edges;
        let mut deps = self.deps;
        if let Some(set) = include {
            edges.retain(|e| set.contains(e.source.path()));
            deps.retain(|d| set.contains(d.consumer.path()));
        }
        edges.sort_by(|a, b| (a.kind, &a.source, &a.target).cmp(&(b.kind, &b.source, &b.target)));
        edges.dedup_by(|a, b| a.kind == b.kind && a.source == b.source && a.target == b.target);
        let mut dependencies = deps;
        dependencies.sort();
        dependencies.dedup();
        ResolvedGraph {
            edges,
            dependencies,
        }
    }

    fn file_key(&self, fi: usize) -> NodeKey {
        NodeKey::File {
            path: self.files[fi].path.clone(),
        }
    }

    fn symbol_key(&self, fi: usize, di: u32) -> NodeKey {
        NodeKey::Symbol {
            path: self.files[fi].path.clone(),
            qualified_name: self.files[fi].declarations[di as usize]
                .qualified_name
                .clone(),
        }
    }

    fn source_key(&self, fi: usize, enclosing: Option<u32>) -> NodeKey {
        enclosing.map_or_else(|| self.file_key(fi), |di| self.symbol_key(fi, di))
    }

    fn containment(&mut self, fi: usize) {
        for (di, decl) in self.files[fi].declarations.iter().enumerate() {
            let di = u32::try_from(di).unwrap_or(u32::MAX);
            self.edges.push(ResolvedEdge {
                kind: EdgeKind::Contains,
                source: self.source_key(fi, decl.parent),
                target: Target::Node(self.symbol_key(fi, di)),
                resolution: Resolution::Resolved,
                confidence: Confidence::Exact,
                evidence: "declared in source".to_owned(),
                candidate_count: 0,
                site: Some(Site {
                    path: self.files[fi].path.clone(),
                    span: decl.span,
                }),
            });
        }
    }

    // ---------------------------------------------------------------------
    // Modules and imports
    // ---------------------------------------------------------------------

    fn module_for_file(&self, path: &Path) -> Module {
        match self.by_path.get(path) {
            Some(&file) => Module::File {
                file,
                prefix: String::new(),
            },
            None => Module::Opaque(path.to_path_buf()),
        }
    }

    /// Resolves an import's module specifier.
    fn resolve_module(&mut self, fi: usize, import: &Import) -> Module {
        let file = &self.files[fi];
        let spec = import.module.as_str();
        match file.language {
            Language::Rust => {
                if import.kind == ImportKind::ModuleDecl {
                    return self.rust_child(fi, spec);
                }
                let segments: Vec<&str> = spec.split("::").filter(|s| !s.is_empty()).collect();
                self.rust_path(fi, &segments)
            }
            Language::Python => self.python_spec(fi, spec),
            Language::JavaScript | Language::TypeScript => {
                if spec.is_empty() {
                    return Module::File {
                        file: fi,
                        prefix: String::new(),
                    };
                }
                match self.layout.resolve_js(&file.path, spec) {
                    JsResolution::File(path, config) => {
                        if let Some(config) = config {
                            self.deps.push(Dependency {
                                consumer: self.file_key(fi),
                                kind: InputKind::Config,
                                key: display(&config),
                            });
                        }
                        self.module_for_file(&path)
                    }
                    JsResolution::Package(name) => Module::External(name, "."),
                    JsResolution::Missing => Module::Missing(spec.to_owned()),
                }
            }
            Language::Go => match self.layout.resolve_go(spec) {
                GoResolution::Dir(dir, manifest) => {
                    self.deps.push(Dependency {
                        consumer: self.file_key(fi),
                        kind: InputKind::Config,
                        key: display(&manifest),
                    });
                    let namespace = display(&dir);
                    if self.packages.contains_key(&(GO, namespace.clone())) {
                        Module::Package {
                            family: GO,
                            namespace,
                            prefix: String::new(),
                        }
                    } else {
                        Module::Missing(spec.to_owned())
                    }
                }
                GoResolution::Missing => Module::Missing(spec.to_owned()),
                GoResolution::External => Module::External(spec.to_owned(), "."),
            },
            Language::Java | Language::CSharp => self.namespace_module(family(file.language), spec),
            Language::C | Language::Cpp => match spec.strip_prefix(NAMESPACE_PREFIX) {
                Some(namespace) => self.namespace_module(C_FAMILY, namespace),
                None => match self.layout.resolve_include(&file.path, spec) {
                    Some(path) => self.module_for_file(&path),
                    None => {
                        let name = spec.trim_start_matches('<').trim_end_matches('>');
                        if spec.starts_with('<') {
                            Module::External(name.to_owned(), "::")
                        } else {
                            Module::Missing(name.to_owned())
                        }
                    }
                },
            },
            _ => Module::Missing(spec.to_owned()),
        }
    }

    /// A dotted (or `::`-separated) name as a namespace, or a type inside
    /// the longest namespace that prefixes it.
    fn namespace_module(&self, fam: u8, spec: &str) -> Module {
        let sep = family_separator(fam);
        if spec.is_empty() {
            return Module::Missing(spec.to_owned());
        }
        let mut namespace = spec;
        loop {
            if self.packages.contains_key(&(fam, namespace.to_owned())) {
                return Module::Package {
                    family: fam,
                    namespace: namespace.to_owned(),
                    prefix: spec.to_owned(),
                };
            }
            match namespace.rsplit_once(sep) {
                Some((head, _)) => namespace = head,
                None => break,
            }
        }
        let top = spec.split(sep).next().unwrap_or_default();
        if self.packages.contains_key(&(fam, top.to_owned())) {
            Module::Missing(spec.to_owned())
        } else {
            Module::External(spec.to_owned(), if fam == C_FAMILY { "::" } else { "." })
        }
    }

    /// Files whose declarations make up a package.
    fn package_files(&self, family: u8, namespace: &str) -> &[usize] {
        self.packages
            .get(&(family, namespace.to_owned()))
            .map_or(&[], Vec::as_slice)
    }

    /// Graph targets of an import of `module`: the file, or every file of a
    /// package.
    fn module_targets(
        &self,
        fi: usize,
        module: &Module,
    ) -> Vec<(Target, Resolution, Confidence, String)> {
        match module {
            Module::Package {
                family, namespace, ..
            } => self
                .package_files(*family, namespace)
                .iter()
                .filter(|&&f| f != fi)
                .map(|&f| {
                    (
                        Target::Node(self.file_key(f)),
                        Resolution::Resolved,
                        Confidence::Exact,
                        format!("package {}", package_label(namespace)),
                    )
                })
                .collect(),
            other => self.module_target(other).into_iter().collect(),
        }
    }

    fn rust_child(&self, fi: usize, name: &str) -> Module {
        let Some((krate, current)) = &self.tables[fi].rust_module else {
            return Module::Missing(name.to_owned());
        };
        let key = std::iter::once(krate.as_str())
            .chain(current.iter().map(String::as_str))
            .chain(std::iter::once(name))
            .collect::<Vec<_>>()
            .join("::");
        match self.rust_modules.get(&key) {
            Some(&file) => Module::File {
                file,
                prefix: String::new(),
            },
            None => Module::Missing(key),
        }
    }

    /// Resolves a Rust path of module segments (`crate::a::b`, `super::x`,
    /// `other_crate::m`) to the deepest module file, keeping the rest as an
    /// item prefix inside it.
    fn rust_path(&self, fi: usize, segments: &[&str]) -> Module {
        let spec = segments.join("::");
        let Some(first) = segments.first() else {
            return Module::Missing(spec);
        };
        let Some((krate, current)) = &self.tables[fi].rust_module else {
            return Module::External(spec, "::");
        };
        let mut base: Vec<String> = Vec::new();
        let mut rest = segments;
        match *first {
            "crate" | "$crate" => {
                base.push(krate.clone());
                rest = &segments[1..];
            }
            "self" | "super" => {
                base.push(krate.clone());
                base.extend(current.iter().cloned());
                rest = &segments[1..];
                if *first == "super" {
                    base.pop();
                }
                while rest.first() == Some(&"super") {
                    if base.len() > 1 {
                        base.pop();
                    }
                    rest = &rest[1..];
                }
            }
            name => {
                let mut local: Vec<String> = vec![krate.clone()];
                local.extend(current.iter().cloned());
                local.push(name.to_owned());
                if self.rust_modules.contains_key(&local.join("::")) {
                    local.pop();
                    base = local;
                } else if self.rust_crates.contains(name) {
                    base.push(name.to_owned());
                    rest = &segments[1..];
                } else if let Some((Binding::Module(module), _)) =
                    self.tables[fi].bindings.get(name)
                {
                    // A path through an imported module: `use x; x::y::z`.
                    let mut module = module.clone();
                    for segment in &segments[1..] {
                        module = match module {
                            Module::File { file, prefix } => {
                                match self.rust_child_of(file, segment) {
                                    Some(child) if prefix.is_empty() => child,
                                    _ => Module::File {
                                        file,
                                        prefix: join_prefix(&prefix, segment, "::"),
                                    },
                                }
                            }
                            Module::External(p, sep) => {
                                Module::External(format!("{p}::{segment}"), sep)
                            }
                            other => other,
                        };
                    }
                    return module;
                } else {
                    return Module::External(spec, "::");
                }
            }
        }
        while let Some(segment) = rest.first() {
            let mut candidate = base.clone();
            candidate.push((*segment).to_owned());
            if self.rust_modules.contains_key(&candidate.join("::")) {
                base = candidate;
                rest = &rest[1..];
            } else {
                break;
            }
        }
        match self.rust_modules.get(&base.join("::")) {
            Some(&file) => Module::File {
                file,
                prefix: rest.join("::"),
            },
            None => Module::Missing(spec),
        }
    }

    fn rust_child_of(&self, file: usize, name: &str) -> Option<Module> {
        let (krate, current) = self.tables[file].rust_module.as_ref()?;
        let key = std::iter::once(krate.as_str())
            .chain(current.iter().map(String::as_str))
            .chain(std::iter::once(name))
            .collect::<Vec<_>>()
            .join("::");
        self.rust_modules.get(&key).map(|&f| Module::File {
            file: f,
            prefix: String::new(),
        })
    }

    fn python_spec(&self, fi: usize, spec: &str) -> Module {
        let table = &self.tables[fi];
        let dots = spec.chars().take_while(|c| *c == '.').count();
        let name = if dots > 0 {
            let Some(module) = &table.python_module else {
                return Module::Missing(spec.to_owned());
            };
            let mut package: Vec<&str> = module.split('.').collect();
            if !table.python_is_package {
                package.pop();
            }
            for _ in 1..dots {
                if package.pop().is_none() {
                    return Module::Missing(spec.to_owned());
                }
            }
            let rest = &spec[dots..];
            if !rest.is_empty() {
                package.push(rest);
            }
            package.join(".")
        } else {
            spec.to_owned()
        };
        match self.python_module(&name) {
            Some(module) => module,
            None if dots > 0 => Module::Missing(spec.to_owned()),
            None => {
                let top = name.split('.').next().unwrap_or_default();
                if self.python_modules.contains_key(top) || self.python_packages.contains(top) {
                    Module::Missing(name)
                } else {
                    Module::External(name, ".")
                }
            }
        }
    }

    fn python_module(&self, name: &str) -> Option<Module> {
        if name.is_empty() {
            return None;
        }
        if let Some(&file) = self.python_modules.get(name) {
            return Some(Module::File {
                file,
                prefix: String::new(),
            });
        }
        self.python_packages
            .contains(name)
            .then(|| Module::Namespace(name.to_owned()))
    }

    /// A submodule named `name` under `module`, if the language has them.
    fn submodule(&self, module: &Module, name: &str) -> Option<Module> {
        match module {
            Module::File { file, prefix } if prefix.is_empty() => {
                let table = &self.tables[*file];
                match self.files[*file].language {
                    Language::Rust => self.rust_child_of(*file, name),
                    Language::Python if table.python_is_package => table
                        .python_module
                        .as_ref()
                        .and_then(|m| self.python_module(&format!("{m}.{name}"))),
                    _ => None,
                }
            }
            Module::Namespace(package) => self.python_module(&format!("{package}.{name}")),
            Module::Package {
                family,
                namespace,
                prefix,
            } if namespace == prefix && has_namespaces(*family) => {
                let child = join_prefix(namespace, name, family_separator(*family));
                self.packages
                    .contains_key(&(*family, child.clone()))
                    .then(|| Module::Package {
                        family: *family,
                        namespace: child.clone(),
                        prefix: child,
                    })
            }
            _ => None,
        }
    }

    fn module_target(&self, module: &Module) -> Option<(Target, Resolution, Confidence, String)> {
        Some(match module {
            Module::File { file, .. } => (
                Target::Node(self.file_key(*file)),
                Resolution::Resolved,
                Confidence::Exact,
                "module path".to_owned(),
            ),
            Module::Opaque(path) => (
                Target::Node(NodeKey::File { path: path.clone() }),
                Resolution::Resolved,
                Confidence::Exact,
                "module path".to_owned(),
            ),
            Module::External(name, _) => (
                Target::External(name.clone()),
                Resolution::External,
                Confidence::High,
                "outside the project".to_owned(),
            ),
            Module::Missing(spec) => (
                Target::Unresolved(spec.clone()),
                Resolution::Unresolved,
                Confidence::Low,
                format!("module not found: {spec}"),
            ),
            Module::Namespace(_) | Module::Package { .. } => return None,
        })
    }

    fn bind_imports(&mut self, fi: usize) {
        let file = &self.files[fi];
        for import in &file.imports {
            let module = self.resolve_module(fi, import);
            let site = Some(Site {
                path: file.path.clone(),
                span: import.span,
            });
            let kind = match import.kind {
                ImportKind::ModuleDecl => EdgeKind::Contains,
                _ if import.reexport => EdgeKind::Exports,
                _ => EdgeKind::Imports,
            };
            self.deps.push(Dependency {
                consumer: self.file_key(fi),
                kind: InputKind::Module,
                key: import.module.clone(),
            });
            let local_export = matches!(&module, Module::File { file, .. } if *file == fi);
            // A named import from a package depends on the file that
            // declares the name, not on the whole package.
            let per_name =
                matches!(module, Module::Package { .. }) && import.kind == ImportKind::Named;
            if !local_export && !per_name {
                for target in self.module_targets(fi, &module) {
                    self.import_edge(fi, kind, target, &site);
                }
            }
            let exported = import.reexport;
            let c_family = family(file.language) == C_FAMILY;
            match import.kind {
                ImportKind::Glob if c_family => {
                    if let Module::File { file: header, .. } = &module {
                        // Declarations in `x.h` are usually defined in a
                        // `x.c` or `x.cpp` next to it.
                        let paired = self.paired_sources(*header);
                        self.tables[fi].globs.push((module, exported));
                        for source in paired {
                            if source != fi {
                                self.tables[fi].globs.push((
                                    Module::File {
                                        file: source,
                                        prefix: String::new(),
                                    },
                                    exported,
                                ));
                            }
                        }
                    } else if matches!(module, Module::Package { .. }) {
                        self.tables[fi].globs.push((module, exported));
                    }
                }
                ImportKind::Glob => self.tables[fi].globs.push((module, exported)),
                ImportKind::ModuleDecl => {
                    self.tables[fi]
                        .bindings
                        .insert(import.module.clone(), (Binding::Module(module), exported));
                }
                ImportKind::Module => {
                    let Some(local) = import.names.first().map(|n| n.local().to_owned()) else {
                        continue;
                    };
                    // `import a.b` binds `a`, not `a.b`.
                    let module = match import.module.strip_prefix(&format!("{local}.")) {
                        Some(_) if file.language == Language::Python => self
                            .python_module(&local)
                            .unwrap_or(Module::Missing(local.clone())),
                        _ => module,
                    };
                    self.tables[fi]
                        .bindings
                        .insert(local, (Binding::Module(module), exported));
                }
                ImportKind::Default => {
                    for name in &import.names {
                        let binding = Binding::Item {
                            module: module.clone(),
                            name: "default".to_owned(),
                        };
                        self.tables[fi]
                            .bindings
                            .insert(name.local().to_owned(), (binding, exported));
                    }
                }
                ImportKind::Named => {
                    for name in &import.names {
                        let binding = if name.name == "*" {
                            Binding::Module(module.clone())
                        } else if let Some(sub) = self.submodule(&module, &name.name) {
                            for target in self.module_targets(fi, &sub) {
                                self.import_edge(fi, kind, target, &site);
                            }
                            Binding::Module(sub)
                        } else {
                            if per_name {
                                for target in self.member_targets(fi, &module, &name.name) {
                                    self.import_edge(fi, kind, target, &site);
                                }
                            }
                            Binding::Item {
                                module: module.clone(),
                                name: name.name.clone(),
                            }
                        };
                        self.tables[fi]
                            .bindings
                            .insert(name.local().to_owned(), (binding, exported));
                    }
                }
            }
        }
    }

    fn import_edge(
        &mut self,
        fi: usize,
        kind: EdgeKind,
        (target, resolution, confidence, evidence): (Target, Resolution, Confidence, String),
        site: &Option<Site>,
    ) {
        if let Target::Node(node) = &target {
            self.deps.push(Dependency {
                consumer: self.file_key(fi),
                kind: InputKind::File,
                key: display(node.path()),
            });
        }
        self.edges.push(ResolvedEdge {
            kind,
            source: self.file_key(fi),
            target,
            resolution,
            confidence,
            evidence,
            candidate_count: 0,
            site: site.clone(),
        });
    }

    /// Targets of a named import from a package: the files that declare the
    /// name.
    fn member_targets(
        &self,
        fi: usize,
        module: &Module,
        name: &str,
    ) -> Vec<(Target, Resolution, Confidence, String)> {
        match self.member(module, name, 0) {
            Found::Decls { hits, .. } => {
                let mut files: Vec<usize> =
                    hits.iter().map(|&(f, _)| f).filter(|&f| f != fi).collect();
                files.sort_unstable();
                files.dedup();
                files
                    .into_iter()
                    .map(|f| {
                        (
                            Target::Node(self.file_key(f)),
                            Resolution::Resolved,
                            Confidence::Exact,
                            "declares the imported name".to_owned(),
                        )
                    })
                    .collect()
            }
            Found::Module(sub) => self.module_targets(fi, &sub),
            Found::External(path, _) => vec![(
                Target::External(path),
                Resolution::External,
                Confidence::High,
                "outside the project".to_owned(),
            )],
            Found::Missing(reason) => {
                let written = match module {
                    Module::Package { family, prefix, .. } => {
                        join_prefix(prefix, name, family_separator(*family))
                    }
                    _ => name.to_owned(),
                };
                vec![(
                    Target::Unresolved(written),
                    Resolution::Unresolved,
                    Confidence::Low,
                    reason,
                )]
            }
        }
    }

    /// Source files next to a header with the same stem.
    fn paired_sources(&self, header: usize) -> Vec<usize> {
        let path = &self.files[header].path;
        let is_header = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e, "h" | "hh" | "hpp" | "hxx" | "h++"));
        if !is_header {
            return Vec::new();
        }
        let beside: Vec<usize> = SOURCE_EXTENSIONS
            .iter()
            .filter_map(|ext| {
                self.by_path
                    .get(path.with_extension(ext).as_path())
                    .copied()
            })
            .collect();
        if !beside.is_empty() {
            return beside;
        }
        // `include/x.h` and `src/x.c`: the only source with that stem.
        let stem = path.file_stem();
        let elsewhere: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                family(f.language) == C_FAMILY
                    && f.path.file_stem() == stem
                    && f.path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| SOURCE_EXTENSIONS.contains(&e))
            })
            .map(|(i, _)| i)
            .collect();
        if elsewhere.len() == 1 {
            elsewhere
        } else {
            Vec::new()
        }
    }

    // ---------------------------------------------------------------------
    // Name lookup
    // ---------------------------------------------------------------------

    fn resolve_binding(&self, binding: &Binding, depth: usize) -> Found {
        match binding {
            Binding::Module(module) => match module {
                Module::External(name, sep) => Found::External(name.clone(), sep),
                Module::Missing(spec) => Found::Missing(format!("module not found: {spec}")),
                other => Found::Module(other.clone()),
            },
            Binding::Item { module, name } => self.member(module, name, depth),
        }
    }

    /// Looks `name` up as a member of `module`, following re-exports.
    fn member(&self, module: &Module, name: &str, depth: usize) -> Found {
        if depth > MAX_DEPTH {
            return Found::Missing("re-export chain too deep".to_owned());
        }
        match module {
            Module::External(path, sep) => Found::External(format!("{path}{sep}{name}"), sep),
            Module::Missing(spec) => Found::Missing(format!("module not found: {spec}")),
            Module::Opaque(path) => {
                Found::Missing(format!("{} has no extracted symbols", display(path)))
            }
            Module::Namespace(_) => match self.submodule(module, name) {
                Some(sub) => Found::Module(sub),
                None => Found::Missing(format!("no module `{name}`")),
            },
            Module::Package {
                family,
                namespace,
                prefix,
            } => {
                if let Some(sub) = self.submodule(module, name) {
                    return Found::Module(sub);
                }
                let qualified = join_prefix(prefix, name, family_separator(*family));
                let mut hits = Vec::new();
                let mut exported = true;
                for &file in self.package_files(*family, namespace) {
                    let Some(ids) = self.tables[file].by_qualified.get(&qualified) else {
                        continue;
                    };
                    let decls = &self.files[file].declarations;
                    for &d in ids {
                        if decls[d as usize].kind == SymbolKind::Module {
                            continue;
                        }
                        exported &= decls[d as usize].exported;
                        hits.push((file, d));
                    }
                }
                let label = package_label(namespace);
                if hits.is_empty() {
                    return Found::Missing(format!("no `{qualified}` in package {label}"));
                }
                Found::Decls {
                    hits,
                    confidence: if exported && depth == 0 {
                        Confidence::High
                    } else {
                        Confidence::Medium
                    },
                    evidence: format!("`{qualified}` in package {label}"),
                }
            }
            Module::File { file, prefix } => {
                let table = &self.tables[*file];
                let path = display(&self.files[*file].path);
                let qualified = join_prefix(prefix, name, table.sep);
                if let Some(ids) = table.by_qualified.get(&qualified) {
                    let decls = &self.files[*file].declarations;
                    let exported = ids.iter().all(|&d| decls[d as usize].exported);
                    let confidence = match (exported, depth) {
                        (true, 0) => Confidence::High,
                        _ => Confidence::Medium,
                    };
                    return Found::Decls {
                        hits: ids.iter().map(|&d| (*file, d)).collect(),
                        confidence,
                        evidence: format!("`{qualified}` in {path}"),
                    };
                }
                if !prefix.is_empty() {
                    return Found::Missing(format!("no `{qualified}` in {path}"));
                }
                let python = self.files[*file].language == Language::Python;
                if let Some((binding, exported)) = table.bindings.get(name)
                    && (*exported || python)
                {
                    let found = self.resolve_binding(binding, depth + 1);
                    if !matches!(found, Found::Missing(_)) {
                        return weaken(found, &format!("re-exported by {path}"));
                    }
                }
                if let Some(sub) = self.submodule(module, name) {
                    return Found::Module(sub);
                }
                let mut hits = Vec::new();
                for (glob, exported) in &table.globs {
                    if !(*exported || python) {
                        continue;
                    }
                    if let Found::Decls { hits: h, .. } = self.member(glob, name, depth + 1) {
                        hits.extend(h);
                    }
                }
                if !hits.is_empty() {
                    hits.sort_unstable();
                    hits.dedup();
                    return Found::Decls {
                        hits,
                        confidence: Confidence::Medium,
                        evidence: format!("glob re-export in {path}"),
                    };
                }
                Found::Missing(format!("no `{name}` in {path}"))
            }
        }
    }

    /// Continues a lookup through the remaining path segments.
    fn walk(&self, mut found: Found, rest: &[String], depth: usize) -> Found {
        for segment in rest {
            found = match found {
                Found::Module(module) => self.member(&module, segment, depth),
                Found::Decls {
                    hits,
                    confidence,
                    evidence,
                } if hits.len() == 1 => {
                    let (file, decl) = hits[0];
                    let table = &self.tables[file];
                    let owner = &self.files[file].declarations[decl as usize].qualified_name;
                    let qualified = join_prefix(owner, segment, table.sep);
                    match table.by_qualified.get(&qualified) {
                        Some(ids) => Found::Decls {
                            hits: ids.iter().map(|&d| (file, d)).collect(),
                            confidence,
                            evidence,
                        },
                        None => Found::Missing(format!("no member `{segment}` on `{owner}`")),
                    }
                }
                Found::Decls { .. } => {
                    return Found::Missing("ambiguous path prefix".to_owned());
                }
                Found::External(path, sep) => Found::External(format!("{path}{sep}{segment}"), sep),
                missing @ Found::Missing(_) => return missing,
            };
        }
        found
    }

    /// Qualified name of the type whose members `self`/`this` refer to.
    fn self_type(&self, fi: usize, enclosing: Option<u32>) -> Option<String> {
        let decls = &self.files[fi].declarations;
        let mut current = enclosing;
        while let Some(di) = current {
            let decl = &decls[di as usize];
            if decl.kind == SymbolKind::Method {
                let sep = self.tables[fi].sep;
                return decl
                    .qualified_name
                    .rsplit_once(sep)
                    .map(|(owner, _)| owner.to_owned());
            }
            current = decl.parent;
        }
        None
    }

    /// Qualified-name prefixes that form lexical scopes around `enclosing`.
    fn lexical_scopes(&self, fi: usize, enclosing: Option<u32>) -> Vec<String> {
        let decls = &self.files[fi].declarations;
        let mut scopes = Vec::new();
        let mut current = enclosing;
        while let Some(di) = current {
            let decl = &decls[di as usize];
            if !is_type_container(decl.kind) {
                scopes.push(decl.qualified_name.clone());
            }
            current = decl.parent;
        }
        scopes.push(String::new());
        scopes
    }

    /// Qualified names of the types around `enclosing`, innermost first:
    /// the owner of a method (also one defined outside its class, such as
    /// `Service::login`), then enclosing classes.
    fn enclosing_types(&self, fi: usize, enclosing: Option<u32>) -> Vec<String> {
        let decls = &self.files[fi].declarations;
        let sep = self.tables[fi].sep;
        let mut owners = Vec::new();
        let mut current = enclosing;
        while let Some(di) = current {
            let decl = &decls[di as usize];
            if is_type_container(decl.kind) {
                owners.push(decl.qualified_name.clone());
            } else if decl.kind == SymbolKind::Method
                && let Some((owner, _)) = decl.qualified_name.rsplit_once(sep)
                && !owners.iter().any(|o| o == owner)
            {
                owners.push(owner.to_owned());
            }
            current = decl.parent;
        }
        owners
    }

    /// A member of `owner` declared in another file of its package or
    /// namespace (Go methods in sibling files, C++ classes defined in a
    /// header, C# partial classes).
    fn owner_member(&self, fi: usize, owner: &str, path: &[String]) -> Option<Found> {
        let file = &self.files[fi];
        let fam = family(file.language);
        let sep = self.tables[fi].sep;
        let namespace = if fam == GO {
            go_package(&file.path)
        } else if has_namespaces(fam) {
            owner.rsplit_once(sep)?.0.to_owned()
        } else {
            return None;
        };
        if !self.packages.contains_key(&(fam, namespace.clone())) {
            return None;
        }
        let module = Module::Package {
            family: fam,
            namespace,
            prefix: owner.to_owned(),
        };
        match self.member(&module, &path.join(sep), 0) {
            Found::Decls { hits, evidence, .. } => Some(Found::Decls {
                hits,
                confidence: Confidence::High,
                evidence: format!("{evidence} (member of `{owner}`)"),
            }),
            _ => None,
        }
    }

    /// Packages whose names a file sees without importing them: its Go
    /// package, or its enclosing namespaces (innermost first) and their
    /// parents.
    fn own_packages(&self, fi: usize, enclosing: Option<u32>) -> Vec<Module> {
        let file = &self.files[fi];
        let fam = family(file.language);
        if fam == GO {
            return vec![Module::Package {
                family: GO,
                namespace: go_package(&file.path),
                prefix: String::new(),
            }];
        }
        if !has_namespaces(fam) {
            return Vec::new();
        }
        let decls = &file.declarations;
        let sep = self.tables[fi].sep;
        let mut out: Vec<Module> = Vec::new();
        let mut current = enclosing;
        while let Some(di) = current {
            let decl = &decls[di as usize];
            if decl.kind == SymbolKind::Module {
                let mut name = decl.qualified_name.as_str();
                loop {
                    let module = Module::Package {
                        family: fam,
                        namespace: name.to_owned(),
                        prefix: name.to_owned(),
                    };
                    if !out.contains(&module) {
                        out.push(module);
                    }
                    match name.rsplit_once(sep) {
                        Some((head, _)) => name = head,
                        None => break,
                    }
                }
            }
            current = decl.parent;
        }
        out
    }

    fn lookup(&self, fi: usize, reference: &Reference) -> Found {
        let file = &self.files[fi];
        let table = &self.tables[fi];
        let sep = table.sep;
        let mut path = reference.path.clone();
        let receiver = reference.receiver.as_deref();
        let self_receiver = matches!(receiver, Some("self" | "this" | "cls"));

        if path.first().is_some_and(|p| p == "Self")
            && let Some(owner) = self.self_type(fi, reference.enclosing)
        {
            path[0] = owner;
        }

        // `self.method()` / `this.method()`: members of the enclosing type.
        if self_receiver {
            if let Some(owner) = self.self_type(fi, reference.enclosing) {
                let qualified = join_prefix(&owner, &path.join(sep), sep);
                if let Some(ids) = table.by_qualified.get(&qualified) {
                    return Found::Decls {
                        hits: ids.iter().map(|&d| (fi, d)).collect(),
                        confidence: Confidence::High,
                        evidence: format!("member of `{owner}`"),
                    };
                }
                if let Some(found) = self.owner_member(fi, &owner, &path) {
                    return found;
                }
            }
            return Found::Missing(format!(
                "no member `{}` on the enclosing type",
                path.join(sep)
            ));
        }

        // Lexical scope in this file (receiver-less names only).
        if receiver.is_none() {
            let written = path.join(sep);
            for scope in self.lexical_scopes(fi, reference.enclosing) {
                let qualified = join_prefix(&scope, &written, sep);
                if let Some(ids) = table.by_qualified.get(&qualified) {
                    let decls = &file.declarations;
                    // A bare name inside a method does not see sibling
                    // methods; that needs `self.`/`this.`.
                    let member_of_type = ids.iter().all(|&d| {
                        decls[d as usize]
                            .parent
                            .is_some_and(|p| is_type_container(decls[p as usize].kind))
                    }) && path.len() == 1;
                    if member_of_type && file.language != Language::Rust {
                        continue;
                    }
                    return Found::Decls {
                        hits: ids.iter().map(|&d| (fi, d)).collect(),
                        confidence: Confidence::Exact,
                        evidence: "declared in this file".to_owned(),
                    };
                }
            }
        }

        let fam = family(file.language);
        // A bare name inside a method also names members of the enclosing
        // types (Java, C#, C++).
        if receiver.is_none() && implicit_this(fam) {
            for owner in self.enclosing_types(fi, reference.enclosing) {
                let qualified = join_prefix(&owner, &path.join(sep), sep);
                if let Some(ids) = table.by_qualified.get(&qualified) {
                    return Found::Decls {
                        hits: ids.iter().map(|&d| (fi, d)).collect(),
                        confidence: Confidence::High,
                        evidence: format!("member of `{owner}`"),
                    };
                }
                if let Some(found) = self.owner_member(fi, &owner, &path) {
                    return found;
                }
            }
        }

        // Rust paths anchored at `crate`, `self`, `super`, or a local
        // module or crate name.
        if file.language == Language::Rust && path.len() >= 2 {
            let first = path[0].as_str();
            let anchored = matches!(first, "crate" | "self" | "super" | "$crate")
                || self.rust_child_of(fi, first).is_some()
                || (self.rust_crates.contains(first) && !table.bindings.contains_key(first));
            if anchored {
                let segments: Vec<&str> =
                    path[..path.len() - 1].iter().map(String::as_str).collect();
                let module = self.rust_path(fi, &segments);
                let found = self.member(&module, &path[path.len() - 1], 0);
                return weaken(found, "module path");
            }
        }

        // Imported names.
        if let Some((binding, _)) = table.bindings.get(&path[0]) {
            let found = self.resolve_binding(binding, 0);
            return self.walk(found, &path[1..], 0);
        }

        // Names written from the top of a namespace: `App.Store.Users`,
        // `util::parse`.
        if has_namespaces(fam)
            && path.len() >= 2
            && self.packages.contains_key(&(fam, path[0].clone()))
        {
            let module = Module::Package {
                family: fam,
                namespace: path[0].clone(),
                prefix: path[0].clone(),
            };
            let found = self.walk(Found::Module(module), &path[1..], 0);
            if !matches!(found, Found::Missing(_)) {
                return found;
            }
        }

        // The rest of the file's own package or namespaces: other files of
        // a Go package, the Java package, enclosing C# and C++ namespaces.
        for module in self.own_packages(fi, reference.enclosing) {
            if let Found::Decls { hits, evidence, .. } =
                self.walk(self.member(&module, &path[0], 0), &path[1..], 0)
            {
                // Visibility does not matter inside the package itself.
                return Found::Decls {
                    hits,
                    confidence: Confidence::High,
                    evidence,
                };
            }
        }

        // Glob imports.
        let mut hits = Vec::new();
        let mut external = None;
        for (glob, _) in &table.globs {
            match self.walk(self.member(glob, &path[0], 1), &path[1..], 1) {
                Found::Decls { hits: h, .. } => hits.extend(h),
                Found::External(name, sep) => external = Some((name, sep)),
                _ => {}
            }
        }
        if !hits.is_empty() {
            hits.sort_unstable();
            hits.dedup();
            return Found::Decls {
                hits,
                confidence: Confidence::Medium,
                evidence: "glob import".to_owned(),
            };
        }

        if is_builtin(file.language, &path[0]) {
            return Found::External(format!("builtin:{}", path.join(sep)), sep);
        }
        if fam == C_FAMILY && path.len() >= 2 && path[0] == "std" {
            return Found::External(path.join("::"), "::");
        }
        if file.language == Language::Rust && path.len() >= 2 {
            return Found::External(path.join("::"), "::");
        }
        if let Some((name, sep)) = external
            && table.globs.len() == 1
        {
            return Found::External(name, sep);
        }
        Found::Missing(format!(
            "no declaration named `{}` in scope",
            path.join(sep)
        ))
    }

    fn resolve_reference(&mut self, fi: usize, reference: &Reference) {
        let file = &self.files[fi];
        let source = self.source_key(fi, reference.enclosing);
        let kind = edge_kind(reference.kind);
        let site = Some(Site {
            path: file.path.clone(),
            span: reference.span,
        });
        let sep = self.tables[fi].sep;
        let written = reference.path.join(sep);
        let edge =
            |target, resolution, confidence, evidence: String, candidate_count| ResolvedEdge {
                kind,
                source: source.clone(),
                target,
                resolution,
                confidence,
                evidence,
                candidate_count,
                site: site.clone(),
            };
        let reason = match self.lookup(fi, reference) {
            Found::Decls {
                hits,
                confidence,
                evidence,
            } => {
                let hits = self.filter_kind(hits, reference.kind);
                let partial = self.partial_type(&hits);
                let (resolution, confidence, evidence) = if hits.len() == 1 {
                    (Resolution::Resolved, confidence, evidence)
                } else if partial {
                    (
                        Resolution::Resolved,
                        confidence,
                        format!("{evidence}; partial type in {} files", hits.len()),
                    )
                } else {
                    (
                        Resolution::Candidates,
                        confidence.min(Confidence::Medium),
                        format!("{evidence}; {} overloads or redefinitions", hits.len()),
                    )
                };
                let count = if hits.len() > 1 && !partial {
                    hits.len()
                } else {
                    0
                };
                for (f, d) in hits {
                    self.name_dependency(
                        &source,
                        Some(f),
                        &self.files[f].declarations[d as usize].name.clone(),
                    );
                    let target = Target::Node(self.symbol_key(f, d));
                    self.edges.push(edge(
                        target,
                        resolution,
                        confidence,
                        evidence.clone(),
                        count_u32(count),
                    ));
                }
                return;
            }
            Found::Module(module) => {
                if let Some((target, resolution, confidence, evidence)) =
                    self.module_target(&module)
                {
                    self.edges
                        .push(edge(target, resolution, confidence, evidence, 0));
                    return;
                }
                format!("`{written}` names a namespace package")
            }
            Found::External(name, _) => {
                self.edges.push(edge(
                    Target::External(name),
                    Resolution::External,
                    Confidence::High,
                    "outside the project".to_owned(),
                    0,
                ));
                return;
            }
            Found::Missing(reason) => reason,
        };

        // Fall back to declarations with the same name anywhere in the
        // project (same language family), e.g. calls on values of unknown
        // type.
        let name = reference.name().to_owned();
        self.name_dependency(&source, None, &name);
        let language = family(file.language);
        let mut candidates: Vec<(usize, u32)> = self
            .by_name
            .get(name.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|&(f, d)| {
                family(self.files[f].language) == language
                    && accepts(reference.kind, self.files[f].declarations[d as usize].kind)
                    && Some((f, d)) != reference.enclosing.map(|e| (fi, e))
            })
            .collect();
        candidates.sort_unstable();
        match candidates.len() {
            0 => self.edges.push(edge(
                Target::Unresolved(written),
                Resolution::Unresolved,
                Confidence::Low,
                reason,
                0,
            )),
            n if n > MAX_CANDIDATES => self.edges.push(edge(
                Target::Unresolved(written),
                Resolution::Unresolved,
                Confidence::Low,
                format!("{reason}; {n} declarations named `{name}`, too ambiguous"),
                0,
            )),
            n => {
                let confidence = if n == 1 {
                    Confidence::Medium
                } else {
                    Confidence::Low
                };
                let evidence = if n == 1 {
                    format!("only declaration named `{name}`")
                } else {
                    format!("{n} declarations named `{name}`")
                };
                for (f, d) in candidates {
                    let target = Target::Node(self.symbol_key(f, d));
                    self.edges.push(edge(
                        target,
                        Resolution::Candidates,
                        confidence,
                        evidence.clone(),
                        count_u32(n),
                    ));
                }
            }
        }
    }

    /// Whether several hits are the parts of one C# partial type: the same
    /// qualified type name declared in different files.
    fn partial_type(&self, hits: &[(usize, u32)]) -> bool {
        let Some(&(first_file, first)) = hits.first() else {
            return false;
        };
        let first = &self.files[first_file].declarations[first as usize];
        hits.len() > 1
            && hits.iter().all(|&(f, d)| {
                let decl = &self.files[f].declarations[d as usize];
                self.files[f].language == Language::CSharp
                    && is_type_container(decl.kind)
                    && decl.kind == first.kind
                    && decl.qualified_name == first.qualified_name
            })
            && {
                let mut files: Vec<usize> = hits.iter().map(|&(f, _)| f).collect();
                files.dedup();
                files.len() == hits.len()
            }
    }

    fn filter_kind(&self, hits: Vec<(usize, u32)>, kind: ReferenceKind) -> Vec<(usize, u32)> {
        let matching: Vec<(usize, u32)> = hits
            .iter()
            .copied()
            .filter(|&(f, d)| accepts(kind, self.files[f].declarations[d as usize].kind))
            .collect();
        if matching.is_empty() { hits } else { matching }
    }

    fn name_dependency(&mut self, consumer: &NodeKey, file: Option<usize>, name: &str) {
        let scope = file.map_or_else(|| "*".to_owned(), |f| display(&self.files[f].path));
        self.deps.push(Dependency {
            consumer: consumer.clone(),
            kind: InputKind::Name,
            key: format!("{scope}#{name}"),
        });
    }
}

fn package_label(namespace: &str) -> &str {
    if namespace.is_empty() { "." } else { namespace }
}

fn join_prefix(prefix: &str, name: &str, sep: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}{sep}{name}")
    }
}

fn count_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Lowers confidence to at most `medium` and records how a result was
/// reached.
fn weaken(found: Found, via: &str) -> Found {
    match found {
        Found::Decls {
            hits,
            confidence,
            evidence,
        } => Found::Decls {
            hits,
            confidence: if via == "module path" {
                confidence
            } else {
                confidence.min(Confidence::Medium)
            },
            evidence: format!("{evidence} ({via})"),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests;
