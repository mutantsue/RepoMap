//! Background task queue.
//!
//! Engine work (indexing, loading a project) runs on worker threads so the
//! interface never blocks. Each task gets a [`TaskContext`] carrying a
//! cancellation token and a progress reporter. The interface thread calls
//! [`TaskQueue::poll`] once per frame to collect finished results; workers
//! wake the interface through a callback when something changes.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use repomap_core::CancellationToken;

/// Identifier of a submitted task.
pub type TaskId = u64;

/// How long a finished task stays visible in the task bar.
pub const FINISHED_VISIBLE: Duration = Duration::from_secs(6);

/// Callback that asks the interface to redraw.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Progress of a running task.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskProgress {
    /// Human-readable stage.
    pub stage: String,
    /// Completed fraction in `0.0..=1.0`, when known.
    pub fraction: Option<f32>,
}

/// Lifecycle state of a task.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskState {
    /// Still running.
    Running(TaskProgress),
    /// Finished successfully.
    Done,
    /// Failed with a message.
    Failed(String),
    /// Stopped because cancellation was requested.
    Cancelled,
}

impl TaskState {
    /// Returns true while the task is still running.
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running(_))
    }
}

/// A task as shown in the task bar.
#[derive(Debug, Clone)]
pub struct TaskInfo {
    /// Task id.
    pub id: TaskId,
    /// Short description.
    pub title: String,
    /// Current state.
    pub state: TaskState,
    /// Submission time.
    pub started: Instant,
    /// Completion time, once finished.
    pub finished: Option<Instant>,
    /// Quiet tasks (interactive queries) leave the list as soon as they
    /// finish instead of lingering as "done".
    pub quiet: bool,
    cancel: CancellationToken,
}

impl TaskInfo {
    /// Requests cancellation of a running task.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Returns true once cancellation has been requested.
    pub fn cancel_requested(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

/// Handle given to the worker of a task.
pub struct TaskContext {
    id: TaskId,
    cancel: CancellationToken,
    sender: Sender<Message>,
    waker: Waker,
}

impl TaskContext {
    /// Token observed by engine calls to stop early.
    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    /// Reports a new stage and an optional completed fraction.
    pub fn progress(&self, stage: impl Into<String>, fraction: Option<f32>) {
        let progress = TaskProgress {
            stage: stage.into(),
            fraction: fraction.map(|value| value.clamp(0.0, 1.0)),
        };
        if self.sender.send(Message(self.id, progress)).is_ok() {
            (self.waker)();
        }
    }
}

/// Result of a worker: a value, a failure message, or cancellation.
pub enum Outcome<T> {
    /// Finished with a value.
    Done(T),
    /// Failed.
    Failed(String),
    /// Cancelled before finishing.
    Cancelled,
}

struct Message(TaskId, TaskProgress);

/// Runs tasks on worker threads and tracks their state.
pub struct TaskQueue<T> {
    next_id: TaskId,
    tasks: Vec<TaskInfo>,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    results: Receiver<(TaskId, Outcome<T>)>,
    result_sender: Sender<(TaskId, Outcome<T>)>,
    waker: Waker,
}

impl<T: Send + 'static> TaskQueue<T> {
    /// Creates a queue that calls `waker` whenever a worker reports.
    pub fn new(waker: Waker) -> Self {
        let (sender, receiver) = mpsc::channel();
        let (result_sender, results) = mpsc::channel();
        Self {
            next_id: 1,
            tasks: Vec::new(),
            sender,
            receiver,
            results,
            result_sender,
            waker,
        }
    }

    /// Starts `work` on a new thread and returns its id.
    pub fn spawn<F>(&mut self, title: impl Into<String>, work: F) -> TaskId
    where
        F: FnOnce(&TaskContext) -> Outcome<T> + Send + 'static,
    {
        self.start(title.into(), false, work)
    }

    /// Like [`Self::spawn`], for short interactive queries: the task is
    /// dropped from the list as soon as it finishes.
    pub fn spawn_quiet<F>(&mut self, title: impl Into<String>, work: F) -> TaskId
    where
        F: FnOnce(&TaskContext) -> Outcome<T> + Send + 'static,
    {
        self.start(title.into(), true, work)
    }

    fn start<F>(&mut self, title: String, quiet: bool, work: F) -> TaskId
    where
        F: FnOnce(&TaskContext) -> Outcome<T> + Send + 'static,
    {
        let id = self.next_id;
        self.next_id += 1;
        let cancel = CancellationToken::new();
        self.tasks.push(TaskInfo {
            id,
            title,
            state: TaskState::Running(TaskProgress {
                stage: "Starting".to_owned(),
                fraction: None,
            }),
            started: Instant::now(),
            finished: None,
            quiet,
            cancel: cancel.clone(),
        });
        let context = TaskContext {
            id,
            cancel,
            sender: self.sender.clone(),
            waker: Arc::clone(&self.waker),
        };
        let results = self.result_sender.clone();
        let spawned = thread::Builder::new()
            .name(format!("repomap-task-{id}"))
            .spawn(move || {
                let outcome = work(&context);
                let outcome = if context.cancel.is_cancelled() {
                    match outcome {
                        Outcome::Done(value) => Outcome::Done(value),
                        _ => Outcome::Cancelled,
                    }
                } else {
                    outcome
                };
                let _ = results.send((id, outcome));
                (context.waker)();
            });
        if let Err(error) = spawned {
            let _ = self.result_sender.send((
                id,
                Outcome::Failed(format!("could not start a worker thread: {error}")),
            ));
        }
        id
    }

    /// Applies worker reports and returns results of tasks that finished
    /// since the last call. Finished tasks fade out of the list after
    /// [`FINISHED_VISIBLE`].
    pub fn poll(&mut self) -> Vec<(TaskId, Result<T, TaskState>)> {
        while let Ok(Message(id, progress)) = self.receiver.try_recv() {
            if let Some(task) = self.task_mut(id)
                && task.state.is_running()
            {
                task.state = TaskState::Running(progress);
            }
        }
        let mut finished = Vec::new();
        while let Ok((id, outcome)) = self.results.try_recv() {
            let (state, result) = match outcome {
                Outcome::Done(value) => (TaskState::Done, Ok(value)),
                Outcome::Failed(message) => {
                    let state = TaskState::Failed(message);
                    (state.clone(), Err(state))
                }
                Outcome::Cancelled => (TaskState::Cancelled, Err(TaskState::Cancelled)),
            };
            if let Some(task) = self.task_mut(id) {
                task.state = state;
                task.finished = Some(Instant::now());
            }
            finished.push((id, result));
        }
        let now = Instant::now();
        self.tasks.retain(|task| match task.finished {
            None => true,
            Some(_) if task.quiet => false,
            Some(at) => now.duration_since(at) < FINISHED_VISIBLE,
        });
        finished
    }

    /// Tasks currently listed, oldest first.
    pub fn tasks(&self) -> &[TaskInfo] {
        &self.tasks
    }

    /// Returns true while any task is running.
    pub fn busy(&self) -> bool {
        self.tasks.iter().any(|task| task.state.is_running())
    }

    /// Returns true while any task other than `except` is running.
    pub fn busy_except(&self, except: Option<TaskId>) -> bool {
        self.tasks
            .iter()
            .any(|task| task.state.is_running() && Some(task.id) != except)
    }

    /// Requests cancellation of every running task other than `except`.
    pub fn cancel_all_except(&self, except: Option<TaskId>) {
        for task in self
            .tasks
            .iter()
            .filter(|task| task.state.is_running() && Some(task.id) != except)
        {
            task.cancel();
        }
    }

    /// Requests cancellation of one task.
    pub fn cancel(&self, id: TaskId) {
        if let Some(task) = self.tasks.iter().find(|task| task.id == id) {
            task.cancel();
        }
    }

    /// Requests cancellation of every running task.
    pub fn cancel_all(&self) {
        for task in self.tasks.iter().filter(|task| task.state.is_running()) {
            task.cancel();
        }
    }

    fn task_mut(&mut self, id: TaskId) -> Option<&mut TaskInfo> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }
}

impl<T> Drop for TaskQueue<T> {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn wait_for<T: Send + 'static>(
        queue: &mut TaskQueue<T>,
        count: usize,
    ) -> Vec<(TaskId, Result<T, TaskState>)> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut all = Vec::new();
        while all.len() < count {
            assert!(Instant::now() < deadline, "tasks did not finish");
            all.extend(queue.poll());
            thread::sleep(Duration::from_millis(5));
        }
        all
    }

    #[test]
    fn runs_tasks_and_reports_results() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let mut queue = TaskQueue::new(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        let ok = queue.spawn("ok", |context| {
            context.progress("Halfway", Some(0.5));
            Outcome::Done(7)
        });
        let failed = queue.spawn("failed", |_| Outcome::Failed("boom".to_owned()));
        let results = wait_for(&mut queue, 2);
        assert!(results.contains(&(ok, Ok(7))));
        assert!(results.contains(&(failed, Err(TaskState::Failed("boom".to_owned())))));
        assert!(!queue.busy());
        assert!(wakes.load(Ordering::Relaxed) >= 2);
        let states: Vec<_> = queue.tasks().iter().map(|task| &task.state).collect();
        assert!(states.contains(&&TaskState::Done));
    }

    #[test]
    fn quiet_tasks_leave_the_list_when_done() {
        let mut queue = TaskQueue::new(Arc::new(|| {}));
        let id = queue.spawn_quiet("query", |_| Outcome::Done(1));
        assert!(queue.tasks()[0].quiet);
        assert_eq!(wait_for(&mut queue, 1), [(id, Ok(1))]);
        assert!(queue.tasks().is_empty());
    }

    #[test]
    fn cancellation_reaches_the_worker() {
        let mut queue = TaskQueue::new(Arc::new(|| {}));
        let (started_tx, started_rx) = mpsc::channel();
        let id = queue.spawn("long", move |context| {
            started_tx.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if context.cancel_token().is_cancelled() {
                    return Outcome::Failed("stopped".to_owned());
                }
                context.progress("Working", None);
                thread::sleep(Duration::from_millis(2));
            }
            Outcome::Done(())
        });
        started_rx.recv().unwrap();
        queue.poll();
        assert!(queue.busy());
        assert!(matches!(
            &queue.tasks()[0].state,
            TaskState::Running(progress) if progress.stage == "Working" || progress.stage == "Starting"
        ));
        queue.cancel(id);
        assert!(queue.tasks()[0].cancel_requested());
        let results = wait_for(&mut queue, 1);
        assert_eq!(results, [(id, Err(TaskState::Cancelled))]);
        assert_eq!(queue.tasks()[0].state, TaskState::Cancelled);
    }
}
