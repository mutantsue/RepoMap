//! Bounded graph algorithms over [`GraphRead`](repomap_core::GraphRead).
//!
//! Every traversal takes a [`Budget`](repomap_core::Budget) and reports a
//! [`Truncation`](repomap_core::Truncation) instead of silently returning a
//! partial answer.

pub mod cycles;
pub mod flow;
pub mod impact;
pub mod testing;

#[cfg(test)]
pub(crate) mod fixture;

pub use cycles::{shortest_cycle, strongly_connected};
pub use flow::{FLOW_KINDS, FlowEdge, FlowNode, FlowPath, PathSearch, Trace, paths, trace};
pub use impact::{Impact, Reached, Step, expand, impact};
pub use testing::{is_test_path, is_test_symbol, test_subject};
