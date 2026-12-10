//! Runs the real `bookworm engine` and speaks its JSON lines.

#![allow(dead_code)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use bookworm_idml::synthetic::IdmlBuilder;
use serde_json::{Value, json};

/// How long a test waits for a line or an exit.
pub const WAIT: Duration = Duration::from_secs(30);

/// A running engine.
pub struct Engine {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
    next_id: usize,
    /// Events seen while waiting for replies, oldest first.
    pub events: Vec<Value>,
}

impl Engine {
    /// Starts `bookworm engine` with these arguments, the data folder in
    /// `BOOKWORM_DATA_DIR`.
    pub fn start(data: &Path, args: &[&str]) -> Engine {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bookworm"));
        command.arg("engine").args(args).env("BOOKWORM_DATA_DIR", data);
        Self::spawn(command)
    }

    pub fn spawn(mut command: Command) -> Engine {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the engine starts");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let value: Value =
                    serde_json::from_str(&line).unwrap_or_else(|e| panic!("not a JSON line ({e}): {line}"));
                assert!(value.is_object(), "not an object: {line}");
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        Engine {
            stdin: child.stdin.take(),
            child,
            lines,
            next_id: 0,
            events: Vec::new(),
        }
    }

    /// The next line, or None when standard output closed.
    pub fn next(&mut self) -> Option<Value> {
        match self.lines.recv_timeout(WAIT) {
            Ok(value) => Some(value),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => panic!("no line from the engine within {WAIT:?}"),
        }
    }

    /// Waits for `ready`, which must be the first line.
    pub fn ready(&mut self) -> Value {
        let first = self.next().expect("a first line");
        assert_eq!(first["event"], "ready", "the first line: {first}");
        first["data"].clone()
    }

    /// Writes a raw line.
    pub fn write_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("input is open");
        stdin.write_all(line.as_bytes()).expect("write");
        stdin.write_all(b"\n").expect("write");
        stdin.flush().expect("flush");
    }

    /// Sends a request and returns its ID.
    pub fn send(&mut self, method: &str, params: Option<Value>) -> String {
        self.next_id += 1;
        let id = format!("t{}", self.next_id);
        let mut request = json!({"id": id, "method": method});
        if let Some(params) = params {
            request["params"] = params;
        }
        self.write_line(&request.to_string());
        id
    }

    /// Waits for the reply to a request; events before it are kept.
    pub fn reply(&mut self, id: &str) -> Value {
        loop {
            let line = self
                .next()
                .unwrap_or_else(|| panic!("the engine stopped before replying to {id}"));
            if line.get("event").is_some() {
                self.events.push(line);
                continue;
            }
            assert_eq!(line["id"], id, "a reply to another request: {line}");
            return line;
        }
    }

    /// Sends a request and returns its result; fails on an error reply.
    pub fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, Some(params));
        let reply = self.reply(&id);
        assert!(reply.get("error").is_none(), "{method} failed: {reply}");
        reply["result"].clone()
    }

    /// Sends a request and returns its error's code.
    pub fn call_error(&mut self, method: &str, params: Option<Value>) -> String {
        let id = self.send(method, params);
        let reply = self.reply(&id);
        reply["error"]["code"]
            .as_str()
            .unwrap_or_else(|| panic!("{method} should fail: {reply}"))
            .to_string()
    }

    /// Waits for an event with this name, among those kept or still to
    /// come; earlier events of other names are kept. Replies are not
    /// expected meanwhile.
    pub fn event(&mut self, name: &str) -> Value {
        if let Some(at) = self.events.iter().position(|e| e["event"] == name) {
            return self.events.remove(at)["data"].clone();
        }
        loop {
            let line = self
                .next()
                .unwrap_or_else(|| panic!("the engine stopped before {name}"));
            assert!(line.get("event").is_some(), "a reply while waiting for {name}: {line}");
            if line["event"] == name {
                return line["data"].clone();
            }
            self.events.push(line);
        }
    }

    /// Takes the kept events with this name.
    pub fn take_events(&mut self, name: &str) -> Vec<Value> {
        let (taken, kept) = std::mem::take(&mut self.events)
            .into_iter()
            .partition(|e| e["event"] == name);
        self.events = kept;
        taken.into_iter().map(|e| e["data"].clone()).collect()
    }

    /// Closes standard input.
    pub fn close_input(&mut self) {
        self.stdin = None;
    }

    /// Waits for the engine to exit, failing after `within`.
    pub fn wait_exit(&mut self, within: Duration) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status;
            }
            if started.elapsed() > within {
                let _ = self.child.kill();
                panic!("the engine did not exit within {within:?}");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Lines left on standard output after the exit.
    pub fn rest(&mut self) -> Vec<Value> {
        let mut rest = Vec::new();
        while let Some(line) = self.next() {
            rest.push(line);
        }
        rest
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// An IDML package with one story, `u100`, on page 1.
pub fn idml(paragraphs: &[&str]) -> Vec<u8> {
    let mut builder = IdmlBuilder::new();
    let page = builder.page("1");
    builder.story("u100", paragraphs).frame("u100", page, 40.0, 40.0);
    builder.build()
}

/// Writes a file and sets its modification time, in seconds. The scanner
/// tracks .indd files only, and the converter source reads IDML packages
/// by their content, so tests put IDML in files named .indd.
pub fn write(folder: &Path, path: &str, bytes: &[u8], mtime: u64) {
    let full = folder.join(path);
    fs::create_dir_all(full.parent().expect("parent")).expect("folders");
    fs::write(&full, bytes).expect("write");
    File::options()
        .write(true)
        .open(&full)
        .expect("open")
        .set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
        .expect("mtime");
}

/// A project folder with one chapter.
pub fn project_folder(root: &Path, name: &str, paragraphs: &[&str]) -> PathBuf {
    let folder = root.join(name);
    write(&folder, "Chapters/01.indd", &idml(paragraphs), 1_000_000);
    folder
}

/// Whether Node 22 or later is on the PATH; says why not otherwise.
pub fn node_available() -> bool {
    let output = match Command::new("node").arg("--version").output() {
        Ok(output) if output.status.success() => output,
        Ok(_) | Err(_) => {
            println!("skipped: `node` is not on the PATH, so the plugin client cannot run");
            return false;
        }
    };
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let major: u32 = version
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|major| major.parse().ok())
        .unwrap_or(0);
    if major < 22 {
        println!("skipped: Node {version} lacks the global WebSocket; the plugin client needs Node 22 or later");
        return false;
    }
    true
}
