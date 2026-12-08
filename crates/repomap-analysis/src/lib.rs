//! Static analysis for RepoMap.
//!
//! Responsibilities (see `docs/architecture.md`):
//!
//! - Tree-sitter parsing and per-language extractors (declarations,
//!   references, imports and exports, call sites).
//! - Per-language resolvers that attach resolution state, confidence, and
//!   evidence to every relationship, keeping unresolved references.
//! - Bounded graph algorithms over subgraphs read through
//!   `repomap_core`'s graph traits: traversal, strongly connected components,
//!   shortest and top-K paths, flow, impact, and metrics.
//!
//! This crate is pure: it performs no database or Git access, so every
//! algorithm can be tested in isolation.
