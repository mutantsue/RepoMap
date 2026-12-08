//! Command implementations: translate arguments into engine calls and
//! engine results into reports.

pub mod cache;
pub mod context;
pub mod diff;
pub mod doctor;
pub mod export;
pub mod flow;
pub mod graph;
pub mod impact;
pub mod index;
pub mod info;
pub mod metrics;
pub mod scan;
pub mod search;
pub mod snapshot;
pub mod watch;

use std::path::Path;

use anyhow::Result;
use repomap_core::Config;
use repomap_engine::Engine;

use crate::args::GlobalArgs;

/// Loads configuration for a project and applies command-line overrides.
pub fn load_config(engine: &Engine, root: Option<&Path>, global: &GlobalArgs) -> Result<Config> {
    let (mut config, sources) = engine.load_config(root, global.config.as_deref())?;
    for source in sources {
        tracing::debug!(file = %source.display(), "loaded configuration");
    }
    if let Some(threads) = global.threads {
        config.analysis.threads = threads;
    }
    Ok(config)
}
