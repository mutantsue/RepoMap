//! Static analysis for RepoMap.
//!
//! Responsibilities (see `docs/architecture.md`):
//!
//! - Tree-sitter parsing and per-language extractors (declarations,
//!   references, imports and exports, call sites).
//! - Per-language resolvers that attach resolution state, confidence, and
//!   evidence to every relationship, keeping unresolved references.
//! - Bounded graph algorithms over subgraphs: traversal, strongly connected
//!   components, shortest and top-K paths, flow, impact, and metrics.
//!
//! This crate is pure: it performs no database or Git access, so every
//! algorithm can be tested in isolation.

pub mod algo;
pub mod languages;
pub mod metrics;
pub mod model;
pub mod parse;
pub mod resolve;

pub use languages::{available_level, extractor};
pub use metrics::Complexity;
pub use model::{Declaration, Import, ImportKind, ParsedFile, Reference, ReferenceKind};
pub use parse::parse_file;
pub use resolve::{Layout, NodeKey, ResolvedEdge, ResolvedGraph, Target, resolve};
