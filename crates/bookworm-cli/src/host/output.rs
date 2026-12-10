//! Standard output: replies and events, one JSON object per line.
//!
//! One thread owns standard output. Everyone else hands it lines through a
//! channel, so lines never interleave and a slow reader never blocks the
//! runtime. Each line is flushed as soon as it is written.

use std::io::Write;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bookworm_engine::{EngineError, Event};
use serde::Serialize;

use super::log;

enum Message {
    Line(String),
    /// Answered once every line before it is written.
    Flush(mpsc::Sender<()>),
}

#[derive(Serialize)]
struct Reply<'a, T> {
    id: &'a str,
    result: &'a T,
}

#[derive(Serialize)]
struct ErrorReply<'a> {
    id: &'a str,
    error: &'a EngineError,
}

/// A handle to the writer. Clones share it.
#[derive(Clone)]
pub struct Output {
    sender: mpsc::Sender<Message>,
}

impl Output {
    /// Starts the writer thread on standard output.
    pub fn start() -> Output {
        Self::start_with(std::io::stdout())
    }

    /// A writer that drops every line, for tests.
    #[cfg(test)]
    pub fn discard() -> Output {
        Self::start_with(std::io::sink())
    }

    fn start_with(mut target: impl Write + Send + 'static) -> Output {
        let (sender, receiver) = mpsc::channel::<Message>();
        thread::Builder::new()
            .name("stdout".into())
            .spawn(move || {
                // After a failed write the app has gone; lines are dropped.
                let mut broken = false;
                for message in receiver {
                    match message {
                        Message::Line(line) if !broken => {
                            if let Err(error) = target.write_all(line.as_bytes()).and_then(|()| target.flush()) {
                                log(&format!("cannot write to standard output: {error}"));
                                broken = true;
                            }
                        }
                        Message::Line(_) => {}
                        Message::Flush(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .unwrap_or_else(|error| panic!("cannot start the output thread: {error}"));
        Output { sender }
    }

    /// Writes one value as a line. A value that cannot be written as JSON,
    /// such as a path that is not UTF-8, is logged and dropped.
    pub fn send(&self, value: &impl Serialize) {
        if let Err(error) = self.try_send(value) {
            log(&format!("cannot write a message as JSON: {error}"));
        }
    }

    fn try_send(&self, value: &impl Serialize) -> Result<(), serde_json::Error> {
        let mut line = serde_json::to_string(value)?;
        line.push('\n');
        let _ = self.sender.send(Message::Line(line));
        Ok(())
    }

    pub fn event(&self, event: &Event) {
        self.send(event);
    }

    /// A successful reply: `{"id", "result"}`. A result that cannot be
    /// written as JSON becomes a `failed` reply, so the request is still
    /// answered.
    pub fn result(&self, id: &str, result: &impl Serialize) {
        if let Err(error) = self.try_send(&Reply { id, result }) {
            self.error(
                id,
                &EngineError::failed(format!("The result could not be written as JSON: {error}")),
            );
        }
    }

    /// An error reply: `{"id", "error": {"code", "message"}}`.
    pub fn error(&self, id: &str, error: &EngineError) {
        self.send(&ErrorReply { id, error });
    }

    /// A reply from a method's outcome.
    pub fn reply<T: Serialize>(&self, id: &str, outcome: &Result<T, EngineError>) {
        match outcome {
            Ok(result) => self.result(id, result),
            Err(error) => self.error(id, error),
        }
    }

    /// Waits until every line sent so far is written, or `timeout` passes.
    pub fn flush(&self, timeout: Duration) {
        let (done, wait) = mpsc::channel();
        if self.sender.send(Message::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(timeout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("buffer").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn replies_and_events_are_single_lines() {
        let buffer = Shared::default();
        let out = Output::start_with(buffer.clone());
        out.event(&Event::warning("careful"));
        out.result("r1", &json!({"a": 1}));
        out.error("r2", &EngineError::not_found("No project with ID x"));
        out.reply::<Value>("r3", &Ok(json!({})));
        out.flush(Duration::from_secs(5));
        let text = String::from_utf8(buffer.0.lock().expect("buffer").clone()).expect("UTF-8");
        assert!(text.ends_with('\n'));
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("a JSON line"))
            .collect();
        assert_eq!(
            lines,
            [
                json!({"event": "warning", "data": {"message": "careful"}}),
                json!({"id": "r1", "result": {"a": 1}}),
                json!({"id": "r2", "error": {"code": "not_found", "message": "No project with ID x"}}),
                json!({"id": "r3", "result": {}}),
            ]
        );
    }
}
