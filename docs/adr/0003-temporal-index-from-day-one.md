# ADR-0003: Temporal index from day one

- **Status:** Accepted
- **Date:** 2026-12-08

## Context

History mapping, change tracking, flow diff, and impact across deleted edges
are core (P0) capabilities. An index that only stores the current state and
overwrites it on each run cannot answer "what was this before?" and is hard to
retrofit: identities, foreign keys, and every query would change.

## Decision

From the first storage schema:

- Every successful analysis publishes an immutable logical **snapshot**.
- **Entities** have stable logical ids; **versions** hold per-snapshot state.
  Paths and line numbers are never identities.
- Snapshots form a **DAG** (multiple parents for merges). Each snapshot stores
  a **delta** per parent; periodic **checkpoints** store full membership.
- Past graphs are reconstructed from the nearest ancestor checkpoint plus
  delta replay.
- **Lineage links** record how versions map across snapshots, with evidence,
  algorithm version, confidence, and candidate lists for ambiguous cases.
- Publication is atomic; cancelled or failed runs leave the previous snapshot
  current.

The detailed schema is in [data-model.md](../data-model.md).

## Consequences

- Present-state queries read the current checkpoint and pay no history cost.
- Writes are more complex (staging, deltas, checkpoints), and retention needs
  a garbage collector that preserves reconstructibility.
- The invariant "incremental equals full analysis" becomes testable because
  both produce comparable snapshots.

## Alternatives considered

- **Current-state index, history added later.** Rejected by the PRD and for
  the retrofit cost described above.
- **Full copy per snapshot.** Rejected: storage grows linearly with project
  size times snapshot count.
- **Validity intervals on a linear timeline.** Rejected: branches and merges
  cannot be represented correctly by time ranges alone.
