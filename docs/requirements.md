# Requirements Summary

English summary of the RepoMap product requirements (PRD v1.1). IDs are used
throughout the roadmap, tests, and pull requests for traceability.

Priorities: **P0** first usable release, **P1** 1.0 core, **P2** advanced,
**P3** long-term.

## Functional requirements

| ID | Capability | Priority | Requirement |
|---|---|---|---|
| FR-01 | Project management | P0 | Open folder, recent projects, settings, re-analyze, clear cache. Never delete sources. |
| FR-02 | Scanning | P0 | `.gitignore` / `.repomapignore`, binary exclusion, file size limit, permission errors, symlink loop protection. |
| FR-03 | Parsing | P0 | Functions, classes, types, modules, imports/exports, locations; tolerate partial syntax errors. |
| FR-04 | Symbol index | P0 | Declarations, references, normalized names, ranges, resolution state. |
| FR-05 | Dependencies | P0 | File/module/package/symbol relationships; keep unresolved references. |
| FR-06 | Architecture view | P0 | Hierarchical graph, search, filters, node-centred exploration. |
| FR-07 | Impact | P0 | Reverse dependencies, direct/indirect impact, related tests, evidence paths. |
| FR-08 | Cycles | P0 | SCC-based cycle groups at file/module/package level. |
| FR-09 | Search | P0 | File, path, symbol, and code search with navigation to location. |
| FR-10 | Incremental analysis | P0 | Re-resolve changed files and affected references; handle deletes and moves. |
| FR-11 | History mapping | P0 | Snapshots, symbol lineage, Git commit links, before/after queries. |
| FR-12 | Flow tracing | P0 | Static call/dependency paths, backward tracing, evidence and uncertainty. |
| FR-13 | Change tracking | P0 | File/symbol/relationship diff, changes in impact paths. |
| FR-14 | AI context | P0 | Relevant code, flows, changes, tests within a size budget; preview. |
| FR-15 | Code quality | P1 | LOC, complexity, nesting, fan-in/out, large functions. |
| FR-16 | Git intelligence | P1 | Change frequency, hotspots, branch/commit comparison, historical analysis. |
| FR-17 | File watching | P1 | Debounce, event coalescing, rescan on missed events. |
| FR-18 | Export | P1 | Markdown, JSON, Mermaid, CSV, DOT, GraphML, SVG/PNG. |
| FR-19 | IDE integration | P1 | Open in external editor at line. |
| FR-20 | Unused code | P2 | Candidates only, dynamic-call false-positive warnings, never auto-delete. |
| FR-21 | Advanced flow | P2 | CFG/DFG, API and DB boundaries, language-specific semantics. |

## Acceptance tests

| ID | Scenario | Pass condition |
|---|---|---|
| AT-01 | Function body edit | Changed symbol and before/after relationships queryable; unrelated files not re-parsed. |
| AT-02 | Public signature change | Affected callers re-resolved; result equals full analysis. |
| AT-03 | File/function move or rename | Lineage linked or ambiguity shown; locations updated. |
| AT-04 | Identical file copy | Copy is not recorded as a move. |
| AT-05 | Deleted / new declaration | Old edges removed; unresolved references re-resolved. |
| AT-06 | Branch switch / merge | Each snapshot graph reconstructed independently; per-parent diff. |
| AT-07 | Uncommitted changes | HEAD vs WORKTREE comparison; history works without Git. |
| AT-08 | Call path change | Before/after edge differences and reverse impact shown. |
| AT-09 | Cycles / dynamic calls | No infinite traversal; unresolved/candidate/truncated labelled. |
| AT-10 | Cancel / forced termination | Previous complete snapshot and search consistency kept or recovered. |
| AT-11 | Past source not retained | Absence of source stated; available metadata still queryable. |
| AT-12 | Missed watcher events / config change | Rescan and safe invalidation. |
| AT-13 | Same fixture on every platform | Normalized logical results identical; GUI launches. |
| AT-14 | Large repository | Resource usage, time, and history growth measured and published. |
| AT-15 | Security | Runs with network blocked; sources unchanged; link escape and secret exclusion verified. |
| AT-16 | Retention / cleanup | Pinned snapshots protected; remaining snapshots reconstructible. |

## Performance targets (to be validated, not measured)

| Metric | Target |
|---|---|
| Repository scale | 100,000 files / 10M LOC / 1M symbols |
| Search | p95 ≤ 200 ms for typical queries |
| UI | 60 FPS for typical navigation |
| Cancellation | reacts within 1 s |
| Single-file update | ≤ 1 s for typical changes (large propagation measured separately) |
| History | storage growth per snapshot, past-query p95, reconstruction cost measured |
| Accuracy | incremental ≡ full analysis; lineage precision/recall measured |

Benchmarks state CPU, RAM, OS, storage, languages, file count, analysis level,
and cold/warm cache. Only public repositories and synthetic fixtures are used
for published benchmarks.

## Platforms

| Platform | P0 | P1 | Packaging |
|---|---|---|---|
| Windows | x64 | ARM64 | EXE/ZIP, later MSI |
| macOS | Apple Silicon | Intel | APP/archive, later DMG |
| Linux | x64 | ARM64 | tar.gz, later AppImage/DEB |

## Release gates

| Version | Scope | Exit criteria |
|---|---|---|
| v0.1 | Scanner, CLI, platform layer, SQLite base schema | Fixture scan passes on 3 OSes |
| v0.2 | Parsers, resolvers, symbols/edges, snapshot model | Graph queries and per-version state stored |
| v0.3 | Incremental, lineage, Git/worktree mapping, diff | AT-01–07, AT-10–12, AT-16 core pass |
| v0.4 | Flow, impact, cycles, search, AI context | AT-08–09 and context validation |
| v0.5 | Native GUI: History/Flow/Changes | Real local projects can be explored |
| v0.6 | Watcher, metrics, Git hotspots, export/IDE | Supports day-to-day development loops |
| v0.9 | Large-scale benchmarks, multi-platform beta | AT-13–15 and performance criteria |
| v1.0 | Stabilization, documentation, distribution | All P0/P1 acceptance criteria; real-hardware verification on supported platforms |
