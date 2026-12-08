//! Project layout: where modules live for each language.
//!
//! Discovery reads only manifest files that the scanner already accepted
//! (`Cargo.toml`, `tsconfig.json`, `jsconfig.json`, `go.mod`) through a
//! caller-supplied reader, so the resolver itself never touches the file
//! system.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// A Rust crate rooted in a source directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustCrate {
    /// Crate name as used in paths (hyphens become underscores).
    pub name: String,
    /// Directory holding `lib.rs` / `main.rs`, relative to the project root.
    pub src_dir: PathBuf,
}

/// `compilerOptions.baseUrl` and `paths` from a TypeScript or JavaScript
/// project configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TsPaths {
    /// Configuration file that supplied these settings.
    pub config: PathBuf,
    /// Base directory for non-relative specifiers, if configured.
    pub base_url: Option<PathBuf>,
    /// Path mappings in declaration order: pattern and substitutions.
    pub paths: Vec<(String, Vec<String>)>,
}

/// A Go module: its import path from `go.mod` and its directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoModule {
    /// Module path, e.g. `example.com/app`.
    pub path: String,
    /// Directory holding `go.mod`, relative to the project root.
    pub dir: PathBuf,
}

/// Language layout facts for one project.
#[derive(Debug, Clone, Default)]
pub struct Layout {
    /// Rust crates, longest source directory first.
    pub rust_crates: Vec<RustCrate>,
    /// Python source roots, longest first; always includes the project root.
    pub python_roots: Vec<PathBuf>,
    /// TypeScript/JavaScript path configuration.
    pub ts: Option<TsPaths>,
    /// Go modules, longest module path first.
    pub go_modules: Vec<GoModule>,
    /// Directories searched for C and C++ includes after the including
    /// file's own directory: the project root, then every `include` or `inc`
    /// directory, shortest first.
    pub include_roots: Vec<PathBuf>,
    /// Every file in the project, for module probing.
    pub files: HashSet<PathBuf>,
}

/// Extensions probed for extension-less JavaScript/TypeScript specifiers,
/// in resolution order.
const JS_EXTENSIONS: &[&str] = &["ts", "tsx", "d.ts", "mts", "cts", "js", "jsx", "mjs", "cjs"];

impl Layout {
    /// Discovers the layout from the project's file list. `read` returns the
    /// text of a project-relative file, or `None` if it cannot be read.
    pub fn discover<'p>(
        paths: impl IntoIterator<Item = &'p Path>,
        read: impl Fn(&Path) -> Option<String>,
    ) -> Self {
        let files: HashSet<PathBuf> = paths.into_iter().map(Path::to_path_buf).collect();
        let mut layout = Self {
            files,
            ..Self::default()
        };
        layout.rust_crates = discover_rust_crates(&layout.files, &read);
        layout.python_roots = discover_python_roots(&layout.files);
        layout.ts = ["tsconfig.json", "jsconfig.json"]
            .iter()
            .map(Path::new)
            .filter(|p| layout.files.contains(*p))
            .find_map(|p| read(p).and_then(|text| parse_ts_config(p, &text)));
        layout.go_modules = discover_go_modules(&layout.files, &read);
        layout.include_roots = discover_include_roots(&layout.files);
        layout
    }

    /// Manifest files whose content affects resolution.
    pub fn config_inputs(&self) -> Vec<PathBuf> {
        let mut inputs: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n == "Cargo.toml" || n == "go.mod")
            })
            .cloned()
            .collect();
        if let Some(ts) = &self.ts {
            inputs.push(ts.config.clone());
        }
        inputs.sort();
        inputs
    }

    /// Crate and module path of a Rust file, e.g. `("app", ["auth"])` for
    /// `src/auth.rs`. Crate roots have an empty module path.
    pub fn rust_module(&self, path: &Path) -> Option<(String, Vec<String>)> {
        let krate = self
            .rust_crates
            .iter()
            .find(|c| path.starts_with(&c.src_dir))?;
        let rel = path.strip_prefix(&krate.src_dir).ok()?;
        let mut segments: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => s.to_str().map(str::to_owned),
                _ => None,
            })
            .collect();
        let last = segments.pop()?;
        let stem = last.strip_suffix(".rs")?;
        if segments.first().is_some_and(|s| s == "bin") {
            // `src/bin/tool.rs` is the root of a binary crate.
            return (segments.len() == 1).then(|| (stem.replace('-', "_"), Vec::new()));
        }
        if segments.is_empty() && (stem == "lib" || stem == "main") {
            return Some((krate.name.clone(), Vec::new()));
        }
        if stem != "mod" {
            segments.push(stem.to_owned());
        }
        Some((krate.name.clone(), segments))
    }

    /// Dotted module name of a Python file, e.g. `app.service`; packages
    /// map to their `__init__` file.
    pub fn python_module(&self, path: &Path) -> Option<String> {
        let root = self.python_roots.iter().find(|r| path.starts_with(r))?;
        let rel = path.strip_prefix(root).ok()?;
        let mut parts: Vec<&str> = rel.iter().filter_map(|s| s.to_str()).collect();
        let last = parts.pop()?;
        let stem = last
            .strip_suffix(".py")
            .or_else(|| last.strip_suffix(".pyi"))?;
        if stem != "__init__" {
            parts.push(stem);
        }
        if parts.is_empty() || parts.iter().any(|p| p.contains('.') || p.contains('-')) {
            return None;
        }
        Some(parts.join("."))
    }

    /// Resolves a relative or path-mapped JavaScript/TypeScript specifier
    /// from `importer` to a project file.
    pub fn resolve_js(&self, importer: &Path, specifier: &str) -> JsResolution {
        if specifier.starts_with("./") || specifier.starts_with("../") || specifier == "." {
            let dir = importer.parent().unwrap_or_else(|| Path::new(""));
            return match normalize(&dir.join(specifier)).and_then(|base| self.probe_js(&base)) {
                Some(p) => JsResolution::File(p, None),
                None => JsResolution::Missing,
            };
        }
        if specifier.starts_with('/') {
            return JsResolution::Missing;
        }
        if let Some(ts) = &self.ts {
            let base = ts.base_url.clone().unwrap_or_default();
            for (pattern, targets) in &ts.paths {
                let Some(captured) = match_pattern(pattern, specifier) else {
                    continue;
                };
                for target in targets {
                    let candidate = base.join(target.replace('*', captured));
                    if let Some(p) = normalize(&candidate).and_then(|c| self.probe_js(&c)) {
                        return JsResolution::File(p, Some(ts.config.clone()));
                    }
                }
                return JsResolution::Missing;
            }
            if let Some(base_url) = &ts.base_url
                && let Some(p) =
                    normalize(&base_url.join(specifier)).and_then(|c| self.probe_js(&c))
            {
                return JsResolution::File(p, Some(ts.config.clone()));
            }
        }
        JsResolution::Package(package_name(specifier).to_owned())
    }

    fn probe_js(&self, base: &Path) -> Option<PathBuf> {
        let is_source = |p: &Path| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| JS_EXTENSIONS.contains(&e))
        };
        if is_source(base) && self.files.contains(base) {
            return Some(base.to_path_buf());
        }
        let text = base.to_str()?;
        // TypeScript sources import siblings with the emitted `.js` name.
        for (js, ts) in [
            (".js", ".ts"),
            (".js", ".tsx"),
            (".jsx", ".tsx"),
            (".mjs", ".mts"),
            (".cjs", ".cts"),
        ] {
            if let Some(stem) = text.strip_suffix(js) {
                let candidate = PathBuf::from(format!("{stem}{ts}"));
                if self.files.contains(&candidate) {
                    return Some(candidate);
                }
            }
        }
        for ext in JS_EXTENSIONS {
            let candidate = PathBuf::from(format!("{text}.{ext}"));
            if self.files.contains(&candidate) {
                return Some(candidate);
            }
        }
        for ext in JS_EXTENSIONS {
            let candidate = base.join(format!("index.{ext}"));
            if self.files.contains(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

impl Layout {
    /// Resolves a Go import path to a project directory, if it lies inside
    /// one of the project's modules.
    pub fn resolve_go(&self, import: &str) -> GoResolution {
        for module in &self.go_modules {
            let rest = if import == module.path {
                Some("")
            } else {
                import
                    .strip_prefix(module.path.as_str())
                    .and_then(|r| r.strip_prefix('/'))
            };
            if let Some(rest) = rest {
                return match normalize(&module.dir.join(rest)) {
                    Some(dir) => GoResolution::Dir(dir, module_manifest(&module.dir)),
                    None => GoResolution::Missing,
                };
            }
        }
        GoResolution::External
    }

    /// Resolves a C or C++ include to a project file: `"file"` is looked up
    /// next to the including file first, `<file>` only in the include roots.
    pub fn resolve_include(&self, importer: &Path, spec: &str) -> Option<PathBuf> {
        let (name, system) = match spec.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            Some(name) => (name, true),
            None => (spec, false),
        };
        let local = (!system).then(|| importer.parent().unwrap_or_else(|| Path::new("")));
        local
            .into_iter()
            .chain(self.include_roots.iter().map(PathBuf::as_path))
            .filter_map(|dir| normalize(&dir.join(name)))
            .find(|candidate| self.files.contains(candidate))
    }
}

fn module_manifest(dir: &Path) -> PathBuf {
    dir.join("go.mod")
}

/// Outcome of resolving a Go import path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoResolution {
    /// A directory inside a project module, and that module's `go.mod`.
    Dir(PathBuf, PathBuf),
    /// Inside a project module but outside the project tree.
    Missing,
    /// Another module or the standard library.
    External,
}

/// Outcome of resolving a JavaScript/TypeScript module specifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsResolution {
    /// A project file, with the configuration file used if any.
    File(PathBuf, Option<PathBuf>),
    /// A bare package specifier (external dependency or Node built-in).
    Package(String),
    /// A relative or mapped specifier that matches no file.
    Missing,
}

fn discover_rust_crates(
    files: &HashSet<PathBuf>,
    read: &impl Fn(&Path) -> Option<String>,
) -> Vec<RustCrate> {
    let mut crates = BTreeMap::new();
    for manifest in files
        .iter()
        .filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml"))
    {
        let dir = manifest
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf();
        let name = read(manifest)
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|t| {
                let package = t.get("package")?.as_table()?;
                let lib_name = t
                    .get("lib")
                    .and_then(|l| l.get("name"))
                    .and_then(|n| n.as_str());
                lib_name
                    .or_else(|| package.get("name")?.as_str())
                    .map(str::to_owned)
            });
        if let Some(name) = name {
            crates.insert(dir.join("src"), name.replace('-', "_"));
        }
    }
    // Without manifests, any `src/lib.rs` or `src/main.rs` marks a crate.
    for file in files {
        let name = file.file_name().and_then(|n| n.to_str());
        if !matches!(name, Some("lib.rs" | "main.rs")) {
            continue;
        }
        let Some(src) = file.parent() else { continue };
        if src.file_name().is_some_and(|n| n == "src") && !crates.contains_key(src) {
            let name = src
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("crate");
            crates.insert(src.to_path_buf(), name.replace('-', "_"));
        }
    }
    let mut out: Vec<RustCrate> = crates
        .into_iter()
        .map(|(src_dir, name)| RustCrate { name, src_dir })
        .collect();
    out.sort_by_key(|c| std::cmp::Reverse(c.src_dir.components().count()));
    out
}

fn discover_go_modules(
    files: &HashSet<PathBuf>,
    read: &impl Fn(&Path) -> Option<String>,
) -> Vec<GoModule> {
    let mut modules: Vec<GoModule> = files
        .iter()
        .filter(|p| p.file_name().is_some_and(|n| n == "go.mod"))
        .filter_map(|manifest| {
            let text = read(manifest)?;
            let path = text.lines().find_map(|line| {
                let line = line.split("//").next().unwrap_or_default().trim();
                let rest = line.strip_prefix("module")?;
                rest.starts_with(char::is_whitespace)
                    .then(|| rest.trim().trim_matches('"').to_owned())
                    .filter(|p| !p.is_empty())
            })?;
            Some(GoModule {
                path,
                dir: manifest
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .to_path_buf(),
            })
        })
        .collect();
    modules.sort_by(|a, b| {
        b.path
            .len()
            .cmp(&a.path.len())
            .then_with(|| a.path.cmp(&b.path))
    });
    modules
}

fn discover_include_roots(files: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut roots: HashSet<PathBuf> = HashSet::new();
    for file in files {
        let mut prefix = PathBuf::new();
        for component in file.parent().into_iter().flat_map(Path::iter) {
            prefix.push(component);
            if component == "include" || component == "inc" {
                roots.insert(prefix.clone());
            }
        }
    }
    let mut out: Vec<PathBuf> = roots.into_iter().collect();
    out.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });
    out.insert(0, PathBuf::new());
    out
}

fn discover_python_roots(files: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut roots: HashSet<PathBuf> = HashSet::from([PathBuf::new()]);
    for file in files {
        let is_python = file.extension().is_some_and(|e| e == "py" || e == "pyi");
        if !is_python {
            continue;
        }
        // `src/` layouts: the directory above the top-level package is a root.
        let mut prefix = PathBuf::new();
        for component in file.parent().into_iter().flat_map(Path::iter) {
            if component == "src" {
                roots.insert(prefix.join("src"));
                break;
            }
            prefix.push(component);
        }
    }
    let mut out: Vec<PathBuf> = roots.into_iter().collect();
    out.sort_by(|a, b| {
        b.components()
            .count()
            .cmp(&a.components().count())
            .then_with(|| a.cmp(b))
    });
    out
}

fn parse_ts_config(path: &Path, text: &str) -> Option<TsPaths> {
    let value: serde_json::Value = serde_json::from_str(&strip_jsonc(text)).ok()?;
    let options = value.get("compilerOptions");
    let dir = path.parent().unwrap_or_else(|| Path::new(""));
    let base_url = options
        .and_then(|o| o.get("baseUrl"))
        .and_then(|b| b.as_str())
        .and_then(|b| normalize(&dir.join(b)));
    let mut paths = Vec::new();
    if let Some(map) = options
        .and_then(|o| o.get("paths"))
        .and_then(|p| p.as_object())
    {
        for (pattern, targets) in map {
            let targets: Vec<String> = targets
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(str::to_owned))
                .collect();
            paths.push((pattern.clone(), targets));
        }
    }
    // More specific patterns (longer prefix before `*`) win, as in tsc.
    paths.sort_by_key(|(p, _)| std::cmp::Reverse(p.find('*').unwrap_or(p.len())));
    Some(TsPaths {
        config: path.to_path_buf(),
        base_url: base_url.or_else(|| (!paths.is_empty()).then(|| dir.to_path_buf())),
        paths,
    })
}

/// Removes `//` and `/* */` comments and trailing commas from JSONC.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = '\0';
                for n in chars.by_ref() {
                    if prev == '*' && n == '/' {
                        break;
                    }
                    prev = n;
                }
            }
            (',', _) => {
                let rest: String = chars.clone().take_while(|n| n.is_whitespace()).collect();
                let next = chars.clone().nth(rest.chars().count());
                if !matches!(next, Some('}' | ']')) {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn match_pattern<'s>(pattern: &str, specifier: &'s str) -> Option<&'s str> {
    match pattern.split_once('*') {
        Some((prefix, suffix)) => specifier
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix)),
        None => (pattern == specifier).then_some(""),
    }
}

fn package_name(specifier: &str) -> &str {
    let specifier = specifier.strip_prefix("node:").unwrap_or(specifier);
    let mut parts = specifier.splitn(3, '/');
    match (parts.next(), parts.next()) {
        (Some(scope), Some(name)) if scope.starts_with('@') => {
            &specifier[..scope.len() + 1 + name.len()]
        }
        (Some(name), _) => name,
        _ => specifier,
    }
}

/// Lexically normalises a project-relative path; `None` if it escapes the
/// project root.
pub(crate) fn normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(c) => out.push(c),
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(files: &[&str], manifests: &[(&str, &str)]) -> Layout {
        let manifests: Vec<(PathBuf, String)> = manifests
            .iter()
            .map(|(p, t)| (PathBuf::from(p), (*t).to_owned()))
            .collect();
        Layout::discover(files.iter().map(Path::new), |p| {
            manifests
                .iter()
                .find(|(m, _)| m == p)
                .map(|(_, t)| t.clone())
        })
    }

    #[test]
    fn rust_modules_follow_the_crate_layout() {
        let l = layout(
            &[
                "Cargo.toml",
                "src/lib.rs",
                "src/auth.rs",
                "src/store/mod.rs",
                "src/store/cache.rs",
                "src/bin/tool.rs",
            ],
            &[("Cargo.toml", "[package]\nname = \"my-app\"\n")],
        );
        let m = |p: &str| l.rust_module(Path::new(p));
        assert_eq!(m("src/lib.rs"), Some(("my_app".into(), vec![])));
        assert_eq!(
            m("src/auth.rs"),
            Some(("my_app".into(), vec!["auth".into()]))
        );
        assert_eq!(
            m("src/store/mod.rs"),
            Some(("my_app".into(), vec!["store".into()]))
        );
        assert_eq!(
            m("src/store/cache.rs"),
            Some(("my_app".into(), vec!["store".into(), "cache".into()]))
        );
        assert_eq!(m("src/bin/tool.rs"), Some(("tool".into(), vec![])));
        assert_eq!(m("build.rs"), None);
    }

    #[test]
    fn crates_without_manifests_use_the_directory_name() {
        let l = layout(&["tools/gen/src/main.rs"], &[]);
        assert_eq!(
            l.rust_module(Path::new("tools/gen/src/main.rs")),
            Some(("gen".into(), vec![]))
        );
    }

    #[test]
    fn python_modules_and_src_roots() {
        let l = layout(
            &[
                "app/__init__.py",
                "app/service.py",
                "src/pkg/core.py",
                "scripts/run-it.py",
            ],
            &[],
        );
        let m = |p: &str| l.python_module(Path::new(p));
        assert_eq!(m("app/__init__.py").as_deref(), Some("app"));
        assert_eq!(m("app/service.py").as_deref(), Some("app.service"));
        assert_eq!(m("src/pkg/core.py").as_deref(), Some("pkg.core"));
        assert_eq!(m("scripts/run-it.py"), None);
    }

    #[test]
    fn js_relative_specifiers_probe_extensions_and_index_files() {
        let l = layout(
            &["web/a.ts", "web/util.ts", "web/lib/index.tsx", "web/old.js"],
            &[],
        );
        let r = |s: &str| l.resolve_js(Path::new("web/a.ts"), s);
        assert_eq!(r("./util"), JsResolution::File("web/util.ts".into(), None));
        assert_eq!(
            r("./util.js"),
            JsResolution::File("web/util.ts".into(), None)
        );
        assert_eq!(
            r("./lib"),
            JsResolution::File("web/lib/index.tsx".into(), None)
        );
        assert_eq!(r("./old.js"), JsResolution::File("web/old.js".into(), None));
        assert_eq!(r("./missing"), JsResolution::Missing);
        assert_eq!(r("../../outside"), JsResolution::Missing);
        assert_eq!(r("react"), JsResolution::Package("react".into()));
        assert_eq!(
            r("@scope/pkg/sub"),
            JsResolution::Package("@scope/pkg".into())
        );
        assert_eq!(r("node:fs"), JsResolution::Package("fs".into()));
    }

    #[test]
    fn tsconfig_paths_and_base_url() {
        let config = r#"{
            // comment
            "compilerOptions": {
                "baseUrl": "./src", /* inline */
                "paths": { "@app/*": ["app/*"], "@core": ["core/index.ts"], },
            },
        }"#;
        let l = layout(
            &[
                "tsconfig.json",
                "src/app/user.ts",
                "src/core/index.ts",
                "src/shared/log.ts",
            ],
            &[("tsconfig.json", config)],
        );
        let cfg = Some(PathBuf::from("tsconfig.json"));
        let r = |s: &str| l.resolve_js(Path::new("src/app/user.ts"), s);
        assert_eq!(
            r("@app/user"),
            JsResolution::File("src/app/user.ts".into(), cfg.clone())
        );
        assert_eq!(
            r("@core"),
            JsResolution::File("src/core/index.ts".into(), cfg.clone())
        );
        assert_eq!(
            r("shared/log"),
            JsResolution::File("src/shared/log.ts".into(), cfg)
        );
        assert_eq!(r("@app/none"), JsResolution::Missing);
        assert_eq!(l.config_inputs(), vec![PathBuf::from("tsconfig.json")]);
    }

    #[test]
    fn go_imports_resolve_inside_project_modules() {
        let l = layout(
            &[
                "go.mod",
                "auth/auth.go",
                "tools/go.mod",
                "tools/gen/main.go",
            ],
            &[
                (
                    "go.mod",
                    "// app\nmodule example.com/app // root\n\ngo 1.22\n",
                ),
                ("tools/go.mod", "module \"example.com/app/tools\"\n"),
            ],
        );
        assert_eq!(
            l.resolve_go("example.com/app/auth"),
            GoResolution::Dir(PathBuf::from("auth"), PathBuf::from("go.mod"))
        );
        assert_eq!(
            l.resolve_go("example.com/app/tools/gen"),
            GoResolution::Dir(PathBuf::from("tools/gen"), PathBuf::from("tools/go.mod"))
        );
        assert_eq!(l.resolve_go("fmt"), GoResolution::External);
        assert_eq!(
            l.resolve_go("example.com/application"),
            GoResolution::External
        );
        assert!(l.config_inputs().contains(&PathBuf::from("tools/go.mod")));
    }

    #[test]
    fn includes_search_the_including_directory_then_include_roots() {
        let l = layout(
            &[
                "src/main.c",
                "src/util.h",
                "include/app/store.h",
                "lib/include/lib.h",
                "util.h",
            ],
            &[],
        );
        let main = Path::new("src/main.c");
        assert_eq!(
            l.resolve_include(main, "util.h"),
            Some(PathBuf::from("src/util.h"))
        );
        assert_eq!(
            l.resolve_include(main, "<util.h>"),
            Some(PathBuf::from("util.h"))
        );
        assert_eq!(
            l.resolve_include(main, "app/store.h"),
            Some(PathBuf::from("include/app/store.h"))
        );
        assert_eq!(
            l.resolve_include(main, "<lib.h>"),
            Some(PathBuf::from("lib/include/lib.h"))
        );
        assert_eq!(l.resolve_include(main, "<stdio.h>"), None);
        assert_eq!(l.resolve_include(main, "../../etc/passwd"), None);
    }

    #[test]
    fn jsonc_strings_keep_comment_markers() {
        assert_eq!(
            strip_jsonc(r#"{"a": "//x", "b": "/*y*/",}"#),
            r#"{"a": "//x", "b": "/*y*/"}"#
        );
    }
}
