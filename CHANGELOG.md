# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
Before 1.0, minor versions may contain breaking changes; they are called out
explicitly.

## [Unreleased]

## [1.0.0] - 2026-12-09

First stable release. RepoMap indexes a local repository into a temporal,
versioned graph of files, modules, and symbols, and answers structure,
dependency, flow, impact, history, and health questions from the command
line (`repomap`) or a native desktop app (`repomap-desktop`). Analysis is
local and offline; source code is never uploaded or modified.

Highlights:

- Nine languages at module-level resolution (L3): Python, JavaScript,
  TypeScript, Rust, Go, Java, C#, C, and C++.
- Snapshots per Git commit, working tree, or local state, with incremental
  updates that equal a full analysis, symbol lineage across renames and
  moves, and diffs between any two revisions.
- Impact analysis with evidence paths, static call flow, cycles, code health
  metrics with Git hotspots, AI context bundles with secret redaction, and
  exports to Markdown, JSON, Mermaid, CSV, DOT, GraphML, SVG, and PNG.
- Release archives for Linux, macOS, and Windows (x64 and ARM64) with
  SHA-256 checksums.

### Known limitations

- Single-file updates take time proportional to the whole project: about
  15 s on a 10,000-file synthetic project against a 1 s target. Search,
  cancellation, and memory are within their targets. See
  [docs/benchmarks.md](docs/benchmarks.md).
- The graph view's layered layout becomes hard to read on dense graphs
  (hundreds of edges between a few dozen nodes); filter by relationship
  kind, limit the hops, or drill down from packages instead.
- Calls through variables whose type is not declared are reported as
  candidates, not resolved edges.
- Release binaries are not code-signed; see
  [docs/platforms.md](docs/platforms.md#installing-a-release) for first-run
  steps on macOS and Windows.

### Added

- Project documentation: README, security policy, contributing guide, code of
  conduct, architecture, temporal data model, CLI contract, language support,
  requirements summary, roadmap, and architecture decision records.
- Cargo workspace with seven crates (`core`, `analysis`, `storage`,
  `history`, `engine`, `cli`, `desktop`), pinned toolchain, shared lint
  policy, and an example configuration file.
- `repomap --version` and a minimal `repomap-desktop` window that verifies
  the native GUI toolchain.
- Continuous integration on Linux, macOS, and Windows (format, clippy,
  docs, build, test, CLI smoke test), a weekly security audit, and a
  `cargo-deny` policy that bans networking and TLS crates.
- Dependabot configuration, CODEOWNERS, and issue and pull request
  templates.
- Core domain model (entities, edges, resolution and confidence, snapshots,
  lineage relations, spans), language detection, diagnostics, budgets with
  cancellation and truncation markers, layered and validated configuration,
  and per-OS data directories.
- Repository scanner: parallel streaming walk honouring .gitignore and
  .repomapignore, configurable excludes, always-on secret patterns, binary and
  size limits, safe symlink handling (no escape, loop detection), permission
  diagnostics, BLAKE3 hashing, and BOM/CRLF/non-UTF-8 aware source decoding.
- SQLite temporal index schema v1 with forward-only migrations, WAL, a project
  registry, a per-project writer lock, lossless path storage, and safe cache
  removal.
- CLI commands scan, info, doctor, and cache clear with text and versioned
  JSON output, stdout/stderr separation, stable exit codes, Ctrl+C and
  --timeout cancellation, and contract tests against a committed cross-
  platform fixture.
- Tree-sitter parsing framework with per-thread parser reuse, syntax-error
  tolerance, declaration/body/interface fingerprints, and a Rust extractor
  (items, impls, use trees, mod declarations, calls, type uses, trait
  implementations).
- Python, JavaScript, and TypeScript (including TSX) extractors: declarations,
  ES module and CommonJS imports and re-exports, Python absolute and relative
  imports, call sites, inheritance, and type references.
- Project-wide resolver for Rust (crate and module tree from `Cargo.toml`),
  Python (packages, relative imports, namespace packages, `src/` roots), and
  JavaScript/TypeScript (extension probing, `index` files, `tsconfig`
  `paths`/`baseUrl`). Every reference becomes an edge with resolution state,
  confidence grade, and evidence; ambiguous names become bounded candidates;
  resolution dependencies are recorded.
- Versioned snapshot persistence: stable entity ids by identity key, digest-
  based version reuse, per-parent deltas, checkpoints (root, pinned, interval,
  current), reconstruction from the nearest checkpoint, staging marker with
  atomic publish, cancellation that discards staging, crash cleanup with
  orphan removal, and search documents tied to the published generation.
- `repomap index`: full pipeline (scan, parallel parse on a bounded Rayon pool
  with a bounded channel, project-wide resolution, single-writer atomic
  publish) with progress and cancellation; `repomap graph` with file, module,
  and package aggregation, focus, depth, node limit, and external packages;
  `repomap snapshot list`.
- `repomap update`: incremental analysis with metadata-then-hash change
  detection, a content-keyed parse cache, dependency-driven re-resolution
  sets, carry-over of unaffected edges, and escalation on manifest,
  configuration, or rule changes; verified equal to full analysis by a seeded
  edit-sequence test.
- Symbol lineage between snapshots: renames, moves, splits, merges, and
  ambiguous matches with evidence, confidence, and candidates; confident
  renames and moves keep entity ids, and copies are never treated as moves.
- Git integration (read-only, no network transports; SHA-1 and SHA-256):
  commit and worktree snapshots with staged, unstaged, untracked, and deleted
  paths, a snapshot DAG that follows commit parents and merges, Git rename
  detection as lineage evidence, and `index --rev` to analyze past commits
  from Git objects.
- Snapshot retention: `snapshot pin`, `unpin` (confirmed), and `gc [--dry-
  run]` with age, count, and size limits; retention after every run; removed
  snapshots re-link their children so every remaining snapshot stays
  reconstructible; recovery from interrupted runs is covered by tests.
- `repomap diff` (file, symbol, and relationship changes between any two
  revisions, with changed line ranges attributed to symbols, and one diff per
  parent with `--parents`) and `repomap history` (names, locations, and change
  events of a symbol along first parents). Past revisions are analyzed from
  Git objects on demand.
- `repomap impact` (direct and indirect dependents of a file or symbol with
  evidence paths, confidence, related tests, and relationships broken since
  the parent snapshot) and `repomap cycles` (strongly connected groups at
  file, module, or package level with an example cycle and the lightest
  edges). Graph algorithms work against the new `GraphRead` trait.
- `repomap flow` (callees or callers of a symbol as a bounded tree that
  terminates on cycles and labels candidate, unresolved, and external calls;
  top-K path search between two symbols) and `repomap flow-diff` (reachable
  entities, relationships, and open ends that changed between two revisions,
  with the callers that may observe the change).
- `repomap search`: files and symbols by name, qualified name, path, and
  camel-case identifier words, with kind filters, paging, and declaration
  lines; `--code` searches the text of analyzed files that still match the
  snapshot. The search index is checked against the current snapshot
  generation and rebuilt (or labelled stale) when it is out of date. Schema
  v2; readers upgrade older indexes.
- `repomap context`: AI context bundles for a symbol or file with the target's
  source, callees, callers, related tests, an optional call-flow summary with
  a Mermaid diagram, and history, ranked by relevance and packed into a token
  budget with an omission list. Every included text passes a secret scanner;
  `--preview` shows the plan without code; Markdown, text, Mermaid, and JSON
  output.
- Desktop application shell: navigator, main view, inspector, and task bar;
  open folder (system dialog or typed path), recent projects, settings (theme,
  interface scale) in `desktop.json`, background task queue with progress and
  cancellation, keyboard shortcuts.
- Desktop Search, Symbols, Architecture, and Code views: debounced name and
  code search with keyboard navigation; project tree down to declarations;
  lazily loaded hierarchical graph (package, module, file, symbol) with a
  500-node cap, layered layout, viewport culling, level of detail,
  relationship filters, and drill-down; analyzed source with highlighted
  ranges. Engine: `graph --level symbol`, `Engine::outline`, and
  `Engine::source`.
- Desktop History, Changes, Flow, Impact, and AI Context views: Git commit
  graph next to local snapshots, base/target selection, symbol lineage,
  revision comparison with changes marked on the architecture graph, flow
  tracing and flow diff with change colours, icons, and a legend, impact with
  evidence, and context preview, build, and copy. Analyzing a past commit from
  Git objects now applies that commit's own `.repomapignore` files.
- File watching: `repomap watch` and the desktop's Project → Watch for changes
  update the index after edits, with debounce and coalescing (`[watch]`
  settings), filtering of excluded, ignored, and Git-internal paths, a rescan
  when events are lost, live reload of `repomap.toml` that keeps the previous
  configuration when the new one is invalid, and retry when the project is
  locked. `--format json` streams one envelope per line.
- Code health metrics: per-function lines, cyclomatic complexity, and nesting
  computed at parse time and stored with every symbol version; fan-in/out for
  functions and files; large, complex, and deeply nested flags with
  `[metrics]` thresholds; change frequency and hotspots from Git history;
  comparison with any branch, commit, or snapshot (`repomap metrics`, Code
  Health and Git views).
- Exporters: graphs as Markdown, JSON, Mermaid, CSV, DOT, and GraphML, metric
  tables as Markdown, CSV, and JSON (`export`); SVG and PNG graph export in
  the desktop app; open a file or symbol in the external editor at its line
  (`open`, `Ctrl+E`, `[editor]` configuration).
- Go, Java, C#, C, and C++ analysis at L3: extractors with code metrics, Go
  packages through `go.mod`, Java packages and static imports, C# namespaces,
  `using` aliases, and partial types, C/C++ include paths with header and
  source pairing, and C++ namespaces and out-of-class member definitions.
- Synthetic repository generator and benchmark harness (`repomap-bench`),
  Criterion benchmarks, randomized incremental-equals-full stress test, kill-
  during-write recovery test, AT-15 security suite (also run with the network
  blocked), AT-13 golden results on every platform, `repomap-desktop --smoke-
  test`, and published methodology and results in docs/benchmarks.md.
- Release workflow: a version tag runs the quality gate, builds six
  targets (Linux, macOS, and Windows on x64 and ARM64), packages archives
  with per-archive SHA-256 files and a combined `SHA256SUMS`, and publishes
  a GitHub Release with notes from this changelog.
- `repomap-desktop --screenshots DIR PROJECT [FOCUS]` regenerates the
  documentation screenshots; Korean documentation in `docs/ko/`.

### Fixed

- The AI Context view says "1 likely secret was redacted" instead of "1
  likely secrets were redacted".
- Metrics and exports no longer fail in shallow Git clones: history ends at
  the clone boundary, the change-frequency window is marked truncated, and a
  note explains why.
- Calls inside TypeScript template substitutions (`${...}`) and Python
  f-string interpolations are now recorded as references.

[Unreleased]: https://github.com/mutantsue/RepoMap/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/mutantsue/RepoMap/releases/tag/v1.0.0
