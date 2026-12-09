# Roadmap

RepoMap is delivered in **30 planned commits** grouped into seven milestones
that follow the PRD release gates. Each commit is a self-contained, reviewable
unit that builds, passes CI, and moves at least one requirement (FR) or
acceptance test (AT) forward.

The temporal model is built in from the first storage commit; there is no
"current state only" phase to retrofit later ([ADR-0003](adr/0003-temporal-index-from-day-one.md)).

Legend: ✅ done · 🚧 in progress · ⬜ planned

## Milestone overview

| Milestone | Commits | Theme | Gate |
|---|---|---|---|
| M0 Foundation | 1–3 | Repository standards, workspace, CI | CI green on 3 OSes |
| v0.1 | 4–7 | Core model, scanner, storage base, CLI | Fixture scan on 3 OSes |
| v0.2 | 8–12 | Parsers, resolvers, versioned index, full pipeline | Graph queries + per-snapshot state ✅ |
| v0.3 | 13–17 | Incremental, lineage, Git, reconstruction, diff | AT-01–07, 10–12, 16 |
| v0.4 | 18–21 | Impact, cycles, flow, search, AI context | AT-08–09, context validation |
| v0.5 | 22–24 | Native desktop app | Explore real local projects |
| v0.6 | 25–27 | Watcher, metrics, hotspots, export, IDE | Day-to-day dev loop |
| v0.9 → v1.0 | 28–30 | P1 languages, benchmarks, hardening, release | AT-13–15, all P0/P1 criteria |

## Commit plan

### M0 — Foundation

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 1 | `docs(repo): add project documentation and repository standards` | README, SECURITY, CONTRIBUTING, CODE_OF_CONDUCT, CHANGELOG, `.editorconfig`, `.gitattributes`, `.gitignore`, architecture, data model, CLI contract, language matrix, requirements, roadmap, ADRs 0001–0004 | Shared understanding of the design | ✅ |
| 2 | `build: scaffold cargo workspace with seven crates` | Workspace manifest, pinned toolchain, lint policy, `rustfmt.toml`, crate skeletons with core ID types, `repomap --version`, example config | Compilable skeleton with enforced layering | ✅ |
| 3 | `ci: add GitHub Actions, dependency policy, and community templates` | CI matrix (Linux/macOS/Windows: fmt, clippy, test, build), `cargo-deny` (advisories, licenses, network-crate bans), Dependabot, issue/PR templates, CODEOWNERS | Quality gate on every PR | ✅ |

### v0.1 — Scanner, CLI, platform, storage base

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 4 | `feat(core): add domain model, configuration, and platform paths` | Entity/edge/snapshot/span/diagnostic types, `Budget`, `CancellationToken`, TOML config with defaults and validation, layered config (user → project → CLI), data directories per OS | FR-01 foundations, PRD §14 config | ✅ |
| 5 | `feat(core): implement repository scanner` | `ignore` parallel walk, `.repomapignore`, excludes, binary sniffing, size limit, secret patterns, symlink policy with escape and cycle detection, permission diagnostics, BLAKE3 hashing, Unicode/CRLF/BOM fixtures | FR-02, part of AT-15 | ✅ |
| 6 | `feat(storage): add SQLite temporal schema v1 and migrations` | Schema from data-model.md, migration runner, WAL pragmas, project registry, project registry, per-project writer lock, lossless path storage, cache removal | Storage base for every later milestone | ✅ |
| 7 | `feat(cli): add scan, info, doctor, and cache clear commands` | clap command tree with global options, text/JSON output envelope, exit codes, stdout/stderr split, contract tests (`assert_cmd`), cross-OS fixture scan in CI | **v0.1 gate** | ✅ |

### v0.2 — Parsing, resolution, snapshot model

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 8 | `feat(analysis): add tree-sitter parsing framework and Rust extractor` | Language registry, extractor trait, analysis levels, syntax-error tolerance, declaration/body fingerprints, Rust symbols/`mod`/`use`/calls, golden tests (`insta`) | FR-03, FR-04 (Rust) | ✅ |
| 9 | `feat(analysis): add Python, JavaScript, and TypeScript extractors` | Symbols, imports/exports (ESM, CJS literals, Python relative imports), call sites | FR-03 for all P0 languages | ✅ |
| 10 | `feat(analysis): add module resolvers with evidence and confidence` | Rust module tree, Python packages, Node/TS resolution incl. `tsconfig` paths; resolution states, confidence grades, evidence; unresolved refs kept; resolution dependency records | FR-05 | ✅ |
| 11 | `feat(storage): persist versioned entities and edges with deltas` | Entity/edge identity + versions, delta writer, checkpoint writer, staging validation, atomic snapshot publish, cancellation discards staging | Temporal persistence (PRD §6.1, §6.4) | ✅ |
| 12 | `feat(engine): add full indexing pipeline and graph queries` | Engine project/task API, scan → parse (rayon, bounded channel) → resolve → single writer; progress + cancel; `index`, `graph`, `snapshot list` | **v0.2 gate** | ✅ |

### v0.3 — Incremental, lineage, Git, diff

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 13 | `feat(history): add change detection and incremental re-analysis` | Metadata → hash change detection (racy-timestamp safe), parse cache keyed by content, invalidation inputs (configs, manifests, lockfiles), surface fingerprint comparison, re-resolution set from resolution dependencies, carry-over of unaffected edges, escalation to project-wide re-resolution; `update`; property test incremental ≡ full | FR-10, AT-01, AT-02, AT-05 | ✅ |
| 14 | `feat(history): add symbol lineage mapping` | Matching cascade (path/name, content hash, AST fingerprint, signature, parent, neighbours), relations SAME…AMBIGUOUS, confidence + candidates, copy vs move | FR-11, AT-03, AT-04 | ✅ |
| 15 | `feat(history): integrate Git commits and worktree snapshots` | `gix` (no network features): HEAD, commit DAG, merge parents, staged/unstaged/untracked, Git rename hints as evidence, on-demand analysis of past commits from objects, non-Git local snapshots | AT-06, AT-07 | ✅ |
| 16 | `feat(history): add snapshot reconstruction, pinning, and retention` | Checkpoint + delta replay along DAG, pin/unpin, retention by age/count/size, GC keeping all remaining snapshots reconstructible, crash recovery of interrupted runs | AT-10, AT-11, AT-16 | ✅ |
| 17 | `feat(history): add file, symbol, and edge diff with history queries` | Diff between any two snapshots (per-parent for merges), changed lines → AST ranges, "source not available" handling, `diff`, `history`, `snapshot pin/unpin`; acceptance suite AT-01–07, 10–12, 16 | FR-13, **v0.3 gate** | ✅ |

### v0.4 — Intelligence

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 18 | `feat(analysis): add impact analysis and cycle detection` | `GraphRead` trait in core with storage implementation, bounded reverse traversal, direct/indirect impact, related test discovery, evidence paths, impact across deleted edges via previous graph, Tarjan SCC on file/module/package projections; `impact`, `cycles` | FR-07, FR-08 | ✅ |
| 19 | `feat(analysis): add static flow tracing and flow diff` | Forward/backward flow, shortest and top-K paths, budgets with truncation markers, dynamic-dispatch candidates, flow comparison across snapshots; `flow`, `flow-diff` | FR-12, AT-08, AT-09 | ✅ |
| 20 | `feat(storage): add FTS5 search synchronized with snapshot generations` | Search docs for files/paths/symbols, generation sync, stale detection and rebuild, paging; `search` | FR-09, AT-10 (search) | ✅ |
| 21 | `feat(engine): add AI context builder` | Target selection, relevance ranking, token estimation, budget with omission list, secret scanner, Markdown/JSON/Text/Mermaid output, preview; `context` | FR-14, **v0.4 gate** | ✅ |

### v0.5 — Desktop

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 22 | `feat(desktop): add application shell and project management` | eframe app, layout (navigator / main / inspector / task bar), open folder (`rfd`), recent projects, settings, background task queue with progress and cancel, light/dark, DPI, keyboard navigation | FR-01 (GUI) | ✅ |
| 23 | `feat(desktop): add overview, search, symbols, and architecture graph` | Hierarchical graph (project → package → module → file → symbol), lazy loading, viewport culling, LOD, 500-node default cap, filters, code view | FR-06, FR-09 (GUI) | ✅ |
| 24 | `feat(desktop): add history, changes, flow, impact, and AI context views` | Git DAG vs local snapshots, base/target selection, lineage timeline, diff with linked graph, flow with change colours + icons + legend, impact, context preview and copy | **v0.5 gate** | ✅ |

### v0.6 — Workflow

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 25 | `feat(engine): add file watcher with debounced incremental updates` | `notify`, per-OS normalization, debounce + coalescing, overflow → rescan, config change → safe invalidation; `watch`; GUI live updates | FR-17, AT-12 | ✅ |
| 26 | `feat(analysis): add code health metrics and Git hotspots` | LOC, cyclomatic complexity, nesting, fan-in/out, large functions, change frequency, hotspots, branch comparison; `metrics`; Code Health and Git views | FR-15, FR-16 | ✅ |
| 27 | `feat(engine): add exporters and open-in-editor integration` | Markdown, JSON, Mermaid, CSV, DOT, GraphML (SVG/PNG from the GUI), external editor at line; `export` | FR-18, FR-19, **v0.6 gate** | ✅ |

### v0.9 → v1.0 — Hardening and release

| # | Commit | Scope | Delivers | Status |
|---|---|---|---|---|
| 28 | `feat(analysis): add Go, Java, C#, C, and C++ support` | Extractors and resolvers at L2–L3, language matrix update | P1 languages | ✅ |
| 29 | `test: add benchmarks, stress, recovery, and security suites` | Synthetic repository generator, criterion benchmarks, published methodology, randomized incremental ≡ full, kill-during-write recovery, network-blocked security run, GUI smoke test | AT-13, AT-14, AT-15, **v0.9 gate** | ✅ |
| 30 | `release: add packaging workflow and finalize 1.0 documentation` | Tag → quality gate → per-platform archives → SHA-256 → GitHub Release, platform docs, Korean documentation, screenshots, CHANGELOG for 1.0 | **v1.0 gate** | ✅ |

## After 1.0

Measured gaps and follow-ups, in priority order:

1. **Update cost proportional to the change.** Single-file updates still do
   whole-project work in the resolve and write stages (about 15 s on 10,000
   files; target 1 s). Limit lineage mapping to changed files and keep the
   current snapshot as a delta on top of the last checkpoint. See
   [benchmarks.md](benchmarks.md#known-limitation-update-cost-grows-with-the-project).
2. **Graph layout for dense graphs.** The layered layout stacks long chains
   into one column and becomes unreadable with hundreds of edges.
3. **Scale validation** at the 100,000-file target and automated UI frame
   time measurement (60 FPS target).
4. **Signed releases**: macOS notarization and Windows code signing.

## Working agreements

- **One commit, one theme.** If a commit grows beyond reviewable size, it is
  split into sub-commits that keep the same number with a suffix (e.g. `12a`,
  `12b`); the milestone plan does not change.
- **Gates are tagged.** When a milestone's last commit lands and its gate
  passes, the commit is tagged (`v0.1.0`, `v0.2.0`, ...).
- **Requirement traceability.** Commit bodies reference the FR/AT IDs they
  implement. Tests are named after acceptance IDs where applicable
  (`at_04_copy_is_not_move`).
- **Honest status.** This file and the README feature table are updated in the
  same commit that changes a feature's status.

## Beyond 1.0

MCP server over stdio, IDE extensions, SCIP/LSIF import, SARIF output,
architecture rules, precise CFG/DFG, API/DB boundary mapping, multi-repository
workspaces, P2 languages, and opt-in runtime trace import kept separate from
static flow.
