# ADR-0002: Cargo workspace layout with a shared engine crate

- **Status:** Accepted
- **Date:** 2026-12-08

## Context

The PRD calls for a modular single application with a common analysis engine,
initially split into six crates: `core`, `storage`, `analysis`, `history`,
`cli`, and `desktop`. It also requires that the CLI and the GUI use the same
query API and that the analysis engine be testable without a GUI.

With only those six crates, orchestration (opening a project, running an
indexing task with progress and cancellation, answering queries, building AI
context, exporting) would have to live either in a front end, where it would
be duplicated, or in `history`, which would mix unrelated responsibilities.

## Decision

The workspace contains seven crates under `crates/`, all prefixed `repomap-`:

| Crate | Depends on |
|---|---|
| `core` | — |
| `analysis` | `core` |
| `storage` | `core` |
| `history` | `core`, `analysis`, `storage` |
| `engine` | `core`, `analysis`, `storage`, `history` |
| `cli` (bin) | `core`, `engine` |
| `desktop` (bin) | `core`, `engine` |

Additional rules:

- `analysis` and `storage` do not depend on each other. Graph algorithms read
  through the `GraphRead` trait in `core`, implemented by `storage`.
- Front ends contain presentation only.
- Shared dependency versions and lints are declared once at the workspace
  level.
- New crates (for example an `xtask` for benchmarks and packaging, or an MCP
  server) are added only when a responsibility clearly needs separation.

## Consequences

- One application API serves the CLI, the GUI, and a future MCP server.
- Analysis remains pure and fast to test.
- The extra crate adds a small amount of build-graph overhead.

## Alternatives considered

- **Six crates, orchestration in the CLI.** Rejected: the GUI would duplicate
  it.
- **One crate with modules.** Rejected: layering would rely on discipline
  alone, and incremental compile times would suffer.
