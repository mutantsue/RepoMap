//! File watching end to end (FR-17, AT-12): debounced updates after edits,
//! excluded paths ignored, configuration changes validated and applied.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use repomap_core::{AppDirs, CancellationToken};
use repomap_engine::{Engine, WatchEvent, WatchOptions};

const WAIT: Duration = Duration::from_secs(20);

fn config(root: &Path, extra: &str) {
    fs::write(
        root.join("repomap.toml"),
        format!("[watch]\ndebounce_ms = 100\nmax_wait_ms = 1000\n{extra}"),
    )
    .unwrap();
}

/// Waits for the next event matching `want`, skipping others.
fn next(events: &mpsc::Receiver<WatchEvent>, want: impl Fn(&WatchEvent) -> bool) -> WatchEvent {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let event = events.recv_timeout(left).expect("expected watch event");
        if want(&event) {
            return event;
        }
    }
}

fn updated(event: &WatchEvent) -> bool {
    matches!(event, WatchEvent::Updated { .. })
}

#[test]
fn watcher_updates_after_edits_and_validates_configuration() {
    let src = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let root = repomap_core::paths::canonical_root(src.path()).unwrap();
    fs::write(root.join("app.py"), "def run():\n    return 1\n").unwrap();
    config(&root, "");
    let engine = Engine::with_dirs(AppDirs::new(data.path(), data.path()));

    let cancel = CancellationToken::new();
    let (sender, events) = mpsc::channel();
    let worker = {
        let (engine, root, cancel) = (engine.clone(), root.clone(), cancel.clone());
        thread::spawn(move || {
            let options = WatchOptions {
                initial_update: true,
                ..WatchOptions::default()
            };
            engine.watch(&root, &options, &cancel, &mut |event| {
                let _ = sender.send(event);
            })
        })
    };

    // Started, then the initial update indexes the project.
    match next(&events, |e| matches!(e, WatchEvent::Started { .. })) {
        WatchEvent::Started { debounce_ms, .. } => assert_eq!(debounce_ms, 100),
        _ => unreachable!(),
    }
    let WatchEvent::Updated { report } = next(&events, updated) else {
        unreachable!()
    };
    assert_eq!(report.files, 2);
    let first = report.snapshot;

    // An edit produces one incremental update that sees the change.
    fs::write(
        root.join("app.py"),
        "def run():\n    return helper()\n\n\ndef helper():\n    return 2\n",
    )
    .unwrap();
    // (Some platforms deliver late events for earlier writes; wait for the
    // update that saw the edit.)
    next(
        &events,
        |e| matches!(e, WatchEvent::Changed { paths, .. } if paths.contains(&"app.py".to_owned())),
    );
    let WatchEvent::Updated { report } = next(&events, |e| {
        matches!(e, WatchEvent::Updated { report }
            if report.incremental.as_ref().is_some_and(|s| s.modified == 1))
    }) else {
        unreachable!()
    };
    assert!(report.snapshot > first);

    // Build output is excluded and does not wake the watcher.
    fs::create_dir_all(root.join("target")).unwrap();
    fs::write(root.join("target/out.py"), "x = 1\n").unwrap();
    thread::sleep(Duration::from_millis(600));
    let late: Vec<WatchEvent> = events.try_iter().collect();
    assert!(
        late.iter()
            .all(|e| !matches!(e, WatchEvent::Changed { paths, .. }
            if paths.iter().any(|p| p.starts_with("target")))),
        "excluded paths must not be reported: {late:?}"
    );

    // An invalid configuration is rejected and the old one kept.
    fs::write(root.join("repomap.toml"), "[watch]\ndebounce_ms = 0\n").unwrap();
    match next(&events, |e| matches!(e, WatchEvent::ConfigRejected { .. })) {
        WatchEvent::ConfigRejected { message } => {
            assert!(message.contains("debounce_ms"), "{message}");
        }
        _ => unreachable!(),
    }
    // A valid change is applied: excluding `app.py` drops it from the index.
    // (The list replaces the defaults, so `target/**` is restated.)
    config(&root, "[scan]\nexclude = [\"app.py\", \"target/**\"]\n");
    next(&events, |e| matches!(e, WatchEvent::ConfigReloaded { .. }));
    next(
        &events,
        |e| matches!(e, WatchEvent::Updated { report } if report.files == 1),
    );

    cancel.cancel();
    worker.join().unwrap().unwrap();
}
