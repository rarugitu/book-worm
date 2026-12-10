//! The agent's side of the link to BookWorm's InDesign plugin (PRD §12.5).
//!
//! The plugin (`plugin/`) cannot accept connections, so the agent listens
//! and the plugin connects. This crate is that listener. It speaks the
//! protocol of `plugin/src/protocol.js`, version 1, and serves the plugin
//! client `plugin/src/link.js` as the Node test server
//! `plugin/tools/agent-server.js` does:
//!
//! - It listens on the loopback addresses only, `127.0.0.1` and `::1`, on
//!   the first port of [`DEFAULT_PORTS`] free on both.
//! - It writes the port, the per-install secret and the staging folder to
//!   the link file, mode 0600. The secret of an existing link file is kept.
//! - **WebSocket** at `/v1/link`, sub-protocol `bookworm.v1`. The plugin's
//!   first message is a `hello` with the secret; the agent answers
//!   `welcome` or closes the socket with code 1008.
//! - **HTTP fallback** on the same port, the secret in the
//!   `X-BookWorm-Secret` header: `POST /v1/hello`, the long poll
//!   `GET /v1/next?wait=N`, `POST /v1/reply` and `POST /v1/event`.
//! - Requests that carry a web page's `Origin` are refused.
//! - One plugin at a time: a new hello replaces the session before it.
//!
//! The engine asks the plugin for `export`, `status` and `ping` with
//! [`Link::request`], and hears of connections and of the plugin's own
//! messages, such as snapshot requests, through [`Link::subscribe`].
//!
//! # Example
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use bookworm_link::{Link, LinkConfig, LinkEvent};
//! use serde_json::json;
//!
//! # async fn run() -> Result<(), bookworm_link::LinkError> {
//! let data = std::path::Path::new("/Users/me/Library/Application Support/BookWorm");
//! let link = Link::start(LinkConfig::new(data.join("link.json"), data.join("staging"))).await?;
//! println!("listening on port {}", link.port());
//!
//! let mut events = link.subscribe();
//! while let Ok(event) = events.recv().await {
//!     match event {
//!         LinkEvent::Connected(plugin) => {
//!             println!("InDesign {:?} connected over {:?}", plugin.indesign, plugin.transport);
//!             let body = json!({
//!                 "staged": "/Users/me/Library/Application Support/BookWorm/staging/j1/ch01.indd",
//!                 "idml": "/Users/me/Library/Application Support/BookWorm/staging/j1/out/text.idml",
//!                 "pagemap": "/Users/me/Library/Application Support/BookWorm/staging/j1/out/pagemap.json",
//!             });
//!             let result = link
//!                 .request("export", body, Duration::from_secs(600), |stage| println!("export: {stage}"))
//!                 .await?;
//!             println!("exported in {} ms", result["ms"]);
//!         }
//!         LinkEvent::Snapshot { document } => println!("snapshot asked for {document}"),
//!         LinkEvent::Disconnected(_) => println!("InDesign has gone"),
//!         _ => {}
//!     }
//! }
//! link.shutdown().await;
//! # Ok(())
//! # }
//! ```
//!
//! From a thread outside the runtime, [`Link::request_blocking`] does the
//! same as [`Link::request`]. Everything else is synchronous already.

mod link_file;
mod protocol;
mod server;
mod state;

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::sync::broadcast;

pub use protocol::{DEFAULT_PORTS, LONG_POLL_SECONDS, PROTOCOL_VERSION, SECRET_HEADER, SUBPROTOCOL};

use state::{Reply, Settings, Shared};

/// A function that receives the link's log lines, which are for people.
/// It must not call back into the [`Link`].
pub type Logger = Arc<dyn Fn(&str) + Send + Sync>;

/// How the link starts. [`LinkConfig::new`] gives the defaults; change
/// fields after it.
#[derive(Clone)]
#[non_exhaustive]
pub struct LinkConfig {
    /// Where to write the link file: `<data>/link.json` for the engine. The
    /// plugin reads `~/Library/Application Support/BookWorm/link.json`.
    pub link_file: PathBuf,
    /// The staging folder named in the link file. The plugin writes only
    /// inside it. It must be absolute and without `..`. The link does not
    /// create it.
    pub staging: PathBuf,
    /// The ports to try, first free one wins; 0 picks any free port, for
    /// tests. The plugin accepts only [`DEFAULT_PORTS`].
    pub ports: Vec<u16>,
    /// The loopback addresses to listen on. Addresses after the first are
    /// skipped when the system lacks them.
    pub hosts: Vec<IpAddr>,
    /// `false` refuses WebSocket handshakes with 503, so the plugin falls
    /// back to HTTP. For tests.
    pub websocket: bool,
    /// The longest a `/v1/next` long poll is held: 25 seconds.
    pub max_wait: Duration,
    /// How long an HTTP plugin may go without a long poll open before it
    /// counts as gone: 5 seconds.
    pub http_gone_after: Duration,
    /// How long a new WebSocket may take to send its hello: 10 seconds.
    pub hello_timeout: Duration,
    /// The agent's version, sent in `welcome`.
    pub agent_version: String,
    /// Receives log lines; `None` drops them.
    pub log: Option<Logger>,
}

impl LinkConfig {
    /// The defaults, with the link file and staging folder given.
    pub fn new(link_file: impl Into<PathBuf>, staging: impl Into<PathBuf>) -> LinkConfig {
        LinkConfig {
            link_file: link_file.into(),
            staging: staging.into(),
            ports: DEFAULT_PORTS.to_vec(),
            hosts: vec![IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)],
            websocket: true,
            max_wait: Duration::from_secs(LONG_POLL_SECONDS),
            http_gone_after: Duration::from_secs(5),
            hello_timeout: Duration::from_secs(10),
            agent_version: concat!("bookworm-link ", env!("CARGO_PKG_VERSION")).to_string(),
            log: None,
        }
    }
}

impl fmt::Debug for LinkConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkConfig")
            .field("link_file", &self.link_file)
            .field("staging", &self.staging)
            .field("ports", &self.ports)
            .field("hosts", &self.hosts)
            .field("websocket", &self.websocket)
            .field("max_wait", &self.max_wait)
            .field("http_gone_after", &self.http_gone_after)
            .field("hello_timeout", &self.hello_timeout)
            .field("agent_version", &self.agent_version)
            .field("log", &self.log.as_ref().map(|_| "…"))
            .finish()
    }
}

/// How the plugin is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Websocket,
    Http,
}

impl Transport {
    /// `websocket` or `http`, as the engine protocol writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Transport::Websocket => "websocket",
            Transport::Http => "http",
        }
    }
}

/// The connected plugin, from its hello. It serializes as the engine
/// protocol's `plugin` object: `{transport, plugin, indesign}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PluginInfo {
    pub transport: Transport,
    /// The plugin's version.
    pub plugin: Option<String>,
    /// InDesign's version.
    pub indesign: Option<String>,
    /// The address the plugin connected from.
    #[serde(skip)]
    pub remote: SocketAddr,
    /// The `Origin` header of the hello, if any. Spike S2 records what UXP
    /// sends.
    #[serde(skip)]
    pub origin: Option<String>,
}

/// What the link reports.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum LinkEvent {
    /// A plugin said hello. If another was connected, this one replaced it.
    Connected(PluginInfo),
    /// The plugin has gone: its WebSocket closed, it stopped polling over
    /// HTTP, or the link shut down.
    Disconnected(PluginInfo),
    /// The owner asked for a snapshot from InDesign (PL-11). `document` is
    /// the active document's path.
    Snapshot { document: String },
    /// Any other message the plugin started, as it came.
    Message(Value),
}

/// What went wrong.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LinkError {
    #[error("the link is misconfigured: {0}")]
    Config(String),
    #[error("none of the ports {0:?} is free")]
    PortsTaken(Vec<u16>),
    #[error("cannot listen on {address}: {source}")]
    Listen {
        address: SocketAddr,
        source: std::io::Error,
    },
    #[error("cannot write the link file {}: {source}", path.display())]
    LinkFile { path: PathBuf, source: std::io::Error },
    #[error("no randomness for the secret: {0}")]
    Random(String),
    #[error("the request body must be a JSON object")]
    BadBody,
    #[error("the plugin is not connected")]
    NotConnected,
    #[error("the plugin disconnected before it answered")]
    Disconnected,
    #[error("the plugin did not answer within {0:?}")]
    Timeout(Duration),
    #[error("the plugin answered with an error: {0}")]
    Plugin(String),
    #[error("the link has shut down")]
    Closed,
}

/// A running link. Clones share it. It stops when [`Link::shutdown`] is
/// called or the last clone is dropped.
#[derive(Clone)]
pub struct Link {
    inner: Arc<Inner>,
}

struct Inner {
    shared: Arc<Shared>,
    port: u16,
    addresses: Vec<SocketAddr>,
    secret: String,
    link_file: PathBuf,
    runtime: Handle,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.abort();
    }
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("addresses", &self.inner.addresses)
            .field("link_file", &self.inner.link_file)
            .finish_non_exhaustive()
    }
}

impl Link {
    /// Starts listening and writes the link file. Must run in a tokio
    /// runtime with the time and I/O drivers enabled.
    pub async fn start(config: LinkConfig) -> Result<Link, LinkError> {
        if config.ports.is_empty() {
            return Err(LinkError::Config("no ports to listen on".into()));
        }
        if config.hosts.is_empty() || !config.hosts.iter().all(IpAddr::is_loopback) {
            return Err(LinkError::Config("the link listens on loopback addresses only".into()));
        }
        let staging = link_file::staging_text(&config.staging)?.to_string();
        let secret = match link_file::existing_secret(&config.link_file) {
            Some(secret) => secret,
            None => link_file::new_secret()?,
        };

        let log = config.log.clone();
        let (port, listeners) = server::listen(&config.hosts, &config.ports, |line| {
            if let Some(log) = &log {
                log(line);
            }
        })
        .await?;
        let addresses = listeners
            .iter()
            .filter_map(|listener| listener.local_addr().ok())
            .collect();

        let settings = Settings {
            secret: secret.clone(),
            agent: config.agent_version.clone(),
            websocket: config.websocket,
            max_wait: config.max_wait,
            gone_after: config.http_gone_after,
            hello_timeout: config.hello_timeout,
        };
        let shared = Arc::new(Shared::new(settings, config.log.clone()));
        for listener in listeners {
            shared.spawn(server::accept(Arc::clone(&shared), listener));
        }
        let tick = (config.http_gone_after / 5).clamp(Duration::from_millis(10), Duration::from_secs(1));
        let watchdog = Arc::clone(&shared);
        shared.spawn(async move {
            loop {
                tokio::time::sleep(tick).await;
                watchdog.check_gone();
            }
        });

        let link = Link {
            inner: Arc::new(Inner {
                shared,
                port,
                addresses,
                secret,
                link_file: config.link_file.clone(),
                runtime: Handle::current(),
            }),
        };
        if let Err(error) = link_file::write(&config.link_file, port, &link.inner.secret, &staging) {
            link.shutdown().await;
            return Err(error);
        }
        link.inner.shared.log(&format!(
            "listening on port {port}; link file {}",
            config.link_file.display()
        ));
        Ok(link)
    }

    /// The port the link listens on.
    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// The addresses the link listens on.
    pub fn addresses(&self) -> &[SocketAddr] {
        &self.inner.addresses
    }

    /// The secret the plugin must send, as in the link file.
    pub fn secret(&self) -> &str {
        &self.inner.secret
    }

    /// The connected plugin, if any.
    pub fn plugin(&self) -> Option<PluginInfo> {
        self.inner.shared.plugin()
    }

    /// Events from now on. A receiver that falls more than 64 events behind
    /// loses the oldest.
    pub fn subscribe(&self) -> broadcast::Receiver<LinkEvent> {
        self.inner.shared.subscribe()
    }

    /// Sends a request to the plugin and waits for its result.
    ///
    /// - `kind` is the request type: `export`, `status` or `ping`. The
    ///   plugin answers any other with an error.
    /// - `body` holds the request's fields, as a JSON object, or null.
    /// - `on_progress` receives each `progress` stage, such as `exporting`.
    ///
    /// Returns the plugin's whole `result` message: `type`, `id`,
    /// `replyTo`, `ok` and the answer's own fields. Fails at once when no
    /// plugin is connected, and when the plugin answers with an error,
    /// disconnects, or does not answer within `timeout`.
    pub async fn request<F: FnMut(&str)>(
        &self,
        kind: &str,
        body: Value,
        timeout: Duration,
        mut on_progress: F,
    ) -> Result<Value, LinkError> {
        let mut message = match body {
            Value::Object(fields) => fields,
            Value::Null => serde_json::Map::new(),
            _ => return Err(LinkError::BadBody),
        };
        let id = protocol::new_id();
        message.insert("type".into(), kind.into());
        message.insert("id".into(), id.clone().into());
        let text = Value::Object(message).to_string();

        let shared = &self.inner.shared;
        let mut replies = shared.send_request(&id, text)?;
        let _forget = Forget { shared, id: &id };
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                reply = replies.recv() => match reply {
                    Some(Reply::Progress(stage)) => on_progress(&stage),
                    Some(Reply::Done(outcome)) => return outcome,
                    None => return Err(LinkError::Closed),
                },
                () = &mut deadline => return Err(LinkError::Timeout(timeout)),
            }
        }
    }

    /// [`Link::request`] for a thread outside the tokio runtime. It blocks
    /// the thread until the request ends. Panics if called from async code.
    pub fn request_blocking<F: FnMut(&str)>(
        &self,
        kind: &str,
        body: Value,
        timeout: Duration,
        on_progress: F,
    ) -> Result<Value, LinkError> {
        self.inner
            .runtime
            .block_on(self.request(kind, body, timeout, on_progress))
    }

    /// Stops listening and closes every connection. Requests waiting fail
    /// with [`LinkError::Closed`], and a connected plugin is reported
    /// disconnected. The link file stays, so the secret survives restarts.
    pub async fn shutdown(&self) {
        self.inner.shared.shutdown().await;
    }
}

/// Forgets a request when [`Link::request`] returns or is dropped.
struct Forget<'a> {
    shared: &'a Shared,
    id: &'a str,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.shared.forget_request(self.id);
    }
}
