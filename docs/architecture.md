# Architecture

This document describes how RepoMap is structured and why. Decisions with
long-term consequences are recorded as ADRs in [`adr/`](adr/).

## Goals that shape the design

1. **Temporal from day one.** The index never just overwrites the current
   state. Every successful analysis publishes an immutable logical snapshot,
   and only changed entities and relationships are written as new versions
   ([ADR-0003](adr/0003-temporal-index-from-day-one.md)).
2. **One engine, two front ends.** The CLI and the desktop app call the same
   application services. The analysis engine is fully testable without a GUI.
3. **Bounded everything.** Large repositories (target: 100k files, 10M LOC,
   1M symbols) must not require the whole graph in memory. Every traversal has
   depth, node, path, and time budgets, and truncated results say so.
4. **Honest static analysis.** Each relationship records how it was resolved,
   with evidence and a confidence grade. Unresolved references are kept, not
   dropped.
5. **Local, read-only, offline.** No network, no code execution, no writes to
   the project directory.

## Layers

```text
 Desktop GUI (egui/eframe)      CLI (clap)       future: MCP over stdio
            \                      |                    /
             +---------- repomap-engine ---------------+
             |  Project · Task · Query · Context · Export
             |
   +---------+-------------------+----------------------------+
   |                             |                            |
 repomap-analysis           repomap-history             repomap-storage
 Parser -> Resolver         Snapshots · Git (gix)       SQLite temporal index
 Graph · Flow · Impact      Change detection            Migrations · Search
 Cycles · Metrics           Lineage · Diff              Checkpoints · Locks
   |                             |                            |
   +-------------+---------------+----------------------------+
                 |
            repomap-core
   Domain model · IDs · Config · Scanner · Platform paths · Errors
```

## Crates

| Crate | Kind | Responsibility | May depend on |
|---|---|---|---|
| `repomap-core` | lib | Domain types (IDs, entities, edges, snapshots, spans, diagnostics), configuration loading and validation, file scanner, content hashing, platform data directories, cancellation and budgets, shared traits (`GraphRead`). | std + small utility crates |
| `repomap-analysis` | lib | Tree-sitter parsing, per-language extractors, resolvers, in-memory subgraph algorithms (traversal, SCC, shortest/top-K paths), flow and impact computation, metrics. Pure: no database, no Git. | `core` |
| `repomap-storage` | lib | SQLite schema and migrations, WAL configuration, single-writer coordination, staging and snapshot publication, delta and checkpoint persistence, FTS search, implementations of `GraphRead`. | `core` |
| `repomap-history` | lib | Snapshot identity (Git commit, worktree, local), Git access via `gix`, change detection, invalidation, lineage mapping, snapshot reconstruction, retention, diff. | `core`, `analysis`, `storage` |
| `repomap-engine` | lib | Application services used by every front end: open/close projects, run and cancel tasks with progress, query API, AI context builder, exporters, file watching. | all library crates |
| `repomap-cli` | bin `repomap` | Argument parsing, output formatting (text/JSON), exit codes. No business logic. | `engine`, `core` |
| `repomap-desktop` | lib + bin `repomap-desktop` | Native GUI. Renders engine query results; runs engine tasks on a background task queue with progress and cancellation. No business logic. | `engine`, `core` |
| `repomap-bench` | lib + bin `repomap-bench` (development only, never shipped) | Deterministic synthetic repository generator, end-to-end benchmark harness, Criterion benchmarks, and the randomized incremental-equals-full stress test. See [benchmarks.md](benchmarks.md). | `engine`, `storage`, `core` |

Dependency rules are enforced by Cargo (crates cannot depend on what they do
not declare) and by review:

- `analysis` and `storage` never depend on each other. Analysis algorithms read
  graphs through the `GraphRead` trait defined in `core`; storage implements it
  by loading bounded subgraphs.
- Front ends never touch `storage` or `history` directly.
- Only `history` talks to Git. Only `storage` talks to SQLite.

The PRD lists six initial crates. `repomap-engine` is the seventh: it exists so
that the CLI and the GUI share one application API instead of duplicating
orchestration ([ADR-0002](adr/0002-cargo-workspace-layout.md)).

## Indexing pipeline

```text
          +---------+     bounded      +-----------+    per-file     +----------+
 root --> | Scanner | --> channel -->  | Parsers   | --> extraction  | Resolver |
          | (ignore)|   (FileEntry)    | (rayon)   |     results     | (per lang)|
          +---------+                  +-----------+                 +----------+
               |                                                          |
               | file fingerprints                         entities, edges, unresolved refs,
               v                                           resolution dependencies
        change detection  ----------------------------------------->  +-----------+
        (history)                                                     |  Writer   |
                                                                      | (1 thread)|
                                                                      +-----------+
                                                                            |
                                                         staging tables -> validate -> publish
                                                                            |
                                                                  new snapshot (atomic)
```

1. **Scan.** `ignore::WalkParallel` honours `.gitignore`, `.repomapignore`, and
   configured excludes. Binary files, files above `max_file_size_mb`, and
   secret patterns are skipped with a diagnostic. Symlinks are not followed
   unless configured; followed links must stay inside the root and must not
   form cycles. Every `FileEntry` carries the raw `PathBuf`, size, mtime, and
   (lazily) a BLAKE3 content hash. A past commit analyzed from Git objects
   applies the `.repomapignore` files of that commit's own tree (Git ignore
   files do not apply to tracked files), so a commit and its checkout cover
   the same files.
2. **Parse.** A bounded pool parses files in parallel. Each extractor returns
   declarations, references, imports/exports, and syntax errors. Partial parse
   errors produce diagnostics, not failures. Parse results are streamed; the
   whole project is never held as syntax trees.
3. **Resolve.** Per-language resolvers map references to declarations using
   module rules (Rust `mod`/`use`, Python packages, Node/TS module resolution
   including `tsconfig` paths, Go packages through `go.mod`, Java packages,
   C# and C++ namespaces that span files, C/C++ include paths). Packages and
   namespaces declared across several files are looked up as one module. Each edge gets a resolution state
   (`Resolved`, `Candidates(n)`, `Unresolved`, `External`), a confidence grade,
   and evidence (call site span, rule used). The inputs a resolution depended
   on are recorded as resolution dependencies for invalidation.
4. **Write.** A single writer thread batches rows into staging tables inside
   one transaction per batch.
5. **Validate and publish.** Staging is checked (referential integrity,
   counts), then a short transaction marks the snapshot `complete` and makes it
   visible. Cancellation or failure discards staging; the previous complete
   snapshot stays current.

## Incremental analysis

Implemented in `history`, following PRD §6.2:

1. Narrow candidates with metadata (size, mtime); confirm with content hash.
   Metadata on unreliable file systems is always re-verified.
2. Classify added / deleted / modified / moved files. Configuration,
   lockfiles, workspace manifests, and import alias files (`tsconfig.json`,
   `pyproject.toml`, `Cargo.toml`, ...) are invalidation inputs.
3. Re-parse changed files and compare declaration, reference, and public
   interface fingerprints.
4. Compute the re-resolution set from reverse dependencies in the old and new
   graphs, unresolved references whose name now matches, and resolution
   dependency records. Strongly connected components are processed together.
5. Iterate until stable. If the safe scope cannot be determined, escalate to
   the package, then to a full re-analysis.
6. Stage entity versions and edge deltas, validate, publish atomically.
7. Bump the search generation in the same transaction.

The invariant "incremental result == full analysis of the same input" is
checked by property tests that apply random change sequences to fixtures.

## Temporal model

See [data-model.md](data-model.md). In short:

- `entity_id` is a stable logical identity; `version_id` identifies an entity's
  state in a snapshot. Paths and line numbers are never identities.
- Snapshots form a DAG with multiple parents for merges.
- Snapshots record deltas against a parent; periodic checkpoints store full
  membership so past graphs can be reconstructed by checkpoint + delta replay.
- Lineage links map old versions to new ones with a relation
  (`SAME`, `MODIFIED`, `RENAMED`, `MOVED`, `SPLIT`, `MERGED`, `ADDED`,
  `DELETED`, `AMBIGUOUS`), evidence, algorithm version, and confidence.
  Ambiguous mappings keep their candidate lists.

## Queries and graph algorithms

Graph algorithms run on bounded subgraphs, never on the full graph:

- `GraphRead` (in `core`) exposes one node, or the neighbours of one node by
  direction and edge kind, at a time; `storage` implements it over a loaded
  snapshot, and the algorithms in `analysis::algo` only see the trait.
- Traversals (`flow`, `impact`) are BFS/DFS with a `Budget`
  (`max_depth`, `max_nodes`, `max_paths`, `deadline`) and return a `Truncation`
  marker when a limit is hit.
- Cycles use an iterative Tarjan SCC on the symbol/file/module/package
  projection (symbol level finds recursion).
- Path search returns the shortest path or top-K candidate paths, each with
  per-edge evidence and the weakest confidence along the path.

Every query result carries the snapshot it was computed against, the analysis
level of the involved languages, and the unresolved references it touched.

### Metrics

Per-declaration metrics are computed by the extractors while the syntax tree
is still in memory (`analysis::metrics`): cyclomatic complexity and the
deepest nesting of control structures, from a per-grammar table of decision
and nesting node kinds. Nested declarations are skipped, closures are not.
They are stored as JSON in `entity_versions.metrics` (`lines`, `complexity`,
`nesting`; `complexity` is `null` for a function without a body), so any
snapshot can be measured later without parsing, and a changed metric is a
changed version. `Engine::metrics` adds what depends on the whole snapshot or
on history: fan-in and fan-out from resolved `CALLS` (functions) and from all
non-containment relationships between files, change frequency from
first-parent tree diffs of the newest `metrics.history_commits` commits
(merges skipped), and hotspots (`changes × complexity`). A comparison
measures two snapshots and matches functions by entity id.

### Export and editor integration

`engine::export` renders documents from query results that already exist:
the bounded `GraphView` (Markdown with Mermaid, Mermaid, CSV, DOT, GraphML)
and the metrics tables (Markdown, CSV, JSON). Rendering is pure and
deterministic (nodes and edges keep query order, ids are positional, every
format escapes its own special characters), so the same snapshot always
produces the same bytes. The desktop app renders SVG from its laid-out
graph model and PNG from a screenshot of the graph canvas.

`engine::editor` turns an editor command into a `Launch` (program, arguments,
where the command came from, whether it can jump to a line) from
`{file}`/`{line}`/`{column}` templates or the known syntax of common editors,
after confining the path to the project root. Planning is separate from
starting, so `--dry-run` and the tests never start a process.

## Desktop application

The desktop app (`repomap-desktop`) is a thin presentation layer over the
same `Engine` as the CLI:

- **Shell.** Menu bar, navigator (views), main view, inspector (details of
  the current selection), and task bar. Settings live in `desktop.json`.
- **Background work.** Every engine call runs on a worker thread from a task
  queue. Indexing tasks show progress and can be cancelled; interactive
  queries (search, outline, graph, source) are *quiet* tasks: a new query of
  the same kind cancels and supersedes the previous one, and stale results
  are dropped. When a new snapshot is published, derived views are reloaded
  in place.
- **Architecture graph.** Loaded lazily one level at a time
  (package → module → file → symbol) with `graph --level` semantics and a
  focus, so only the part being looked at is computed. Each level is capped
  (500 nodes by default) and says when nodes were left out. Layout is a
  deterministic layered layout computed off the interface thread; the canvas
  culls everything outside the viewport and drops labels, arrows, and boxes
  as the view zooms out. Recently viewed levels are cached.
- **Code view.** Shows a file only when its content still matches the
  analyzed snapshot (`Engine::source`), so highlighted line ranges are always
  the analyzed ones. Rows are virtualized.
- **Revisions.** History keeps Git commits (`Engine::commits`, the first 200
  reachable from `HEAD`, laid out in lanes) apart from local snapshots; any
  commit, `snap:<id>`, or `WORKTREE` can be the base or target of a
  comparison. Comparisons and flow diffs may analyze commits from Git
  objects, so they run as visible, cancellable tasks and survive a snapshot
  change; the project is reloaded afterwards to list new snapshots.
- **Linked views.** The selection carries the entity id, so Flow, Impact,
  History lineage, and AI Context query by `id:<n>` rather than by name. A
  comparison can mark the graph: changed files and symbols by id, and the
  modules and packages that contain them, each with a colour and a `+ - ~`
  badge so the meaning never depends on colour alone. Flow comparisons use
  the same marks plus `?` for candidate calls and `^` for revisits.
- **Code health.** Code Health and Git share one metrics query per scope:
  sortable function and file tables with flags, and change frequency,
  hotspots, and a comparison with any revision (a visible task, since it may
  analyze a commit). A comparison remembers the snapshot it measured and is
  marked out of date when the project changes.
- **AI context.** The view previews a bundle (sections, reasons, token
  estimates, omissions) without reading source, and builds and renders it
  only on request; redactions are reported before copying.
- **Export and editor.** **Export…** writes graph documents and SVG directly
  from the loaded graph, PNG from a screenshot of the canvas region, and
  metric tables through a background task. **Open in editor** (`Ctrl+E`)
  uses the editor from Settings, else the engine's normal choice.
- **Testing.** The interface is exercised headlessly with
  `egui::Context::run_ui` against temporary data directories.

## Concurrency and consistency

- One **writer** per project, enforced by an OS file lock in the project's data
  directory. A second writer (GUI and CLI at the same time) gets a clear
  "project busy" error.
- Readers use SQLite WAL snapshots, so they always see a complete snapshot even
  while a new one is being written.
- Long-running tasks take a `CancellationToken` and check it between units of
  work; the target is to react within one second.
- Memory budgets control queue lengths, cache sizes, and parallelism. They are
  targets, not OS-enforced limits.

## Security boundaries

| Concern | Mechanism |
|---|---|
| Read-only source | Files opened with read-only options; no API in `core` writes under the project root. |
| No code execution | The only process ever started is the external editor (`engine::editor`), on explicit request: a program and argument list without a shell, null standard streams, for a file confined to the project. `doctor` only inspects the environment. |
| No network | `gix` built without network client features (enforced by `deny.toml` feature bans); networking and TLS crates banned outright. RepoMap only reads repositories. |
| Link escape | Canonicalized targets checked against the canonical root. |
| Secrets | Default exclude patterns; AI context runs a secret scanner before preview. |
| Logs | `tracing` fields restricted to paths, counts, and error kinds. |

## Error handling and diagnostics

- Library crates use `thiserror` enums; binaries use `anyhow` at the edge.
- Recoverable problems (unreadable file, parse error, unresolved import) are
  `Diagnostic`s attached to the analysis run and stored in `diagnostics`.
- Panics are bugs. Fuzz-style tests feed malformed inputs to extractors.

## Platform notes

- Paths are `PathBuf` end to end. Database storage keeps both the raw OS path
  bytes and a normalized display form; identity never depends on a lossy
  conversion.
- Case sensitivity, long paths (Windows `\\?\`), junctions, Unicode
  normalization, CRLF/LF, and BOMs are covered by fixtures.
- File watcher differences across OSes are normalized in `engine::watch`:
  only "something changed at these paths" is used, paths are mapped to the
  root in both canonical and verbatim forms (`/private/var` on macOS,
  `\\?\` on Windows), reads and access-time events are dropped, and a missed
  or overflowed event stream triggers a rescan. Event paths only decide
  whether to update; every update rescans against the previous snapshot.

## Technology choices

| Area | Choice | Notes |
|---|---|---|
| Language | Rust (stable, pinned toolchain) | Cargo workspace |
| GUI | `egui` / `eframe` | Native, no WebView |
| CLI | `clap` (derive) | |
| Parsing | `tree-sitter` + grammar crates | Grammars compiled from source |
| Parallelism | `rayon`, bounded `crossbeam-channel` | |
| Storage | SQLite via `rusqlite` (bundled) | WAL, batched transactions |
| Search | SQLite FTS5 first; `tantivy` only if benchmarks require it | |
| Graph | In-crate bounded algorithms (BFS, iterative Tarjan SCC) over `GraphRead` | Small enough to own; avoids a dependency |
| Files | `ignore`, `notify` | |
| Git | `gix` without network features | Feature parity verified per need |
| Hashing | `blake3` | Content and fingerprint hashes |
| Errors / logs | `thiserror`, `anyhow`, `tracing` | |
| Serialization | `serde`, `serde_json`, `toml` | |
| Desktop helpers | `rfd`, `directories` | |

Exact versions are pinned in the workspace `Cargo.toml` and `Cargo.lock`
when each dependency is introduced.
