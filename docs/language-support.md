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
| Rust | P0 | `.rs` | L3 | in progress (L2) | `mod` tree, `use` paths, crate-relative paths; trait method calls are candidates. Macros are not expanded. |
| Python | P0 | `.py`, `.pyi` | L3 | in progress (L2) | Packages, relative imports, `__init__` re-exports; dynamic attributes are unresolved. |
| JavaScript | P0 | `.js`, `.mjs`, `.cjs`, `.jsx` | L3 | in progress (L2) | ESM and CommonJS `require` with literal specifiers; Node resolution. |
| TypeScript | P0 | `.ts`, `.mts`, `.cts`, `.tsx` | L3 | in progress (L2) | `tsconfig` `paths`/`baseUrl`; type-only imports recorded as `REFERENCES`. |
| Go | P1 | `.go` | L3 | planned | Packages via `go.mod`. |
| Java | P1 | `.java` | L2–L3 | planned | Packages and imports. |
| C# | P1 | `.cs` | L2–L3 | planned | Namespaces and `using`. |
| C / C++ | P1 | `.c`, `.h`, `.cc`, `.cpp`, `.hpp`, ... | L2 | planned | `#include` edges; no preprocessor evaluation. |
| Kotlin, Swift, PHP, Ruby, SQL | P2 | — | L2 | roadmap | |

## Known limits of static flow

The following are recorded as candidates or unresolved boundaries, never as
certain edges: dynamic dispatch, reflection, dependency injection, callbacks
registered at runtime, event buses, string-based imports, `eval`, and
generated code that is not present on disk.
