//! Synthetic repositories for benchmarks and stress tests.
//!
//! [`Synthetic::generate`] writes a deterministic polyglot project (Python,
//! TypeScript, Rust, and Go) whose modules import and call each other the
//! way real code does: functions with loops and branches, a class per
//! module, cross-module calls, and package layouts each resolver
//! understands. The same seed always produces the same bytes, so measured
//! runs are repeatable and published numbers can be reproduced.
//!
//! [`Synthetic::random_edit`] then mutates the project like a developer
//! would (body edits, new and removed calls, renames, new and deleted
//! files), keeping every file's modification time strictly increasing so
//! that change detection never depends on the file system's clock
//! resolution.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What to generate.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    /// Number of source files.
    pub files: usize,
    /// Seed for every random choice.
    pub seed: u64,
}

/// Source languages the generator writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lang {
    /// Python packages with `__init__.py`.
    Python,
    /// TypeScript modules with relative imports.
    TypeScript,
    /// One Rust crate with a flat module tree.
    Rust,
    /// One Go module with several packages.
    Go,
}

impl Lang {
    const ALL: [Self; 4] = [Self::Python, Self::TypeScript, Self::Rust, Self::Go];

    /// Lower-case name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::Rust => "rust",
            Self::Go => "go",
        }
    }
}

/// The kind of a [`Synthetic::random_edit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    /// A statement added to a function body.
    Body,
    /// A new call to a function in another module.
    AddCall,
    /// A call removed.
    RemoveCall,
    /// A function renamed; its callers are left stale.
    Rename,
    /// A new module.
    AddFile,
    /// A module deleted; its importers are left stale.
    DeleteFile,
}

/// One applied edit.
#[derive(Debug, Clone)]
pub struct Edit {
    /// What changed.
    pub kind: EditKind,
    /// Project-relative paths written or removed.
    pub paths: Vec<String>,
}

/// Small deterministic generator (PCG-style LCG); good enough for test data
/// and free of dependencies.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    /// Seeds a generator.
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    /// A value in `0..n`; `n` must be non-zero.
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }
}

#[derive(Debug, Clone)]
struct Function {
    name: String,
    /// `(module id, function name)` as written when the call was added.
    calls: Vec<(usize, String)>,
    revision: u32,
}

#[derive(Debug, Clone)]
struct Module {
    id: usize,
    lang: Lang,
    functions: Vec<Function>,
}

/// A generated project on disk.
#[derive(Debug)]
pub struct Synthetic {
    root: PathBuf,
    rng: Rng,
    clock: SystemTime,
    modules: BTreeMap<usize, Module>,
    lines: BTreeMap<String, usize>,
    next_id: usize,
    renames: usize,
}

/// Python and TypeScript files per directory; Go files per package.
const GROUP: usize = 16;

impl Synthetic {
    /// Writes a new project into `root`, which should be empty.
    pub fn generate(root: impl Into<PathBuf>, spec: &Spec) -> io::Result<Self> {
        let mut project = Self {
            root: root.into(),
            rng: Rng::new(spec.seed),
            clock: SystemTime::now() - Duration::from_secs(3 * 24 * 3600),
            modules: BTreeMap::new(),
            lines: BTreeMap::new(),
            next_id: 0,
            renames: 0,
        };
        project.write(
            "rs/Cargo.toml",
            "[package]\nname = \"synth\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )?;
        project.write("go/go.mod", "module example.com/synth\n\ngo 1.22\n")?;
        project.write(
            "README.md",
            "# Synthetic project\n\nGenerated for RepoMap benchmarks.\n",
        )?;
        for _ in 0..spec.files {
            project.add_module()?;
        }
        project.write_rust_root()?;
        Ok(project)
    }

    /// Project root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Source files currently in the project.
    pub fn source_files(&self) -> usize {
        self.modules.len()
    }

    /// Lines in all written files.
    pub fn lines(&self) -> usize {
        self.lines.values().sum()
    }

    /// Source files per language.
    pub fn languages(&self) -> BTreeMap<&'static str, usize> {
        let mut out = BTreeMap::new();
        for lang in Lang::ALL {
            let count = self.modules.values().filter(|m| m.lang == lang).count();
            out.insert(lang.name(), count);
        }
        out
    }

    /// Names worth searching for: functions and classes that exist, plus
    /// partial names.
    pub fn search_terms(&mut self, count: usize) -> Vec<String> {
        let ids: Vec<usize> = self.modules.keys().copied().collect();
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let module = &self.modules[&ids[self.rng.below(ids.len())]];
            let term = match i % 3 {
                0 => module.functions[0].name.clone(),
                1 => format!("Service{}", module.id),
                _ => format!("f{}", module.id),
            };
            out.push(term);
        }
        out
    }

    /// Adds a statement to one function body and returns the file written.
    pub fn edit_body(&mut self) -> io::Result<String> {
        let id = self.pick_module();
        let module = self.modules.get_mut(&id).expect("picked module exists");
        let index = self.rng.below(module.functions.len());
        module.functions[index].revision += 1;
        self.write_module(id)
    }

    /// Applies one random edit.
    pub fn random_edit(&mut self) -> io::Result<Edit> {
        let roll = self.rng.below(20);
        let kind = match roll {
            0..=7 => EditKind::Body,
            8..=10 => EditKind::AddCall,
            11..=12 => EditKind::RemoveCall,
            13..=14 => EditKind::Rename,
            15..=17 => EditKind::AddFile,
            _ if self.modules.len() > 8 => EditKind::DeleteFile,
            _ => EditKind::Body,
        };
        let paths = match kind {
            EditKind::Body => vec![self.edit_body()?],
            EditKind::AddCall => {
                let id = self.pick_module();
                let lang = self.modules[&id].lang;
                let target = self.pick_module_of(lang, usize::MAX);
                if let Some(target) = target.filter(|t| *t != id) {
                    let callee = {
                        let functions = &self.modules[&target].functions;
                        functions[self.rng.below(functions.len())].name.clone()
                    };
                    let index = self.rng.below(self.modules[&id].functions.len());
                    let module = self.modules.get_mut(&id).expect("picked module exists");
                    module.functions[index].calls.push((target, callee));
                }
                vec![self.write_module(id)?]
            }
            EditKind::RemoveCall => {
                let id = self.pick_module();
                let index = self.rng.below(self.modules[&id].functions.len());
                let module = self.modules.get_mut(&id).expect("picked module exists");
                module.functions[index].calls.pop();
                vec![self.write_module(id)?]
            }
            EditKind::Rename => {
                let id = self.pick_module();
                self.renames += 1;
                let renames = self.renames;
                let index = self.rng.below(self.modules[&id].functions.len());
                let module = self.modules.get_mut(&id).expect("picked module exists");
                let function = &mut module.functions[index];
                function.name = format!("{}_r{renames}", function.name);
                vec![self.write_module(id)?]
            }
            EditKind::AddFile => {
                let mut paths = self.add_module()?;
                if self.modules[&(self.next_id - 1)].lang == Lang::Rust {
                    paths.push(self.write_rust_root()?);
                }
                paths
            }
            EditKind::DeleteFile => {
                let id = self.pick_module();
                let module = self.modules.remove(&id).expect("picked module exists");
                let path = module_path(id, module.lang);
                fs::remove_file(self.root.join(&path))?;
                self.lines.remove(&path);
                let mut paths = vec![path];
                if module.lang == Lang::Rust {
                    paths.push(self.write_rust_root()?);
                }
                paths
            }
        };
        Ok(Edit { kind, paths })
    }

    fn pick_module(&mut self) -> usize {
        let index = self.rng.below(self.modules.len());
        *self.modules.keys().nth(index).expect("index is in range")
    }

    /// A random live module of `lang` with an id below `limit`.
    fn pick_module_of(&mut self, lang: Lang, limit: usize) -> Option<usize> {
        let candidates: Vec<usize> = self
            .modules
            .values()
            .filter(|m| m.lang == lang && m.id < limit)
            .map(|m| m.id)
            .collect();
        (!candidates.is_empty()).then(|| candidates[self.rng.below(candidates.len())])
    }

    /// Writes a new module; returns the paths written.
    fn add_module(&mut self) -> io::Result<Vec<String>> {
        let id = self.next_id;
        self.next_id += 1;
        let lang = Lang::ALL[id % Lang::ALL.len()];
        let count = 4 + self.rng.below(5);
        let mut deps = Vec::new();
        for _ in 0..1 + self.rng.below(3) {
            if let Some(dep) = self.pick_module_of(lang, id)
                && !deps.contains(&dep)
            {
                deps.push(dep);
            }
        }
        let mut functions = Vec::with_capacity(count);
        for k in 0..count {
            let name = match lang {
                Lang::Go => format!("F{id}_{k}"),
                _ => format!("f{id}_{k}"),
            };
            let mut calls = Vec::new();
            if !deps.is_empty() {
                for _ in 0..1 + self.rng.below(2) {
                    let dep = deps[self.rng.below(deps.len())];
                    let callees = &self.modules[&dep].functions;
                    let callee = callees[self.rng.below(callees.len())].name.clone();
                    calls.push((dep, callee));
                }
            }
            functions.push(Function {
                name,
                calls,
                revision: 0,
            });
        }
        self.modules.insert(
            id,
            Module {
                id,
                lang,
                functions,
            },
        );
        let mut paths = Vec::new();
        if lang == Lang::Python {
            let init = format!("py/pkg{}/__init__.py", id / GROUP);
            if !self.lines.contains_key(&init) {
                self.write(&init, "")?;
                paths.push(init);
            }
        }
        paths.push(self.write_module(id)?);
        Ok(paths)
    }

    fn write_module(&mut self, id: usize) -> io::Result<String> {
        let module = &self.modules[&id];
        let text = render(module);
        let path = module_path(id, module.lang);
        self.write(&path, &text)?;
        Ok(path)
    }

    fn write_rust_root(&mut self) -> io::Result<String> {
        let mut text = String::from("//! Synthetic crate root.\n\n");
        for module in self.modules.values().filter(|m| m.lang == Lang::Rust) {
            let _ = writeln!(text, "pub mod m{};", module.id);
        }
        let path = "rs/src/lib.rs".to_owned();
        self.write(&path, &text)?;
        Ok(path)
    }

    fn write(&mut self, rel: &str, text: &str) -> io::Result<()> {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, text)?;
        self.clock += Duration::from_secs(1);
        fs::File::options()
            .write(true)
            .open(&path)?
            .set_modified(self.clock)?;
        self.lines.insert(rel.to_owned(), text.lines().count());
        Ok(())
    }
}

fn module_path(id: usize, lang: Lang) -> String {
    let group = id / GROUP;
    match lang {
        Lang::Python => format!("py/pkg{group}/m{id}.py"),
        Lang::TypeScript => format!("web/src/g{group}/m{id}.ts"),
        Lang::Rust => format!("rs/src/m{id}.rs"),
        Lang::Go => format!("go/internal/p{group}/m{id}.go"),
    }
}

/// Distinct `(module, function)` pairs a module calls, in first-use order.
fn imports(module: &Module) -> Vec<(usize, &str)> {
    let mut out: Vec<(usize, &str)> = Vec::new();
    for function in &module.functions {
        for (dep, name) in &function.calls {
            if !out.iter().any(|(d, n)| d == dep && n == name) {
                out.push((*dep, name));
            }
        }
    }
    out
}

fn render(module: &Module) -> String {
    match module.lang {
        Lang::Python => render_python(module),
        Lang::TypeScript => render_typescript(module),
        Lang::Rust => render_rust(module),
        Lang::Go => render_go(module),
    }
}

fn render_python(m: &Module) -> String {
    let mut out = format!("\"\"\"Synthetic module {}.\"\"\"\n\n", m.id);
    for (dep, name) in imports(m) {
        let _ = writeln!(out, "from pkg{}.m{dep} import {name}", dep / GROUP);
    }
    for f in &m.functions {
        let _ = write!(
            out,
            "\n\ndef {}(x):\n    total = 0\n    for i in range(x):\n        if i % 3 == 0:\n",
            f.name
        );
        if f.calls.is_empty() {
            out.push_str("            total += i\n");
        }
        for (_, callee) in &f.calls {
            let _ = writeln!(out, "            total += {callee}(i)");
        }
        out.push_str("        else:\n            total -= i\n");
        for r in 0..f.revision {
            let _ = writeln!(out, "    total += {r}");
        }
        out.push_str("    return total\n");
    }
    let first = &m.functions[0].name;
    let _ = write!(
        out,
        "\n\nclass Service{id}:\n    def run(self, x):\n        return self.step(x)\n\n    def step(self, x):\n        if x > 10:\n            return {first}(x)\n        return x\n",
        id = m.id
    );
    out
}

fn render_typescript(m: &Module) -> String {
    let mut out = format!("// Synthetic module {}.\n\n", m.id);
    for (dep, name) in imports(m) {
        let _ = writeln!(
            out,
            "import {{ {name} }} from \"../g{}/m{dep}\";",
            dep / GROUP
        );
    }
    for f in &m.functions {
        let _ = write!(
            out,
            "\nexport function {}(x: number): number {{\n  let total = 0;\n  for (let i = 0; i < x; i++) {{\n    if (i % 3 === 0) {{\n",
            f.name
        );
        if f.calls.is_empty() {
            out.push_str("      total += i;\n");
        }
        for (_, callee) in &f.calls {
            let _ = writeln!(out, "      total += {callee}(i);");
        }
        out.push_str("    } else {\n      total -= i;\n    }\n  }\n");
        for r in 0..f.revision {
            let _ = writeln!(out, "  total += {r};");
        }
        out.push_str("  return total;\n}\n");
    }
    let first = &m.functions[0].name;
    let _ = write!(
        out,
        "\nexport class Service{id} {{\n  run(x: number): number {{\n    return this.step(x);\n  }}\n\n  step(x: number): number {{\n    return x > 10 ? {first}(x) : x;\n  }}\n}}\n",
        id = m.id
    );
    out
}

fn render_rust(m: &Module) -> String {
    let mut out = format!("//! Synthetic module {}.\n\n", m.id);
    for (dep, name) in imports(m) {
        let _ = writeln!(out, "use crate::m{dep}::{name};");
    }
    for f in &m.functions {
        let _ = write!(
            out,
            "\npub fn {}(x: u64) -> u64 {{\n    let mut total = 0;\n    for i in 0..x {{\n        if i % 3 == 0 {{\n",
            f.name
        );
        if f.calls.is_empty() {
            out.push_str("            total += i;\n");
        }
        for (_, callee) in &f.calls {
            let _ = writeln!(out, "            total += {callee}(i);");
        }
        out.push_str("        } else {\n            total ^= i;\n        }\n    }\n");
        for r in 0..f.revision {
            let _ = writeln!(out, "    total += {r};");
        }
        out.push_str("    total\n}\n");
    }
    let first = &m.functions[0].name;
    let _ = write!(
        out,
        "\npub struct Service{id};\n\nimpl Service{id} {{\n    pub fn run(&self, x: u64) -> u64 {{\n        self.step(x)\n    }}\n\n    fn step(&self, x: u64) -> u64 {{\n        if x > 10 {{ {first}(x) }} else {{ x }}\n    }}\n}}\n",
        id = m.id
    );
    out
}

fn render_go(m: &Module) -> String {
    let group = m.id / GROUP;
    let mut out = format!("// Synthetic module {}.\npackage p{group}\n", m.id);
    let mut packages: Vec<usize> = imports(m)
        .iter()
        .map(|(dep, _)| dep / GROUP)
        .filter(|g| *g != group)
        .collect();
    packages.sort_unstable();
    packages.dedup();
    if !packages.is_empty() {
        out.push_str("\nimport (\n");
        for g in &packages {
            let _ = writeln!(out, "\t\"example.com/synth/internal/p{g}\"");
        }
        out.push_str(")\n");
    }
    for f in &m.functions {
        let _ = write!(
            out,
            "\nfunc {}(x int) int {{\n\ttotal := 0\n\tfor i := 0; i < x; i++ {{\n\t\tif i%3 == 0 {{\n",
            f.name
        );
        if f.calls.is_empty() {
            out.push_str("\t\t\ttotal += i\n");
        }
        for (dep, callee) in &f.calls {
            if dep / GROUP == group {
                let _ = writeln!(out, "\t\t\ttotal += {callee}(i)");
            } else {
                let _ = writeln!(out, "\t\t\ttotal += p{}.{callee}(i)", dep / GROUP);
            }
        }
        out.push_str("\t\t} else {\n\t\t\ttotal -= i\n\t\t}\n\t}\n");
        for r in 0..f.revision {
            let _ = writeln!(out, "\ttotal += {r}");
        }
        out.push_str("\treturn total\n}\n");
    }
    let first = &m.functions[0].name;
    let _ = write!(
        out,
        "\ntype Service{id} struct{{}}\n\nfunc (s *Service{id}) Run(x int) int {{\n\treturn s.step(x)\n}}\n\nfunc (s *Service{id}) step(x int) int {{\n\tif x > 10 {{\n\t\treturn {first}(x)\n\t}}\n\treturn x\n}}\n",
        id = m.id
    );
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                    out.insert(rel.replace('\\', "/"), fs::read(&path).unwrap());
                }
            }
        }
        out
    }

    #[test]
    fn same_seed_same_bytes() {
        let spec = Spec { files: 40, seed: 7 };
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let x = Synthetic::generate(a.path(), &spec).unwrap();
        let y = Synthetic::generate(b.path(), &spec).unwrap();
        assert_eq!(snapshot(a.path()), snapshot(b.path()));
        assert_eq!(x.source_files(), 40);
        assert_eq!(x.lines(), y.lines());
        assert_eq!(x.languages()["go"], 10);
    }

    #[test]
    fn edits_keep_bookkeeping_in_step() {
        let dir = tempfile::tempdir().unwrap();
        let mut project = Synthetic::generate(dir.path(), &Spec { files: 12, seed: 3 }).unwrap();
        for _ in 0..60 {
            let edit = project.random_edit().unwrap();
            for path in &edit.paths {
                let exists = dir.path().join(path).exists();
                assert_eq!(
                    exists,
                    edit.kind != EditKind::DeleteFile || path.ends_with("lib.rs")
                );
            }
        }
        let on_disk = snapshot(dir.path())
            .keys()
            .filter(|p| !p.ends_with("Cargo.toml") && !p.ends_with("go.mod"))
            .filter(|p| !p.ends_with("README.md") && !p.ends_with("lib.rs"))
            .filter(|p| !p.ends_with("__init__.py"))
            .count();
        assert_eq!(on_disk, project.source_files());
    }
}
