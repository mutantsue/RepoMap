//! The `repomap-desktop` executable.

// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use repomap_engine::Engine;

use std::path::PathBuf;

const USAGE: &str =
    "usage: repomap-desktop [--smoke-test [PROJECT] | --screenshots DIR PROJECT [FOCUS]]";

fn main() -> eframe::Result {
    let engine = match Engine::from_env() {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    };
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        None => repomap_desktop::run(engine),
        Some(flag) if flag == "--smoke-test" => {
            // Opens the window, indexes the project, shows its graph, and
            // exits 0 when every step finished (used by release checks).
            let project = args.next().map(PathBuf::from);
            if repomap_desktop::smoke_test(engine, project)? {
                println!("smoke test passed");
                Ok(())
            } else {
                eprintln!("error: smoke test did not finish");
                std::process::exit(1);
            }
        }
        Some(flag) if flag == "--screenshots" => {
            // Saves a PNG of each main view, with FOCUS (a qualified name)
            // selected, for the documentation.
            let (Some(dir), Some(project)) = (args.next(), args.next()) else {
                eprintln!("error: --screenshots needs DIR and PROJECT\n{USAGE}");
                std::process::exit(2);
            };
            let focus = args.next().map(|f| f.to_string_lossy().into_owned());
            if repomap_desktop::screenshots(engine, project.into(), dir.clone().into(), focus)? {
                println!("screenshots saved to {}", PathBuf::from(dir).display());
                Ok(())
            } else {
                eprintln!("error: screenshots were not all saved");
                std::process::exit(1);
            }
        }
        Some(flag) if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        Some(flag) if flag == "--version" || flag == "-V" => {
            println!("repomap-desktop {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => {
            eprintln!(
                "error: unexpected argument {}\n{USAGE}",
                other.to_string_lossy()
            );
            std::process::exit(2);
        }
    }
}
