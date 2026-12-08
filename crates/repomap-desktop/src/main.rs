//! The `repomap-desktop` executable.

// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use repomap_engine::Engine;

fn main() -> eframe::Result {
    let engine = match Engine::from_env() {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    };
    repomap_desktop::run(engine)
}
