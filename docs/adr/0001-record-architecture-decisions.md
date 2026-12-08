# ADR-0001: Record architecture decisions

- **Status:** Accepted
- **Date:** 2026-12-08

## Context

RepoMap has several decisions that are expensive to change later: the
temporal storage model, crate boundaries, and security guarantees. Contributors
need to know not only what was decided but why.

## Decision

We record significant decisions as numbered Markdown ADRs in `docs/adr/`.
An ADR is required for changes to the data model, crate dependency rules,
security boundaries, supported platforms, or the CLI JSON schema version.

## Consequences

- Design discussions end with a written outcome that is reviewed like code.
- Superseded decisions remain in the history with a pointer to their
  replacement.

## Alternatives considered

- **Design notes in issues only.** Rejected: hard to find and not versioned
  with the code.
