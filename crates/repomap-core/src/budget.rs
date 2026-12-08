//! Cancellation and resource budgets for long-running work.
//!
//! Every traversal and query runs with a [`Budget`]. When a limit is hit the
//! work stops and the result carries a [`Truncation`] so that callers can say
//! the result is incomplete instead of presenting it as whole.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// A cheaply clonable flag used to cancel background work.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    /// Creates a token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation. All clones observe it.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Returns true once cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Returns `Err(Cancelled)` when cancellation has been requested.
    pub fn check(&self) -> Result<(), Cancelled> {
        if self.is_cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Marker error returned when work stops because of cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("operation cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Limits for a bounded traversal or query.
#[derive(Debug, Clone)]
pub struct Budget {
    /// Maximum traversal depth (number of edges from the start).
    pub max_depth: u32,
    /// Maximum number of distinct nodes visited.
    pub max_nodes: usize,
    /// Maximum number of paths returned by path searches.
    pub max_paths: usize,
    /// Point in time after which work stops.
    pub deadline: Option<Instant>,
    /// Cancellation signal.
    pub cancel: CancellationToken,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_depth: 4,
            max_nodes: 5_000,
            max_paths: 10,
            deadline: None,
            cancel: CancellationToken::new(),
        }
    }
}

impl Budget {
    /// Sets the depth limit.
    pub fn with_depth(mut self, depth: u32) -> Self {
        self.max_depth = depth;
        self
    }

    /// Sets the node limit.
    pub fn with_nodes(mut self, nodes: usize) -> Self {
        self.max_nodes = nodes;
        self
    }

    /// Sets the path limit.
    pub fn with_paths(mut self, paths: usize) -> Self {
        self.max_paths = paths;
        self
    }

    /// Sets a time limit starting now.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.deadline = Some(Instant::now() + timeout);
        self
    }

    /// Uses the given cancellation token.
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Returns the reason work must stop now, if any, ignoring depth and node
    /// counts which callers check themselves.
    pub fn interrupted(&self) -> Option<Truncation> {
        if self.cancel.is_cancelled() {
            return Some(Truncation::Cancelled);
        }
        match self.deadline {
            Some(deadline) if Instant::now() >= deadline => Some(Truncation::Timeout),
            _ => None,
        }
    }
}

/// Why a result is incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Truncation {
    /// The depth limit was reached while more edges remained.
    Depth,
    /// The node limit was reached.
    Nodes,
    /// The path limit was reached.
    Paths,
    /// The time budget ran out.
    Timeout,
    /// The work was cancelled.
    Cancelled,
}

impl fmt::Display for Truncation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Depth => "depth limit reached",
            Self::Nodes => "node limit reached",
            Self::Paths => "path limit reached",
            Self::Timeout => "time limit reached",
            Self::Cancelled => "cancelled",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_is_shared_between_clones() {
        let token = CancellationToken::new();
        let clone = token.clone();
        assert!(token.check().is_ok());
        clone.cancel();
        assert!(token.is_cancelled());
        assert_eq!(token.check(), Err(Cancelled));
    }

    #[test]
    fn budget_reports_interruptions() {
        let budget = Budget::default();
        assert_eq!(budget.interrupted(), None);
        let expired = Budget::default().with_timeout(Duration::ZERO);
        assert_eq!(expired.interrupted(), Some(Truncation::Timeout));
        let cancelled = Budget::default();
        cancelled.cancel.cancel();
        assert_eq!(cancelled.interrupted(), Some(Truncation::Cancelled));
    }
}
