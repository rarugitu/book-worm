//! The link's state: the plugin session, requests waiting for replies, and
//! the HTTP fallback's queue and long poll. One lock guards it all; it is
//! never held across an `.await`.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinSet;

use crate::protocol::{self, Message};
use crate::{LinkError, LinkEvent, Logger, PluginInfo, Transport};

/// What a request hears back while it waits.
pub(crate) enum Reply {
    Progress(String),
    Done(Result<Value, LinkError>),
}

/// The plugin session: the latest plugin whose hello was welcomed.
struct Session {
    id: u64,
    info: PluginInfo,
    /// The WebSocket's outgoing queue; `None` over HTTP.
    socket: Option<mpsc::UnboundedSender<String>>,
}

/// A request sent to the plugin and not yet answered.
struct Pending {
    replies: mpsc::UnboundedSender<Reply>,
    /// The session and transport it went out on; `None` while it waits in
    /// the HTTP queue.
    sent: Option<(u64, Transport)>,
}

/// A request waiting in the HTTP queue for the next long poll.
struct Queued {
    id: String,
    text: String,
}

/// A `/v1/next` request held open. `None` answers it with 204.
struct Waiting {
    poll: u64,
    answer: oneshot::Sender<Option<String>>,
}

#[derive(Default)]
struct State {
    closed: bool,
    next_session: u64,
    session: Option<Session>,
    pending: HashMap<String, Pending>,
    queue: VecDeque<Queued>,
    waiting: Option<Waiting>,
    next_poll: u64,
    /// Since when no long poll has been open, over HTTP.
    idle_since: Option<Instant>,
}

/// Settings the server reads.
pub(crate) struct Settings {
    pub secret: String,
    pub agent: String,
    pub websocket: bool,
    pub max_wait: Duration,
    pub gone_after: Duration,
    pub hello_timeout: Duration,
}

pub(crate) struct Shared {
    pub settings: Settings,
    log: Option<Logger>,
    events: broadcast::Sender<LinkEvent>,
    state: Mutex<State>,
    tasks: Mutex<Option<JoinSet<()>>>,
}

/// How a long poll starts.
pub(crate) enum PollStart {
    /// No HTTP session: 409.
    NoSession,
    /// A request was queued: 200 with it.
    Ready(String),
    /// Wait for a request or the end of the wait.
    Wait(PollGuard),
}

impl Shared {
    pub(crate) fn new(settings: Settings, log: Option<Logger>) -> Shared {
        let (events, _) = broadcast::channel(64);
        Shared {
            settings,
            log,
            events,
            state: Mutex::new(State::default()),
            tasks: Mutex::new(Some(JoinSet::new())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn log(&self, line: &str) {
        if let Some(log) = &self.log {
            log(line);
        }
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<LinkEvent> {
        self.events.subscribe()
    }

    fn emit(&self, event: LinkEvent) {
        // No receiver is not an error.
        let _ = self.events.send(event);
    }

    /// Runs a task until it ends or the link shuts down.
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tasks) = tasks.as_mut() {
            while tasks.try_join_next().is_some() {}
            tasks.spawn(task);
        }
    }

    pub(crate) fn plugin(&self) -> Option<PluginInfo> {
        self.lock().session.as_ref().map(|session| session.info.clone())
    }

    /// Records a plugin whose hello was welcomed. It replaces any earlier
    /// session, as in the Node server. Returns the session's ID.
    pub(crate) fn connect(&self, info: PluginInfo, socket: Option<mpsc::UnboundedSender<String>>) -> u64 {
        let mut state = self.lock();
        state.next_session += 1;
        let id = state.next_session;
        let transport = info.transport;
        state.session = Some(Session {
            id,
            info: info.clone(),
            socket,
        });
        state.idle_since = (transport == Transport::Http).then(Instant::now);
        if transport == Transport::Websocket {
            // Requests queued for an HTTP plugin go to the new one.
            while let Some(queued) = state.queue.pop_front() {
                send(&mut state, queued);
            }
        }
        self.emit(LinkEvent::Connected(info.clone()));
        drop(state);
        self.log(&format!(
            "plugin connected over {}: {}, Origin {}, plugin {}, InDesign {}",
            transport.as_str(),
            info.remote,
            info.origin
                .as_deref()
                .map_or_else(|| "absent".to_string(), |origin| format!("{origin:?}")),
            info.plugin.as_deref().unwrap_or("?"),
            info.indesign.as_deref().unwrap_or("?"),
        ));
        id
    }

    /// A WebSocket closed. Requests sent on it fail; if it carried the
    /// current session, the plugin is gone.
    pub(crate) fn socket_closed(&self, session: Option<u64>) {
        let Some(id) = session else {
            return;
        };
        let mut state = self.lock();
        fail_sent(&mut state, |sent| sent.0 == id, || LinkError::Disconnected);
        if state.session.as_ref().is_some_and(|session| session.id == id) {
            let info = end_session(&mut state);
            drop(state);
            self.disconnected(info, "the WebSocket closed");
        }
    }

    fn disconnected(&self, info: Option<PluginInfo>, why: &str) {
        if let Some(info) = info {
            self.log(&format!("plugin disconnected ({why})"));
            self.emit(LinkEvent::Disconnected(info));
        }
    }

    /// Ends an HTTP session whose plugin has kept no long poll open for
    /// `gone_after`.
    pub(crate) fn check_gone(&self) {
        let mut state = self.lock();
        let http = state
            .session
            .as_ref()
            .is_some_and(|s| s.info.transport == Transport::Http);
        let idle = state
            .idle_since
            .is_some_and(|since| since.elapsed() >= self.settings.gone_after);
        if http && idle && state.waiting.is_none() {
            fail_sent(&mut state, |sent| sent.1 == Transport::Http, || LinkError::Disconnected);
            let info = end_session(&mut state);
            drop(state);
            self.disconnected(info, "it stopped polling");
        }
    }

    /// Handles a message from the plugin after its hello: a reply to a
    /// request, or an event.
    pub(crate) fn handle_message(&self, message: Message) {
        let mut state = self.lock();
        // Any message shows an HTTP plugin is still there.
        if state
            .session
            .as_ref()
            .is_some_and(|s| s.info.transport == Transport::Http)
            && state.idle_since.is_some()
        {
            state.idle_since = Some(Instant::now());
        }
        let Some(reply_to) = message.get("replyTo") else {
            drop(state);
            self.emit(event(message));
            return;
        };
        let Some(id) = reply_to
            .as_str()
            .filter(|id| state.pending.contains_key(*id))
            .map(str::to_string)
        else {
            drop(state);
            self.log(&format!("reply to an unknown request: {reply_to}"));
            return;
        };
        match protocol::kind(&message) {
            "progress" => {
                let stage = protocol::text(&message, "stage").unwrap_or("").to_string();
                let _ = state.pending[&id].replies.send(Reply::Progress(stage));
            }
            "result" => {
                if let Some(pending) = state.pending.remove(&id) {
                    let _ = pending.replies.send(Reply::Done(Ok(Value::Object(message))));
                }
            }
            "error" => {
                if let Some(pending) = state.pending.remove(&id) {
                    let error = protocol::text(&message, "error").unwrap_or("the plugin reported an error");
                    let _ = pending
                        .replies
                        .send(Reply::Done(Err(LinkError::Plugin(error.to_string()))));
                }
            }
            _ => {}
        }
    }

    /// Sends a request to the connected plugin. Returns the channel its
    /// progress and outcome arrive on.
    pub(crate) fn send_request(&self, id: &str, text: String) -> Result<mpsc::UnboundedReceiver<Reply>, LinkError> {
        let mut state = self.lock();
        if state.closed {
            return Err(LinkError::Closed);
        }
        if state.session.is_none() {
            return Err(LinkError::NotConnected);
        }
        let (replies, receiver) = mpsc::unbounded_channel();
        state.pending.insert(id.to_string(), Pending { replies, sent: None });
        send(
            &mut state,
            Queued {
                id: id.to_string(),
                text,
            },
        );
        Ok(receiver)
    }

    /// Forgets a request that ended, timed out or was dropped.
    pub(crate) fn forget_request(&self, id: &str) {
        let mut state = self.lock();
        state.pending.remove(id);
        state.queue.retain(|queued| queued.id != id);
    }

    /// Starts a long poll.
    pub(crate) fn start_poll(self: &Arc<Self>) -> PollStart {
        let mut state = self.lock();
        let Some(session) = state.session.as_ref().filter(|s| s.info.transport == Transport::Http) else {
            return PollStart::NoSession;
        };
        let session = session.id;
        if let Some(queued) = state.queue.pop_front() {
            mark_sent(&mut state, &queued.id, session);
            if state.waiting.is_none() {
                state.idle_since = Some(Instant::now());
            }
            return PollStart::Ready(queued.text);
        }
        // As in the Node server, a second long poll answers the first with
        // 204 and takes its place.
        if let Some(earlier) = state.waiting.take() {
            let _ = earlier.answer.send(None);
        }
        state.next_poll += 1;
        let poll = state.next_poll;
        let (answer, receiver) = oneshot::channel();
        state.waiting = Some(Waiting { poll, answer });
        state.idle_since = None;
        PollStart::Wait(PollGuard {
            shared: Arc::clone(self),
            poll,
            receiver,
            done: false,
        })
    }

    /// Shuts the link down: the session ends, requests fail and every
    /// task stops.
    pub(crate) async fn shutdown(&self) {
        let info = {
            let mut state = self.lock();
            state.closed = true;
            for (_, pending) in state.pending.drain() {
                let _ = pending.replies.send(Reply::Done(Err(LinkError::Closed)));
            }
            state.queue.clear();
            state.waiting = None;
            end_session(&mut state)
        };
        self.disconnected(info, "the link shut down");
        let tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(mut tasks) = tasks {
            tasks.shutdown().await;
        }
    }

    /// Stops every task without waiting, for when the last `Link` is
    /// dropped.
    pub(crate) fn abort(&self) {
        let mut state = self.lock();
        state.closed = true;
        for (_, pending) in state.pending.drain() {
            let _ = pending.replies.send(Reply::Done(Err(LinkError::Closed)));
        }
        drop(state);
        // Dropping a JoinSet aborts its tasks.
        drop(self.tasks.lock().unwrap_or_else(PoisonError::into_inner).take());
    }
}

/// A held long poll. Dropping it, as when the plugin closes the
/// connection, puts a request it had been given back in the queue.
pub(crate) struct PollGuard {
    shared: Arc<Shared>,
    poll: u64,
    receiver: oneshot::Receiver<Option<String>>,
    done: bool,
}

impl PollGuard {
    /// Waits up to `wait` for a request. `None` means 204.
    pub(crate) async fn wait(&mut self, wait: Duration) -> Option<String> {
        let answer = tokio::time::timeout(wait, &mut self.receiver).await;
        match answer {
            Ok(answer) => {
                self.done = true;
                answer.ok().flatten()
            }
            Err(_) => {
                let mut state = self.shared.lock();
                if state.waiting.as_ref().is_some_and(|w| w.poll == self.poll) {
                    state.waiting = None;
                }
                drop(state);
                // A request may have come between the timeout and the lock.
                self.done = true;
                self.receiver.try_recv().ok().flatten()
            }
        }
    }
}

impl Drop for PollGuard {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        if state.waiting.as_ref().is_some_and(|w| w.poll == self.poll) {
            state.waiting = None;
        }
        if !self.done
            && let Ok(Some(text)) = self.receiver.try_recv()
        {
            // The request never reached the plugin: send it again.
            if let Some(id) = message_id(&text) {
                if let Some(pending) = state.pending.get_mut(&id) {
                    pending.sent = None;
                }
                requeue(&mut state, Queued { id, text });
            }
        }
        let http = state
            .session
            .as_ref()
            .is_some_and(|s| s.info.transport == Transport::Http);
        if http && state.waiting.is_none() && state.idle_since.is_none() {
            state.idle_since = Some(Instant::now());
        }
    }
}

fn message_id(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    value.get("id")?.as_str().map(str::to_string)
}

/// Sends a request to the session: on its WebSocket, to the held long
/// poll, or into the queue.
fn send(state: &mut State, queued: Queued) {
    let Some(session) = state.session.as_ref() else {
        state.queue.push_back(queued);
        return;
    };
    let id = session.id;
    if let Some(socket) = &session.socket {
        // If the socket's task has ended, the request fails when it reports
        // the close.
        let _ = socket.send(queued.text);
        if let Some(pending) = state.pending.get_mut(&queued.id) {
            pending.sent = Some((id, Transport::Websocket));
        }
        return;
    }
    if let Some(waiting) = state.waiting.take() {
        match waiting.answer.send(Some(queued.text)) {
            Ok(()) => {
                mark_sent(state, &queued.id, id);
                return;
            }
            Err(text) => {
                state.queue.push_back(Queued {
                    id: queued.id,
                    text: text.unwrap_or_default(),
                });
                return;
            }
        }
    }
    state.queue.push_back(queued);
}

/// Puts a request back at the front of the queue, or hands it to a long
/// poll that is waiting.
fn requeue(state: &mut State, queued: Queued) {
    if state.waiting.is_some() {
        send(state, queued);
    } else {
        state.queue.push_front(queued);
    }
}

fn mark_sent(state: &mut State, id: &str, session: u64) {
    if let Some(pending) = state.pending.get_mut(id) {
        pending.sent = Some((session, Transport::Http));
    }
}

/// Fails the requests sent where `matches` says.
fn fail_sent(state: &mut State, matches: impl Fn(&(u64, Transport)) -> bool, error: impl Fn() -> LinkError) {
    let failed: Vec<String> = state
        .pending
        .iter()
        .filter(|(_, pending)| pending.sent.as_ref().is_some_and(&matches))
        .map(|(id, _)| id.clone())
        .collect();
    for id in failed {
        if let Some(pending) = state.pending.remove(&id) {
            let _ = pending.replies.send(Reply::Done(Err(error())));
        }
    }
}

/// Ends the session. Requests still queued for it fail.
fn end_session(state: &mut State) -> Option<PluginInfo> {
    for queued in state.queue.drain(..) {
        if let Some(pending) = state.pending.remove(&queued.id) {
            let _ = pending.replies.send(Reply::Done(Err(LinkError::Disconnected)));
        }
    }
    state.idle_since = None;
    if let Some(waiting) = state.waiting.take() {
        let _ = waiting.answer.send(None);
    }
    state.session.take().map(|session| session.info)
}

/// The event for a message the plugin started.
fn event(message: Message) -> LinkEvent {
    if protocol::kind(&message) == "snapshot"
        && let Some(document) = protocol::text(&message, "document")
    {
        return LinkEvent::Snapshot {
            document: document.to_string(),
        };
    }
    LinkEvent::Message(Value::Object(message))
}

/// The plugin's description of itself, from its hello.
pub(crate) fn plugin_info(
    transport: Transport,
    hello: &Message,
    remote: SocketAddr,
    origin: Option<String>,
) -> PluginInfo {
    PluginInfo {
        transport,
        plugin: protocol::text(hello, "plugin").map(str::to_string),
        indesign: protocol::text(hello, "indesign").map(str::to_string),
        remote,
        origin,
    }
}
