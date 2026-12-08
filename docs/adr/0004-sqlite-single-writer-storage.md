# ADR-0004: SQLite storage with a single writer per project

- **Status:** Accepted
- **Date:** 2026-12-08

## Context

RepoMap needs an embedded, cross-platform, crash-safe store that handles
millions of rows, supports concurrent readers (GUI and CLI at the same time),
and needs no server process. Search must start simple and stay consistent with
snapshots.

## Decision

- One SQLite database per project in the user data directory, accessed through
  `rusqlite` with the bundled SQLite build (identical behavior on every OS,
  FTS5 available).
- WAL journal mode, `synchronous = NORMAL`, foreign keys on.
- Exactly one writer per project, enforced by an OS file lock next to the
  database. Writers batch rows into staging tables and publish a snapshot in
  one short transaction.
- Readers use read transactions and are never blocked by the writer.
- Initial search uses SQLite FTS5 tied to the snapshot generation. Tantivy is
  introduced only if benchmarks show FTS5 cannot meet the p95 target.

## Consequences

- No external services; backups are file copies when the project is idle.
- Write throughput is bounded by one writer; parsing and resolution are
  parallel and feed it through a bounded queue.
- A second writer receives a clear "project busy" error (exit code 4).

## Alternatives considered

- **Embedded key-value store (sled, redb, RocksDB).** Rejected: ad-hoc query
  needs (diffs, lineage, reverse dependencies) favour SQL, and SQLite's
  durability is well understood.
- **Separate graph database.** Rejected: requires a server or a large native
  dependency and does not fit the local-first model.
