//! `bookworm engine`: the stdio host the Mac app runs as a helper process
//! (`prd/engine-protocol.md`).
//!
//! It joins the engine library (`bookworm-engine`) and the plugin link
//! (`bookworm-link`), and serves the app over JSON lines:
//!
//! - **Start.** Resolve the data folder and take its lock (a held lock is
//!   a `fatal` event and exit code 3), open the engine, start the link with
//!   `<data>/link.json`, and send `ready` before anything else.
//! - **Threads.** A thread reads standard input ([`input`]); a thread
//!   writes standard output ([`output`]); a thread runs snapshots from one
//!   queue ([`queue`]). The tokio runtime runs the link, the dispatcher, the
//!   schedule and the forwarding of the link's events. Other requests run
//!   on the runtime's blocking threads, one at a time, in order.
//! - **Text.** The plugin ([`plugin::PluginSource`]), else the converter,
//!   else text pending.
//! - **Stop.** At the end of input or on `shutdown`: stop the schedule,
//!   abandon queued snapshots, shut the link down, let a running snapshot
//!   finish, release the lock and exit with code 0. SIGTERM and SIGINT do
//!   the same without waiting for a running snapshot; the store is
//!   crash-safe, so the abandoned snapshot leaves no trace.

mod input;
mod output;
mod plugin;
mod queue;

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bookworm_engine::{
    ConverterSource, DataDir, Engine, EngineError, EngineLock, EngineOptions, Event, LockError, ProjectStatus, Request,
    SnapshotParams, SnapshotReply, SnapshotRequest, TextChain, TextSource, Trigger, resolve_data_dir,
};
use bookworm_link::{Link, LinkConfig, LinkEvent};
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio::task::JoinHandle as TaskHandle;

use input::Input;
use output::Output;
use queue::{Batch, Pushed, Queue};

/// Exit code when another engine holds the data folder's lock.
pub const EXIT_LOCKED: i32 = 3;
/// Exit code when the engine cannot start for another reason.
pub const EXIT_FAILED: i32 = 1;

/// How often the schedule is checked.
const SCHEDULE_EVERY: Duration = Duration::from_secs(60);

/// `bookworm engine`'s options.
#[derive(clap::Args, Debug)]
pub struct EngineArgs {
    /// The data folder. Defaults to BOOKWORM_DATA_DIR, then to
    /// ~/Library/Application Support/BookWorm on macOS and
    /// $XDG_DATA_HOME/bookworm or ~/.local/share/bookworm elsewhere.
    #[arg(long, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// For tests: a port for the plugin link instead of the plugin's own;
    /// repeat for more, the first free one wins, 0 picks any.
    #[arg(long = "link-port", value_name = "PORT", hide = true)]
    pub link_ports: Vec<u16>,
    /// For tests: run without the plugin link.
    #[arg(long, hide = true)]
    pub no_link: bool,
    /// For tests: never take scheduled snapshots.
    #[arg(long, hide = true)]
    pub no_schedule: bool,
    /// For tests: how long the plugin may take over one export, in
    /// seconds.
    #[arg(long, value_name = "SECONDS", hide = true)]
    pub plugin_timeout: Option<u64>,
}

/// A log line for people, on standard error.
pub fn log(line: &str) {
    eprintln!("bookworm engine: {line}");
}

/// Runs the engine until it is told to stop, then exits the process.
pub fn run(args: EngineArgs) -> ! {
    let out = Output::start();
    let fail = |code: i32, message: String| -> ! {
        log(&message);
        out.event(&Event::fatal(message));
        out.flush(Duration::from_secs(5));
        std::process::exit(code)
    };

    let Some(root) = resolve_data_dir(args.data_dir.as_deref()) else {
        fail(
            EXIT_FAILED,
            "No data folder: pass --data-dir, set BOOKWORM_DATA_DIR, or set HOME".into(),
        );
    };
    let data = match open_data_dir(&root) {
        Ok(data) => data,
        Err(error) => fail(EXIT_FAILED, error.message),
    };
    let lock = match data.lock() {
        Ok(lock) => lock,
        Err(error @ LockError::Held(_)) => fail(EXIT_LOCKED, error.to_string()),
        Err(error) => fail(EXIT_FAILED, error.to_string()),
    };
    let engine = match Engine::open(data, EngineOptions::default()) {
        Ok(engine) => Arc::new(engine),
        Err(error) => fail(EXIT_FAILED, format!("Cannot open the engine: {}", error.message)),
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("engine")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => fail(EXIT_FAILED, format!("Cannot start the engine's runtime: {error}")),
    };
    runtime.block_on(serve(args, engine, out, lock));
    // `serve` ends the process itself.
    std::process::exit(0)
}

/// Opens the data folder. A path with `..` in it is resolved, since the
/// plugin refuses a staging folder with `..` in its path.
fn open_data_dir(root: &Path) -> Result<DataDir, EngineError> {
    let data = DataDir::open(root)?;
    if !data.root().components().any(|part| part == Component::ParentDir) {
        return Ok(data);
    }
    let resolved = std::fs::canonicalize(data.root())
        .map_err(|e| EngineError::failed(format!("Cannot resolve the data folder {}: {e}", root.display())))?;
    DataDir::open(resolved)
}

/// What every task of the host shares.
struct Host {
    engine: Arc<Engine>,
    out: Output,
    queue: Arc<Queue>,
    link: Option<Link>,
    /// The snapshot thread, until shutdown joins it.
    worker: Mutex<Option<JoinHandle<()>>>,
    /// The schedule and the link's events, stopped at shutdown.
    tasks: Mutex<Vec<TaskHandle<()>>>,
    /// The data folder's lock, released at shutdown.
    lock: Mutex<Option<EngineLock>>,
    /// Held by the one shutdown that runs.
    stopping: tokio::sync::Mutex<()>,
}

/// Whether to go on reading requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    Stop,
}

async fn serve(args: EngineArgs, engine: Arc<Engine>, out: Output, lock: EngineLock) {
    let data = engine.data_dir().clone();
    let mut link_error = None;
    let link = if args.no_link {
        None
    } else {
        let mut config = LinkConfig::new(data.root().join("link.json"), data.staging());
        if !args.link_ports.is_empty() {
            config.ports = args.link_ports.clone();
        }
        config.agent_version = format!("bookworm engine {}", bookworm_engine::ENGINE_VERSION);
        config.log = Some(Arc::new(|line: &str| log(&format!("link: {line}"))));
        match Link::start(config).await {
            Ok(link) => Some(link),
            Err(error) => {
                link_error = Some(error.to_string());
                None
            }
        }
    };
    // Subscribed before `ready`, so no connection is missed.
    let link_events = link.as_ref().map(Link::subscribe);
    // Likewise the signals: a SIGTERM sent as soon as `ready` arrives must
    // not meet the default action, which kills the engine at once.
    let signalled = listen_for_signals();

    out.event(&engine.ready_event());
    if let Some(error) = link_error {
        let message = format!("The InDesign plugin link did not start ({error}); text comes from the converter");
        log(&message);
        out.event(&Event::warning(message));
    }

    let mut chain = TextChain::new();
    if let Some(link) = &link {
        let timeout = args.plugin_timeout.map_or(plugin::EXPORT_TIMEOUT, Duration::from_secs);
        chain = chain.then(plugin::PluginSource::new(link.clone(), data.staging(), timeout));
    }
    let source: Arc<dyn TextSource> = Arc::new(chain.then(ConverterSource));

    let queue = Arc::new(Queue::new());
    let worker = queue::start_worker(Arc::clone(&engine), Arc::clone(&queue), source, out.clone());
    let host = Arc::new(Host {
        engine,
        out,
        queue,
        link,
        worker: Mutex::new(Some(worker)),
        tasks: Mutex::new(Vec::new()),
        lock: Mutex::new(Some(lock)),
        stopping: tokio::sync::Mutex::new(()),
    });

    let mut tasks = Vec::new();
    if let Some(events) = link_events {
        tasks.push(tokio::spawn(forward_link_events(Arc::clone(&host), events)));
    }
    if !args.no_schedule {
        tasks.push(tokio::spawn(schedule(Arc::clone(&host))));
    }
    host.tasks.lock().unwrap_or_else(|p| p.into_inner()).extend(tasks);
    tokio::spawn(on_signal(Arc::clone(&host), signalled));

    let mut lines = input::start(std::io::stdin());
    loop {
        match lines.recv().await {
            Some(Input::Line(line)) => {
                if host.handle(&line).await == Flow::Stop {
                    break;
                }
            }
            Some(Input::TooLong) => host.out.event(&Event::warning(format!(
                "A request line longer than {} bytes was ignored",
                input::MAX_LINE
            ))),
            None => break,
        }
    }
    host.stop(true).await;
}

impl Host {
    /// Handles one request line. Requests are handled one at a time;
    /// snapshots go to the queue and reply when they end.
    async fn handle(self: &Arc<Self>, line: &str) -> Flow {
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                let message = format!("The request is not JSON: {error}");
                match find_id(line) {
                    Some(id) => self.out.error(&id, &EngineError::bad_request(message)),
                    None => self.warn_unreadable(&message, line),
                }
                return Flow::Continue;
            }
        };
        let Some(id) = value.get("id").and_then(Value::as_str).map(str::to_string) else {
            self.warn_unreadable("The request has no string \"id\"", line);
            return Flow::Continue;
        };
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            self.out
                .error(&id, &EngineError::bad_request("The request has no string \"method\""));
            return Flow::Continue;
        };
        let request = match Request::parse(method, value.get("params").cloned()) {
            Ok(request) => request,
            Err(error) => {
                self.out.error(&id, &error);
                return Flow::Continue;
            }
        };
        match request {
            Request::Status => {
                let plugin = self
                    .link
                    .as_ref()
                    .and_then(Link::plugin)
                    .map(|info| plugin::plugin_status(&info));
                let busy = self.queue.busy();
                self.blocking(&id, move |engine| engine.status(plugin, busy)).await;
            }
            Request::ProjectsList => self.blocking(&id, Engine::list_projects).await,
            Request::ProjectsAdd(params) => self.blocking(&id, move |engine| engine.add_project(params)).await,
            Request::ProjectsUpdate(params) => self.blocking(&id, move |engine| engine.update_project(params)).await,
            Request::ProjectsRemove(params) => self.blocking(&id, move |engine| engine.remove_project(params)).await,
            Request::SnapshotsList(params) => self.blocking(&id, move |engine| engine.list_snapshots(params)).await,
            Request::LabelsSet(params) => self.blocking(&id, move |engine| engine.set_label(params)).await,
            Request::Compare(params) => self.blocking(&id, move |engine| engine.compare(params)).await,
            Request::Restore(params) => self.blocking(&id, move |engine| engine.restore(params)).await,
            Request::Snapshot(params) => self.queue_request(&id, params).await,
            Request::Shutdown => {
                self.out.result(&id, &bookworm_engine::Empty {});
                return Flow::Stop;
            }
        }
        Flow::Continue
    }

    /// Runs an engine method on a blocking thread and replies with its
    /// outcome.
    async fn blocking<T, F>(&self, id: &str, work: F)
    where
        T: Serialize + Send + 'static,
        F: FnOnce(&Engine) -> Result<T, EngineError> + Send + 'static,
    {
        let outcome = self.run_blocking(work).await;
        self.out.reply(id, &outcome);
    }

    async fn run_blocking<T, F>(&self, work: F) -> Result<T, EngineError>
    where
        T: Send + 'static,
        F: FnOnce(&Engine) -> Result<T, EngineError> + Send + 'static,
    {
        let engine = Arc::clone(&self.engine);
        tokio::task::spawn_blocking(move || work(&engine))
            .await
            .unwrap_or_else(|error| Err(EngineError::failed(format!("The engine failed unexpectedly: {error}"))))
    }

    /// `snapshot`: one job per project, queued; the reply goes out when the
    /// last of them ends.
    async fn queue_request(&self, id: &str, params: SnapshotParams) {
        let projects = match self.run_blocking(|engine| engine.list_projects()).await {
            Ok(list) => list.projects,
            Err(error) => return self.out.error(id, &error),
        };
        let ids: Vec<String> = match params.projects {
            Some(ids) => {
                if let Some(unknown) = ids.iter().find(|id| !projects.iter().any(|p| &p.id == *id)) {
                    return self
                        .out
                        .error(id, &EngineError::not_found(format!("No project with ID {unknown}")));
                }
                ids
            }
            None => projects.into_iter().filter(|p| !p.paused).map(|p| p.id).collect(),
        };
        if ids.is_empty() {
            return self.out.result(id, &SnapshotReply { results: Vec::new() });
        }
        let request = SnapshotRequest {
            trigger: Trigger::Request,
            label: params.label,
            note: params.note,
        };
        let batch = Batch::new(id, self.out.clone(), ids.len());
        for (slot, project) in ids.iter().enumerate() {
            self.queue.push(project, request.clone(), Some(batch.waiter(slot)));
        }
    }

    /// A line without a usable ID: a warning instead of a reply.
    fn warn_unreadable(&self, why: &str, line: &str) {
        const SHOWN: usize = 200;
        let shown: String = line.chars().take(SHOWN).collect();
        let more = if line.chars().count() > SHOWN { "…" } else { "" };
        let message = format!("{why}; the line was ignored: {shown}{more}");
        log(&message);
        self.out.event(&Event::warning(message));
    }

    /// Stops the engine and exits the process with code 0. With
    /// `wait_for_snapshot`, a running snapshot finishes first. Only the
    /// first call does anything; others wait for the exit.
    async fn stop(&self, wait_for_snapshot: bool) {
        let _stopping = self.stopping.lock().await;
        log("shutting down");
        for task in self.tasks.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            task.abort();
        }
        self.queue.close();
        if let Some(link) = &self.link {
            // A plugin export in progress fails, and the converter reads
            // the file instead.
            if tokio::time::timeout(Duration::from_secs(5), link.shutdown())
                .await
                .is_err()
            {
                log("the plugin link did not shut down within 5 seconds");
            }
        }
        let worker = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(worker) = worker
            && wait_for_snapshot
        {
            if self.queue.busy() {
                log("waiting for the running snapshot to finish");
            }
            let _ = tokio::task::spawn_blocking(move || worker.join()).await;
        }
        self.out.flush(Duration::from_secs(5));
        drop(self.lock.lock().unwrap_or_else(|p| p.into_inner()).take());
        std::process::exit(0)
    }
}

/// Finds the `id` of a line that is not JSON, if it has a readable one,
/// so the reply can say `bad_request`. Only the first `"id":` counts, and
/// only when a whole string follows it.
fn find_id(line: &str) -> Option<String> {
    let mut rest = line;
    loop {
        let at = rest.find("\"id\"")?;
        rest = &rest[at + 4..];
        if let Some(value) = rest.trim_start().strip_prefix(':') {
            return serde_json::Deserializer::from_str(value.trim_start())
                .into_iter::<String>()
                .next()?
                .ok();
        }
    }
}

/// Forwards the link's events: connections as `plugin` events, and
/// snapshots asked for from InDesign (PL-11) to the queue.
async fn forward_link_events(host: Arc<Host>, mut events: broadcast::Receiver<LinkEvent>) {
    loop {
        match events.recv().await {
            Ok(LinkEvent::Connected(info)) => {
                log(&format!(
                    "plugin connected over {}: plugin {}, InDesign {}",
                    info.transport.as_str(),
                    info.plugin.as_deref().unwrap_or("?"),
                    info.indesign.as_deref().unwrap_or("?")
                ));
                host.out.event(&Event::Plugin(plugin::plugin_event(Some(&info))));
            }
            Ok(LinkEvent::Disconnected(_)) => {
                log("plugin disconnected");
                host.out.event(&Event::Plugin(plugin::plugin_event(None)));
            }
            Ok(LinkEvent::Snapshot { document }) => host.snapshot_document(&document).await,
            Ok(LinkEvent::Message(message)) => log(&format!("plugin sent a message the engine ignores: {message}")),
            Ok(other) => log(&format!("link event ignored: {other:?}")),
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                // Connections may have changed meanwhile: say how it is now.
                log(&format!("missed {missed} link events"));
                let now = host.link.as_ref().and_then(Link::plugin);
                host.out.event(&Event::Plugin(plugin::plugin_event(now.as_ref())));
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

impl Host {
    /// A snapshot asked for from InDesign: every project whose folder holds
    /// the document gets one, with trigger `request`.
    async fn snapshot_document(&self, document: &str) {
        log(&format!("InDesign asked for a snapshot of {document}"));
        let path = Path::new(document);
        let projects: Vec<ProjectStatus> = if path.is_absolute() {
            match self.run_blocking(|engine| engine.list_projects()).await {
                Ok(list) => list.projects,
                Err(error) => {
                    self.out.event(&Event::warning(format!(
                        "InDesign asked for a snapshot of {document}, but the projects could not be read: {}",
                        error.message
                    )));
                    return;
                }
            }
        } else {
            Vec::new()
        };
        let ids = plugin::projects_holding(path, &projects);
        if ids.is_empty() {
            self.out.event(&Event::warning(format!(
                "InDesign asked for a snapshot of {document}, which is in no BookWorm project"
            )));
            return;
        }
        let request = SnapshotRequest {
            trigger: Trigger::Request,
            label: None,
            note: None,
        };
        for id in ids {
            match self.queue.push(&id, request.clone(), None) {
                Pushed::Queued | Pushed::Joined | Pushed::Dropped => {}
                Pushed::Closed => log("the snapshot asked for from InDesign was not queued: shutting down"),
            }
        }
    }
}

/// Checks the schedule at start and once a minute after, and queues the
/// snapshots that are due.
async fn schedule(host: Arc<Host>) {
    let mut ticks = tokio::time::interval(SCHEDULE_EVERY);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_check: Option<Timestamp> = None;
    loop {
        ticks.tick().await;
        let now = Timestamp::now();
        let engine = Arc::clone(&host.engine);
        let due = match tokio::task::spawn_blocking(move || engine.due_snapshots(last_check)).await {
            Ok(due) => due,
            Err(error) => {
                log(&format!("the schedule check failed: {error}"));
                Vec::new()
            }
        };
        last_check = Some(now);
        for snapshot in due {
            let pushed = host
                .queue
                .push(&snapshot.project, SnapshotRequest::scheduled(snapshot.trigger), None);
            log(&format!(
                "{} snapshot of {} is due: {pushed:?}",
                trigger_name(snapshot.trigger),
                snapshot.project
            ));
        }
    }
}

fn trigger_name(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::Daily => "daily",
        Trigger::Request => "requested",
        Trigger::CatchUp => "catch-up",
    }
}

/// Starts listening for SIGTERM and SIGINT now. The future ends when one
/// arrives; it never ends if the signals can't be listened for.
fn listen_for_signals() -> impl Future<Output = ()> + Send + 'static {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let streams =
            signal(SignalKind::terminate()).and_then(|terminate| Ok((terminate, signal(SignalKind::interrupt())?)));
        async move {
            let Ok((mut terminate, mut interrupt)) = streams else {
                log("cannot listen for signals");
                return std::future::pending().await;
            };
            tokio::select! {
                _ = terminate.recv() => log("terminated"),
                _ = interrupt.recv() => log("interrupted"),
            }
        }
    }
    #[cfg(not(unix))]
    {
        async move {
            if tokio::signal::ctrl_c().await.is_err() {
                return std::future::pending().await;
            }
            log("interrupted");
        }
    }
}

/// Stops once a signal arrives, without waiting for a running snapshot.
async fn on_signal(host: Arc<Host>, signalled: impl Future<Output = ()>) {
    signalled.await;
    host.stop(false).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_found_in_broken_lines() {
        assert_eq!(find_id(r#"{"id": "r1", "method": "status""#), Some("r1".into()));
        assert_eq!(find_id(r#"{"method": "x", "id":"r\"2", oops}"#), Some("r\"2".into()));
        assert_eq!(find_id(r#"{"id": 5, "params": {"id": "inner"}"#), None);
        assert_eq!(find_id(r#"{"note": "the \"id\" field", "id": "r3""#), Some("r3".into()));
        assert_eq!(find_id(r#"{"id": 5}"#), None);
        assert_eq!(find_id("not json"), None);
        assert_eq!(find_id(r#"{"id": "unterminated"#), None);
    }
}
