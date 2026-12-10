//! The BookWorm engine library: everything the engine does except talking
//! to the app and to InDesign (`prd/engine-protocol.md`).
//!
//! The Mac app runs `bookworm engine`, a host in `bookworm-cli` that reads
//! JSON lines on standard input and writes replies and events on standard
//! output. The host owns the async runtime and the plugin link; this crate
//! is synchronous and does no input, output or networking of its own.
//!
//! The pieces:
//!
//! - [`data`]: where the data folder is ([`resolve_data_dir`]), its layout
//!   ([`DataDir`]) and its exclusive lock ([`DataDir::lock`]).
//! - [`projects`]: the project list, `projects.json`, written atomically.
//! - [`Engine`]: one per data folder. Its methods match the protocol's:
//!   `status`, `projects.*`, `snapshot`, `snapshots.list`, `labels.set`,
//!   `compare` and `restore`.
//! - The snapshot pipeline ([`Engine::snapshot_project`]): scan, detect
//!   changes, stage, extract text, commit, push, empty the staging folder.
//! - [`text`]: the [`TextSource`] trait, the converter's source and
//!   [`TextChain`], so "plugin, else converter, else text pending" is one
//!   value.
//! - [`schedule`]: pure functions for the daily schedule and catch-ups.
//! - [`api`]: the protocol's JSON shapes, and [`EngineError`] with its
//!   error codes.
//!
//! How the host uses it:
//!
//! 1. Resolve the data folder, open it, take the lock (on
//!    [`LockError::Held`] send `fatal` and exit with code 3), then open the
//!    [`Engine`] and send [`Engine::ready_event`].
//! 2. For each request line, parse `method` and `params` with
//!    [`Request::parse`] and call the matching method. Serialize its result
//!    as the reply's `result`, or its [`EngineError`] as the reply's
//!    `error`.
//! 3. Run snapshots off the runtime's threads, one at a time from a queue,
//!    with a [`TextSource`] for the moment (the plugin's when it is
//!    connected, then the converter) and a callback that writes each
//!    [`Event`] as a line.
//! 4. Once a minute, call [`Engine::due_snapshots`] with the time of the
//!    previous check (None the first time) and queue what it returns.
//!
//! The engine is `Send` and `Sync`: share it in an `Arc`, so that a
//! snapshot running on one thread does not block other requests.
//!
//! ```no_run
//! use bookworm_engine::{
//!     ConverterSource, DataDir, Engine, EngineOptions, Request, TextChain, resolve_data_dir,
//! };
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let root = resolve_data_dir(None).ok_or("no home folder")?;
//! let data = DataDir::open(root)?;
//! let _lock = data.lock()?;
//! let engine = Engine::open(data, EngineOptions::default())?;
//! println!("{}", serde_json::to_string(&engine.ready_event())?);
//!
//! let source = TextChain::new().then(ConverterSource);
//! if let Request::Snapshot(params) = Request::parse("snapshot", None)? {
//!     let reply = engine.snapshot(params, &source, &mut |event| {
//!         println!("{}", serde_json::to_string(&event).unwrap_or_default());
//!     })?;
//!     println!("{}", serde_json::to_string(&reply)?);
//! }
//! # Ok(())
//! # }
//! ```

pub mod api;
mod compare;
pub mod data;
mod engine;
mod error;
pub mod projects;
mod restore;
pub mod schedule;
mod snapshot;
pub mod text;

pub use api::*;
pub use compare::COMPARE_FORMAT;
pub use data::{DATA_DIR_ENV, DataDir, EngineLock, LockError, resolve_data_dir};
pub use engine::{Clock, DEFAULT_LIST_LIMIT, DueSnapshot, Engine, EngineOptions, SystemClock};
pub use error::{EngineError, ErrorCode};
pub use snapshot::SnapshotRequest;
pub use text::{
    ConverterSource, ExtractError, ExtractRequest, Extracted, NoText, TextChain, TextSource, read_plugin_export,
};

/// The store's trigger, as snapshots record it and events report it.
pub use bookworm_store::Trigger;
