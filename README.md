# RepoMap

**Temporal code intelligence for local repositories.**
Understand how your codebase is structured, how it flows, and how it has changed.

[![CI](https://github.com/mutantsue/RepoMap/actions/workflows/ci.yml/badge.svg)](https://github.com/mutantsue/RepoMap/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

> **Status: 1.0.** Every capability below is available in the CLI and the
> desktop app. Performance figures are published with their methodology in
> [docs/benchmarks.md](docs/benchmarks.md), including the targets 1.0 does
> not yet meet. 한국어 문서는 [docs/ko/README.md](docs/ko/README.md)를 참고하세요.

![The RepoMap desktop app showing code health for its own source](docs/images/health.png)

---

## What is RepoMap?

RepoMap is an open-source desktop and command-line tool that indexes a local
codebase and lets you explore:

- **Structure** — files, modules, packages, symbols, and their dependencies.
- **Flow** — static call and dependency paths between symbols, forward and backward.
- **Change** — what changed between two commits, snapshots, or your working tree,
  at the file, symbol, relationship, and flow level.
- **History** — the lineage of a symbol across renames and moves, and the commits
  that touched it.
- **Impact** — which code and tests are likely affected by a change, with the
  evidence path for every result.

It can also assemble a size-bounded, reviewable **context bundle** for any
AI coding assistant. RepoMap never sends that bundle anywhere; you decide what
to share.

## Principles

| Principle | What it means in practice |
|---|---|
| Local-first | Analysis runs on your machine. There is no server and no account. |
| Offline-first | No network access by default. Builds ban networking crates. |
| Privacy-first | Source files are opened read-only. Secrets are excluded from scans. Logs never contain source text. |
| Cross-platform | Windows, macOS, and Linux from a single Rust codebase. |
| Performance-first | Streaming parsing, bounded queues, on-disk indexes, partial graphs. |
| AI-agnostic | Context output is plain Markdown/JSON/Text/Mermaid for any tool. |
| Honest analysis | Static results carry evidence and confidence. Unresolved and truncated results are labelled, never hidden. |

**Non-goals:** SaaS, web servers, WebViews, sign-up, outbound AI calls, automatic
code modification, being an IDE, or presenting static analysis as runtime tracing.

## Feature status

| Capability | CLI | Desktop | Status |
|---|---|---|---|
| Repository scan (gitignore, `.repomapignore`, binary/secret exclusion) | `scan` | — | available |
| Project status, environment check, cache removal | `info`, `doctor`, `cache clear` | Overview | available |
| Desktop shell: open folder, recent projects, background tasks with progress and cancel, light/dark, scaling, keyboard navigation | — | all views | available |
| Symbol and dependency index (Rust, Python, JavaScript, TypeScript, Go, Java, C#, C, C++) | `index`, `graph` | Symbols, Architecture, Code | available |
| Hierarchical architecture graph (package → module → file → symbol), lazy, capped, filterable | `graph --level` | Architecture | available |
| Snapshot DAG: Git commits (incl. merges), worktree state, local snapshots, past commits on demand | `index [--rev]`, `snapshot list` | History | available |
| Retention: pinning, age/count/size limits, reconstructible garbage collection | `snapshot pin\|unpin\|gc` | History (pinning) | available |
| Incremental re-analysis (parse cache, dependency-driven re-resolution) | `update` | `F5` | available |
| Symbol lineage (renames, moves, splits, merges, Git rename evidence) | `index` | History | available |
| File / symbol / edge diff, symbol history, changes marked on the graph | `diff`, `history` | Changes, History, Architecture | available |
| Impact analysis with evidence paths and related tests | `impact` | Impact | available |
| Cycle detection (SCC) | `cycles` | Dependencies | available (CLI) |
| Static flow tracing, path search, and flow diff | `flow`, `flow-diff` | Flow (trace and diff) | available |
| Search: names, paths, camel-case words, and code text | `search` | Search | available |
| AI context builder (ranked, budgeted, secret-redacted, previewable) | `context` | AI Context | available |
| File watching (debounced, filtered, rescan on missed events, live configuration reload) | `watch` | Project → Watch for changes | available |
| Code health metrics (size, complexity, nesting, fan-in/out, flags), change frequency, hotspots, branch comparison | `metrics` | Code Health, Git | available |
| Export (Markdown, JSON, Mermaid, CSV, DOT, GraphML; SVG and PNG from the desktop app) | `export` | Project → Export… | available |
| Open in the external editor at the line | `open` | Open in editor (`Ctrl+E`) | available |

## Language support

Analysis depth is reported per language using five levels:

| Level | Meaning |
|---|---|
| L1 | File identification |
| L2 | Syntax tree and symbols |
| L3 | Module / import resolution |
| L4 | Types and references |
| L5 | Precise semantic analysis |

Tree-sitter alone does not guarantee L4/L5. Targets for the first releases:

| Language | Priority | Target level | Status |
|---|---|---|---|
| Rust | P0 | L3 (limited call resolution) | available (L3) |
| Python | P0 | L3 (limited call resolution) | available (L3) |
| JavaScript / TypeScript | P0 | L3 (statically resolvable calls) | available (L3) |
| Go, Java, C#, C, C++ | P1 | L2–L3 | available (L3) |
| Kotlin, Swift, PHP, Ruby, SQL | P2 | L2 | roadmap |

See [docs/language-support.md](docs/language-support.md) for the detailed matrix.

## Installation

Download the archive for your platform from
[GitHub Releases](https://github.com/mutantsue/RepoMap/releases): Linux,
macOS, and Windows, each for x64 and ARM64. Verify it against `SHA256SUMS`,
extract it, and put `repomap` and `repomap-desktop` on your `PATH`:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

The binaries are not code-signed yet; see
[docs/platforms.md](docs/platforms.md#installing-a-release) for the first-run
steps on macOS and Windows.

### Build from source

Requirements: the Rust toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml)
(installed automatically by `rustup`) and a C compiler (Tree-sitter grammars and
SQLite are compiled from source).

```bash
git clone https://github.com/mutantsue/RepoMap.git
```

```bash
cd RepoMap && cargo build --release
```

Binaries are written to `target/release/repomap` (CLI) and
`target/release/repomap-desktop` (GUI).

Linux desktop builds need the usual windowing libraries at runtime
(X11 or Wayland, `libxkbcommon`, and OpenGL). See
[docs/platforms.md](docs/platforms.md).

## Usage

### Command line

```bash
repomap scan ./project --list
repomap index ./project
repomap update ./project
repomap search ./project --query AuthService
repomap impact ./project --file src/auth.rs
repomap diff ./project --from HEAD~1 --to WORKTREE
repomap flow ./project --symbol AuthService --direction callers --depth 4
repomap history ./project --symbol AuthService
repomap context ./project --symbol AuthService --include-history --include-flow
repomap info ./project
repomap doctor
repomap cache clear ./project --yes
repomap watch ./project
repomap metrics ./project --compare main
repomap export ./project --to mermaid --level module
repomap export ./project --to csv --what functions --output functions.csv
repomap open ./project --symbol AuthService
```

All commands support `--format json` with a versioned schema, keep data on
stdout and diagnostics on stderr, and use stable exit codes. The full contract
is in [docs/cli.md](docs/cli.md).

### Desktop app

| | |
|---|---|
| ![Overview of an indexed project](docs/images/overview.png) | ![Impact of a method, with direct and indirect dependents](docs/images/impact.png) |
| ![Static call flow from a method](docs/images/flow.png) | ![AI context bundle sections and token costs](docs/images/context.png) |

Run `repomap-desktop`, then open a folder with **File → Open folder…**
(`Ctrl+O`), by typing its path on the start screen, or from the recent
projects list. Indexing and updates (`F5`) run in the background; the task bar
shows progress and every task can be cancelled (`Esc`). The window is split
into a navigator, the main view, an inspector (`Ctrl+I`), and the task bar.
Turn on **Project → Watch for changes** (or the checkbox on the Overview) to
update the index automatically after files change, as `repomap watch` does;
the choice is remembered.

| Shortcut | Action |
|---|---|
| `Ctrl+O` | Open folder |
| `F5` | Index or update the project |
| `Ctrl+1` … `Ctrl+9` | Overview, Search, Symbols, Architecture, Code, Changes, History, Flow, Impact |
| `Ctrl+Shift+H`, `Ctrl+Shift+G`, `Ctrl+Shift+A` | Code Health, Git, AI Context |
| `Ctrl+F` | Search |
| `Ctrl+E` | Open the selection in the external editor |
| `Ctrl+Shift+E` | Export the graph or a table |
| `Ctrl+I` | Show or hide the inspector |
| `Ctrl+,` | Settings (theme, interface scale, external editor, recent projects) |
| `Ctrl+W` | Close project |
| `Esc` | Cancel running tasks |
| `F1` | List all shortcuts |
| `Ctrl` + `+` / `-` / `0` | Zoom in, out, reset |

In the architecture graph, drag to pan and scroll to zoom; arrow keys move
the selection, `Enter` (or a double click) drills into a node, `Backspace`
goes back, and `F` fits the graph. In search results, `Up`/`Down` move and
`Enter` opens the code.

**History** shows the Git commit graph next to RepoMap's own snapshots: a
commit shows `[#id]` once a snapshot analyzed it, and working-tree snapshots
have no commit. Pick any commit, snapshot, or the working tree as **Base** and
**Target** and press **Compare**; revisions without a snapshot are analyzed
from Git objects in the background. **Changes** lists changed files, symbols,
and relationships with `+ - ~ R M` badges, and **Show in graph** outlines the
changed packages, modules, files, and symbols in the architecture graph.
Selecting a symbol anywhere fills its lineage in History and drives **Flow**
(callees or callers, optionally compared between Base and Target), **Impact**
(with the evidence chain of every dependent on hover), and **AI Context**
(preview the sections and their token cost, then **Build** and **Copy**).

On macOS, `Cmd` replaces `Ctrl`. Settings are stored in `desktop.json` in the
RepoMap configuration directory. Platform notes are in
[docs/platforms.md](docs/platforms.md). `repomap-desktop --smoke-test [PROJECT]`
opens a window, indexes the project, and exits with 0 once the architecture
view has rendered, which is useful for checking a new machine or package.

## Configuration

RepoMap works without configuration. Defaults can be overridden in the user
configuration file or, only if you create it explicitly, a `repomap.toml` in the
project root. See [`repomap.example.toml`](repomap.example.toml).

Index data is stored outside your project:

| OS | Location |
|---|---|
| Windows | `%LOCALAPPDATA%\RepoMap` |
| macOS | `~/Library/Application Support/RepoMap` |
| Linux | `$XDG_DATA_HOME/RepoMap` or `~/.local/share/RepoMap` |

`repomap cache clear` removes index data for a project and never touches source
files.

## Security and privacy

RepoMap treats your source code, its search index, and its history as sensitive
data. It opens sources read-only, never executes repository code, build scripts,
or macros, does not follow symlinks outside the project by default, excludes
common secret files, and makes no network connections. Read
[SECURITY.md](SECURITY.md) for the full model and how to report a vulnerability.

## Documentation

- [Architecture](docs/architecture.md)
- [Requirements summary](docs/requirements.md)
- [Temporal data model](docs/data-model.md)
- [CLI contract](docs/cli.md)
- [Platform notes](docs/platforms.md)
- [Language support](docs/language-support.md)
- [Benchmarks and methodology](docs/benchmarks.md)
- [Roadmap](docs/roadmap.md)
- [Architecture decision records](docs/adr/)

## Contributing

Contributions are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) and the
[Code of Conduct](CODE_OF_CONDUCT.md) first.

## License

RepoMap is released under the [MIT License](LICENSE).
