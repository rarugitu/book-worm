//! The snapshot queue and the thread that runs it.
//!
//! Every snapshot, requested by the app, asked for from InDesign or due on
//! the schedule, is a job for one project in one queue. One worker thread
//! takes the jobs in order and runs each to its end, so snapshots never run
//! at the same time and never block the runtime.
//!
//! A job that asks for exactly what a waiting job asks for is not queued
//! twice: a request joins the waiting job and gets its result. A scheduled
//! snapshot is dropped while one for the same project waits or runs.
//!
//! A `snapshot` request may name several projects. Its reply goes out when
//! the last of its jobs ends ([`Batch`]).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use bookworm_engine::{
    Engine, EngineError, Event, SnapshotReply, SnapshotRequest, SnapshotResult, TextSource, Trigger, WarningData,
};

use super::output::Output;

/// What became of a job handed to [`Queue::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    /// It waits its turn.
    Queued,
    /// The same snapshot already waits: the job joined it.
    Joined,
    /// A scheduled snapshot of the project already waits or runs.
    Dropped,
    /// The queue is closed: the engine is shutting down.
    Closed,
}

/// One project's snapshot, waiting or running.
pub struct Job {
    pub project: String,
    pub request: SnapshotRequest,
    /// The requests waiting for this result.
    waiters: Vec<Waiter>,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    /// The project and request of the job running now.
    running: Option<(String, SnapshotRequest)>,
    closed: bool,
}

/// The queue. Share it in an `Arc`.
#[derive(Default)]
pub struct Queue {
    state: Mutex<State>,
    wake: Condvar,
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a snapshot of a project, unless the same one waits already.
    /// `waiter`, if any, receives the result.
    pub fn push(&self, project: &str, request: SnapshotRequest, waiter: Option<Waiter>) -> Pushed {
        let mut state = self.lock();
        if state.closed {
            // Dropping the waiter answers its request.
            return Pushed::Closed;
        }
        if let Some(job) = state
            .jobs
            .iter_mut()
            .find(|job| job.project == project && job.request == request)
        {
            return match waiter {
                Some(waiter) => {
                    job.waiters.push(waiter);
                    Pushed::Joined
                }
                None => Pushed::Dropped,
            };
        }
        if is_scheduled(request.trigger) {
            let same = |(id, other): (&String, &SnapshotRequest)| id == project && is_scheduled(other.trigger);
            let waiting = state.jobs.iter().any(|job| same((&job.project, &job.request)));
            let running = state.running.as_ref().is_some_and(|(id, other)| same((id, other)));
            if waiting || running {
                return Pushed::Dropped;
            }
        }
        state.jobs.push_back(Job {
            project: project.to_string(),
            request,
            waiters: waiter.into_iter().collect(),
        });
        self.wake.notify_one();
        Pushed::Queued
    }

    /// True while a snapshot runs or waits.
    pub fn busy(&self) -> bool {
        let state = self.lock();
        state.running.is_some() || !state.jobs.is_empty()
    }

    /// Stops taking jobs and drops those that wait: their requests are
    /// answered with an error. The running job, if any, goes on.
    pub fn close(&self) {
        let abandoned: Vec<Job> = {
            let mut state = self.lock();
            state.closed = true;
            self.wake.notify_all();
            state.jobs.drain(..).collect()
        };
        drop(abandoned);
    }

    /// The next job, marked as running; None once the queue is closed.
    fn next(&self) -> Option<Job> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some(job) = state.jobs.pop_front() {
                state.running = Some((job.project.clone(), job.request.clone()));
                return Some(job);
            }
            state = self.wake.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn finished(&self) {
        self.lock().running = None;
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn is_scheduled(trigger: Trigger) -> bool {
    trigger != Trigger::Request
}

/// Starts the thread that runs the queue's jobs, one at a time. It ends
/// when the queue is closed and the running job, if any, is done.
pub fn start_worker(
    engine: Arc<Engine>,
    queue: Arc<Queue>,
    source: Arc<dyn TextSource>,
    out: Output,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("snapshots".into())
        .spawn(move || {
            while let Some(job) = queue.next() {
                let result = run(&engine, &job, source.as_ref(), &out);
                queue.finished();
                for waiter in job.waiters {
                    waiter.finish(result.clone());
                }
            }
        })
        .unwrap_or_else(|error| panic!("cannot start the snapshot thread: {error}"))
}

/// Runs one job. A failure is reported in the result, and as a warning when
/// no request waits for it.
fn run(engine: &Engine, job: &Job, source: &dyn TextSource, out: &Output) -> SnapshotResult {
    let ran = catch_unwind(AssertUnwindSafe(|| {
        engine.snapshot_project(&job.project, &job.request, source, &mut |event| out.event(&event))
    }));
    let error = match ran {
        Ok(Ok(result)) => return result,
        Ok(Err(error)) => error.message,
        Err(panic) => {
            let why = panic
                .downcast_ref::<&str>()
                .map(|text| text.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            format!("The snapshot stopped unexpectedly: {why}")
        }
    };
    if job.waiters.is_empty() {
        out.event(&Event::Warning(WarningData {
            project: Some(job.project.clone()),
            message: error.clone(),
        }));
    }
    failed(&job.project, error)
}

/// The result of a snapshot that could not run.
fn failed(project: &str, error: String) -> SnapshotResult {
    SnapshotResult {
        project: project.to_string(),
        snapshot: None,
        unchanged: false,
        files: 0,
        changed: 0,
        text_pending: 0,
        pushed: None,
        warnings: Vec::new(),
        error: Some(error),
    }
}

// ---------------------------------------------------------------------------
// Replies

/// A `snapshot` request: its reply goes out once every project's result is
/// in, or as an error if any of its jobs is abandoned.
pub struct Batch {
    id: String,
    out: Output,
    state: Mutex<BatchState>,
}

struct BatchState {
    results: Vec<Option<SnapshotResult>>,
    answered: bool,
}

impl Batch {
    /// A request with this ID, waiting for `count` results.
    pub fn new(id: &str, out: Output, count: usize) -> Arc<Batch> {
        Arc::new(Batch {
            id: id.to_string(),
            out,
            state: Mutex::new(BatchState {
                results: vec![None; count],
                answered: false,
            }),
        })
    }

    /// The waiter for one of the request's results.
    pub fn waiter(self: &Arc<Self>, slot: usize) -> Waiter {
        Waiter {
            batch: Some(Arc::clone(self)),
            slot,
        }
    }

    fn fill(&self, slot: usize, result: SnapshotResult) {
        let mut state = self.lock();
        if state.answered {
            return;
        }
        if let Some(place) = state.results.get_mut(slot) {
            *place = Some(result);
        }
        if state.results.iter().all(Option::is_some) {
            state.answered = true;
            let results = state.results.iter_mut().filter_map(Option::take).collect();
            self.out.result(&self.id, &SnapshotReply { results });
        }
    }

    fn abandon(&self) {
        let mut state = self.lock();
        if !state.answered {
            state.answered = true;
            self.out.error(
                &self.id,
                &EngineError::failed("BookWorm is shutting down; the snapshot was not taken"),
            );
        }
    }

    fn lock(&self) -> MutexGuard<'_, BatchState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Where one job's result goes. Dropped without a result, it answers its
/// request with an error.
pub struct Waiter {
    batch: Option<Arc<Batch>>,
    slot: usize,
}

impl Waiter {
    fn finish(mut self, result: SnapshotResult) {
        if let Some(batch) = self.batch.take() {
            batch.fill(self.slot, result);
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if let Some(batch) = self.batch.take() {
            batch.abandon();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(trigger: Trigger, label: Option<&str>) -> SnapshotRequest {
        SnapshotRequest {
            trigger,
            label: label.map(str::to_string),
            note: None,
        }
    }

    #[test]
    fn duplicates_join_or_are_dropped() {
        let queue = Queue::new();
        let out = Output::discard();
        let batch = Batch::new("r1", out, 2);
        let asked = request(Trigger::Request, None);
        assert!(!queue.busy());
        assert_eq!(queue.push("a", asked.clone(), Some(batch.waiter(0))), Pushed::Queued);
        assert!(queue.busy());
        assert_eq!(queue.push("a", asked.clone(), Some(batch.waiter(1))), Pushed::Joined);
        assert_eq!(queue.push("a", asked.clone(), None), Pushed::Dropped);
        // A different label is a different snapshot.
        assert_eq!(
            queue.push("a", request(Trigger::Request, Some("Sent")), None),
            Pushed::Queued
        );
        assert_eq!(queue.push("a", request(Trigger::Daily, None), None), Pushed::Queued);
        assert_eq!(queue.push("a", request(Trigger::CatchUp, None), None), Pushed::Dropped);
        assert_eq!(queue.push("b", request(Trigger::CatchUp, None), None), Pushed::Queued);

        let first = queue.next().expect("a job");
        assert_eq!((first.project.as_str(), first.waiters.len()), ("a", 2));
        // Asked again while it runs: queued again, as the files may have
        // changed since it began.
        assert_eq!(queue.push("a", asked.clone(), None), Pushed::Queued);
        queue.finished();

        queue.close();
        assert!(queue.next().is_none());
        assert_eq!(queue.push("c", asked, None), Pushed::Closed);
    }

    #[test]
    fn a_running_scheduled_snapshot_is_not_queued_again() {
        let queue = Queue::new();
        assert_eq!(queue.push("a", request(Trigger::CatchUp, None), None), Pushed::Queued);
        let _job = queue.next().expect("a job");
        assert_eq!(queue.push("a", request(Trigger::Daily, None), None), Pushed::Dropped);
        queue.finished();
        assert!(!queue.busy());
        assert_eq!(queue.push("a", request(Trigger::Daily, None), None), Pushed::Queued);
    }
}
