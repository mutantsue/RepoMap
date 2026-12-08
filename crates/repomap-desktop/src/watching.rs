//! Live updates: the open project is watched for file changes and its index
//! updated in the background, as `repomap watch` does.
//!
//! The watcher runs as one long-lived task. It is not "busy" work: it does
//! not keep the interface repainting, `Esc` does not cancel it, and it does
//! not block opening or indexing. Its events arrive on a channel; every
//! published snapshot reloads the project, which refreshes the views.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use repomap_engine::{WatchEvent, WatchOptions};

use crate::app::{App, Job, Notice};
use crate::display;
use crate::tasks::{Outcome, TaskId};

/// A running watcher.
#[derive(Debug)]
pub struct Watcher {
    /// Its task.
    pub task: TaskId,
    /// Project it watches.
    pub root: std::path::PathBuf,
    /// Events from the watcher thread.
    pub events: Receiver<WatchEvent>,
    /// Whether the watcher has subscribed to file events: edits made
    /// before then are picked up by the next change, not on their own.
    pub started: bool,
    /// Snapshots published while watching.
    pub updates: usize,
}

impl App {
    /// Returns true while the open project is watched.
    pub fn watching(&self) -> bool {
        self.watcher.is_some()
    }

    /// Turns watching on or off and remembers the choice.
    pub fn set_watching(&mut self, on: bool) {
        self.settings.watch = on;
        self.settings_dirty = true;
        if on {
            self.start_watching();
        } else {
            self.stop_watching();
        }
    }

    /// Starts watching the open project, unless it already is.
    pub(crate) fn start_watching(&mut self) {
        let Some((root, name)) = self.project.as_ref().map(|p| (p.root.clone(), p.name())) else {
            return;
        };
        if self
            .watcher
            .as_ref()
            .is_some_and(|watcher| watcher.root == root)
        {
            return;
        }
        self.stop_watching();
        let (sender, events) = mpsc::channel();
        let engine = self.engine.clone();
        let waker = Arc::clone(&self.waker);
        let title = format!("Watching {name}");
        let watched = root.clone();
        let task = self.tasks.spawn(title, move |context| {
            context.progress("waiting for changes", None);
            let options = WatchOptions::default();
            let result = engine.watch(&root, &options, context.cancel_token(), &mut |event| {
                match &event {
                    WatchEvent::Changed { paths, more, .. } => {
                        let count = paths.len() + more;
                        context.progress(format!("updating ({count} changed)"), None);
                    }
                    WatchEvent::Updated { report } => context.progress(
                        format!("updated to snapshot #{}; waiting", report.snapshot),
                        None,
                    ),
                    WatchEvent::Failed { .. } => {
                        context.progress("update failed; waiting", None);
                    }
                    _ => {}
                }
                let _ = sender.send(event);
                waker();
            });
            match result {
                Ok(()) if context.cancel_token().is_cancelled() => Outcome::Cancelled,
                Ok(()) => Outcome::Done(Job::Watched),
                Err(err) => Outcome::Failed(err.to_string()),
            }
        });
        self.watcher = Some(Watcher {
            task,
            root: watched,
            events,
            started: false,
            updates: 0,
        });
    }

    /// Stops watching.
    pub(crate) fn stop_watching(&mut self) {
        if let Some(watcher) = self.watcher.take() {
            self.tasks.cancel(watcher.task);
        }
    }

    /// The watcher's task, so that it can be left out of "busy".
    pub(crate) fn watch_task(&self) -> Option<TaskId> {
        self.watcher.as_ref().map(|watcher| watcher.task)
    }

    /// Handles events from the watcher.
    pub(crate) fn collect_watch(&mut self) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        let mut refresh = false;
        let mut notice = None;
        for event in watcher.events.try_iter() {
            match event {
                WatchEvent::Started { .. } => watcher.started = true,
                WatchEvent::Updated { report } if report.current => {
                    watcher.updates += 1;
                    refresh = true;
                }
                WatchEvent::ConfigRejected { message } => {
                    notice = Some(Notice {
                        error: true,
                        text: format!("repomap.toml was not applied: {message}"),
                    });
                }
                WatchEvent::ConfigReloaded { .. } => {
                    notice = Some(Notice {
                        error: false,
                        text: "Configuration reloaded.".to_owned(),
                    });
                }
                WatchEvent::Failed { message, kind } if kind != "locked" => {
                    notice = Some(Notice {
                        error: true,
                        text: format!("Automatic update failed: {message}"),
                    });
                }
                _ => {}
            }
        }
        if refresh {
            self.refresh_project();
        }
        if let Some(notice) = notice {
            self.notice = Some(notice);
        }
    }

    /// A short status for the overview.
    pub(crate) fn watch_status(&self) -> String {
        match &self.watcher {
            None => "off".to_owned(),
            Some(watcher) if !watcher.started => "starting".to_owned(),
            Some(watcher) => {
                let task = self.tasks.tasks().iter().find(|t| t.id == watcher.task);
                let since = task.map(|t| t.started.elapsed()).unwrap_or_default();
                let started = display::now_ms() - i64::try_from(since.as_millis()).unwrap_or(0);
                format!(
                    "on since {}, {} updates",
                    display::age(started, display::now_ms()),
                    watcher.updates
                )
            }
        }
    }
}
