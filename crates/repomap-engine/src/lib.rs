//! Application services shared by every RepoMap front end.
//!
//! The CLI, the desktop app, and any future integration (such as an MCP
//! server over stdio) call this crate instead of the lower layers directly.
//! It owns project lifecycle, background tasks with progress and
//! cancellation, the query API, the AI context builder, exporters, and file
//! watching. See ADR-0002 for why this crate exists.
