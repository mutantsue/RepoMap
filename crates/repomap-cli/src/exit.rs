//! Process exit codes (see docs/cli.md).

use repomap_engine::ErrorKind;

/// Success.
pub const OK: u8 = 0;
/// Runtime error (I/O, database, Git).
pub const RUNTIME: u8 = 1;
/// Usage error.
pub const USAGE: u8 = 2;
/// Completed with truncated or partial results.
pub const PARTIAL: u8 = 3;
/// Project is locked by another writer.
pub const LOCKED: u8 = 4;
/// Project has not been indexed yet.
pub const NOT_INDEXED: u8 = 5;
/// Cancelled by the user.
pub const CANCELLED: u8 = 130;

/// Exit code for a successful command whose result may be truncated.
pub const fn completed(truncated: bool) -> u8 {
    if truncated { PARTIAL } else { OK }
}

/// Exit code for an engine error.
pub fn for_error(err: &anyhow::Error) -> u8 {
    match err
        .downcast_ref::<repomap_engine::Error>()
        .map(repomap_engine::Error::kind)
    {
        Some(ErrorKind::Usage) => USAGE,
        Some(ErrorKind::Locked) => LOCKED,
        Some(ErrorKind::NotIndexed) => NOT_INDEXED,
        Some(ErrorKind::Cancelled) => CANCELLED,
        Some(ErrorKind::Runtime) | None => RUNTIME,
    }
}
