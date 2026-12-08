# Language Support

RepoMap reports analysis depth per language so that results are never more
confident than the analyzer behind them.

## Analysis levels

| Level | Name | What it provides |
|---|---|---|
| L1 | File identification | Language detection, size, hash, LOC |
| L2 | Syntax and symbols | Declarations (functions, classes, types, modules), ranges, imports/exports, syntax errors |
| L3 | Module resolution | Import/use targets resolved to files and modules; statically resolvable calls |
| L4 | Types and references | Type-aware reference resolution (method receivers, overloads) |
| L5 | Precise semantics | Compiler-grade name and type resolution |

Tree-sitter provides L2. L3 requires a per-language resolver. L4 and L5 are not
promised by RepoMap's static analyzers; where they are not reached, edges are
marked `candidates` or `unresolved` with a confidence grade.

## Matrix

Status values: **planned**, **in progress**, **available**. Updated with each
release.

| Language | Priority | Extensions | Target | Status | Notes |
|---|---|---|---|---|---|
| Rust | P0 | `.rs` | L3 | available (L3) | `mod` tree, `use` paths, crate-relative paths; trait method calls are candidates. Macros are not expanded. |
| Python | P0 | `.py`, `.pyi` | L3 | available (L3) | Packages, relative imports, `__init__` re-exports; dynamic attributes are unresolved. |
| JavaScript | P0 | `.js`, `.mjs`, `.cjs`, `.jsx` | L3 | available (L3) | ESM and CommonJS `require` with literal specifiers; Node resolution. |
| TypeScript | P0 | `.ts`, `.mts`, `.cts`, `.tsx` | L3 | available (L3) | `tsconfig` `paths`/`baseUrl`; type-only imports recorded as `REFERENCES`. |
| Go | P1 | `.go` | L3 | available (L3) | Packages are directories; import paths through `go.mod` (several modules allowed). Interface method calls are candidates. |
| Java | P1 | `.java` | L2–L3 | available (L3) | Packages, single-type, on-demand, and static imports; same-package types without imports. Overloads are not told apart. |
| C# | P1 | `.cs` | L2–L3 | available (L3) | Namespaces (block and file-scoped), `using`, `using static`, aliases; partial types. Extension methods are candidates. |
| C / C++ | P1 | `.c`, `.h`, `.cc`, `.cpp`, `.hpp`, ... | L2 | available (L3) | `#include` edges, namespaces, out-of-class member definitions; no preprocessor evaluation (every conditional branch is read). |
| Kotlin, Swift, PHP, Ruby, SQL | P2 | — | L2 | roadmap | |

## Code metrics

Languages at L2 and above get per-function complexity and nesting
(`repomap metrics`); the branch points counted are listed in [cli.md](cli.md#metrics).
Languages at L1 contribute lines and change frequency only. Complexity
depends on the grammar's node kinds, so compare it within a language rather
than across languages.

## Known limits of static flow

The following are recorded as candidates or unresolved boundaries, never as
certain edges: dynamic dispatch, reflection, dependency injection, callbacks
registered at runtime, event buses, string-based imports, `eval`, and
generated code that is not present on disk.

## Resolution

Every import and reference becomes an edge; nothing is dropped. Each edge
carries a resolution state, a confidence grade, and a short evidence string
(for example ``glob re-export in src/lib/util.ts`` or
``module not found: ./nowhere``).

| Confidence | Meaning |
|---|---|
| exact | Determined syntactically: a declaration in the same file, containment, a module path. |
| high | Bound through an explicit import to an exported declaration, or a `self`/`this` member. |
| medium | Bound through a glob import or re-export chain, to a non-exported target, or to the only declaration with that name. |
| low | One of several same-named declarations (at most 10; more is recorded as unresolved). |

Module resolution per language:

- **Rust**: crate names from `Cargo.toml` (`[lib] name` or `[package] name`),
  falling back to the directory above `src/`. Paths anchored at `crate`,
  `self`, `super`, a child module, or a workspace crate are followed to the
  deepest module file; the remainder is an item path inside it (inline
  modules, `Type::method`). Other crates and `std` are external.
- **Python**: source roots are the project root and any `src/` directory.
  Relative imports climb from the importing package. `from pkg import name`
  prefers a submodule `pkg.name` over an attribute. Directories without
  `__init__.py` act as namespace packages. Top-level names that match no
  project module are external.
- **JavaScript / TypeScript**: relative specifiers probe `.ts`, `.tsx`,
  `.d.ts`, `.mts`, `.cts`, `.js`, `.jsx`, `.mjs`, `.cjs`, then `index.*`; a
  `.js` specifier also matches its `.ts` source. `compilerOptions.paths` and
  `baseUrl` from the root `tsconfig.json` (or `jsconfig.json`, comments and
  trailing commas allowed) apply to non-relative specifiers. Everything else
  is an external package (`@scope/name` or `name`; `node:` is stripped).
- **Go**: a package is a directory. Import paths under a module path from a
  `go.mod` map to the matching directory; other paths (the standard library
  and other modules) are external. A package is bound to the last element
  of its path (`/vN` and `.vN` suffixes skipped) or its alias; `.` imports
  are globs and `_` imports bind nothing. Names in other files of the same
  package resolve without imports, and a call on a method's own receiver
  finds methods of that type in any file of the package.
- **Java**: the package declaration is a module that contains the file's
  types, so qualified names read `com.app.auth.AuthService.login`. An import
  names the longest prefix that is a project package, then a type (and
  member, for `import static`) inside it; `import a.b.*` is a glob. Types of
  the same package and members of enclosing classes (an implicit `this`)
  resolve without imports. Packages outside the project are external.
- **C#**: namespaces are modules, as in Java. `using A.B;` and `using static
  A.B.T;` are globs, `using X = A.B.T;` an alias. Names in the enclosing
  namespaces and their parents, and fully qualified names, resolve without
  `using`. The parts of a partial type in several files all count as the
  one type. A base type named like `IName` is recorded as implemented.
- **C / C++**: `#include "x"` is looked up beside the including file, then
  in the project root and every `include` or `inc` directory; `<x>` only in
  those roots, else it is external. An include is a glob over the header and
  over the source file with the same stem (beside it, or the only one in
  the project), where its prototypes are defined. Namespaces span files;
  `ns::name`, `using namespace ns;`, and `using ns::name;` resolve through
  them, and an out-of-class definition such as `Service::login` sees the
  members declared in the class. `std::` names and C library functions are
  external. Headers (`.h`) are parsed with the C++ grammar.

Bare names are looked up in enclosing function scopes, then in the file, then
through imports, the file's own package or namespaces, and glob imports. In
Python, JavaScript, TypeScript, Rust, and Go, sibling methods are only
reached through `self`, `this`, `cls`, `Self::`, or the Go receiver; in Java,
C#, and C++ a bare name inside a method also finds members of the enclosing
type. A call on a value of unknown type falls
back to same-named functions and methods in the same language family, as
candidates.

Each result also records the inputs it depended on (a name in a file, any
file's declaration of a name, a module specifier, a file, or a configuration
file), so incremental analysis re-resolves only what a change can affect.
