//! `bookworm engine` with the real plugin client: `plugin/src/link.js`,
//! run by Node from `tests/plugin-client.js`, connects to the engine's
//! link, exports staged copies and asks for snapshots from InDesign.
//!
//! Without Node 22 or later on the PATH the test says why and passes.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use bookworm_core::ExtractorKind;
use bookworm_store::ProjectRepo;
use common::{Engine, WAIT, idml, node_available, project_folder, write};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The plugin client, running.
struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    reports: Receiver<Value>,
}

impl Client {
    fn start(link_file: &Path, idml: &Path) -> Client {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plugin-client.js");
        let mut child = Command::new("node")
            .arg(script)
            .arg(link_file)
            .arg(idml)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("node runs");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, reports) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let value: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad report ({e}): {line}"));
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        Client {
            stdin: child.stdin.take(),
            child,
            reports,
        }
    }

    /// Waits for a report with this name; others before it are dropped.
    fn report(&self, name: &str) -> Value {
        loop {
            let report = self
                .reports
                .recv_timeout(WAIT)
                .unwrap_or_else(|e| panic!("no {name} report from the plugin client: {e}"));
            if report["event"] == name {
                return report;
            }
        }
    }

    fn say(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("open");
        writeln!(stdin, "{line}").expect("write");
        stdin.flush().expect("flush");
    }

    fn stop(&mut self) {
        self.stdin = None;
        self.report("stopped");
        let _ = self.child.wait();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Every event up to and including the first with this name.
fn events_until(engine: &mut Engine, name: &str) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let line = engine.next().expect("a line");
        let done = line["event"] == name;
        seen.push(line);
        if done {
            return seen;
        }
    }
}

/// A paragraph's text and page.
type Paragraph = (String, Option<String>);

/// The latest snapshot's one file: its extractor and its text, paragraph
/// by paragraph, with pages.
fn latest_text(data: &Path, project: &str) -> (Option<(ExtractorKind, String)>, Vec<Paragraph>) {
    let repo = ProjectRepo::open(data.join("projects").join(project).join("history")).expect("history");
    let latest = repo.latest().expect("latest").expect("a snapshot");
    let (file, meta) = repo.files(&latest.id).expect("files").remove(0);
    let text = repo.text(&latest.id, &file).expect("text").expect("text was captured");
    let paragraphs = text.stories[0]
        .paragraphs
        .iter()
        .map(|p| (p.text.clone(), p.page.clone()))
        .collect();
    (meta.extractor.map(|e| (e.kind, e.version)), paragraphs)
}

fn staged(path: &Value, staging: &Path) -> PathBuf {
    let path = PathBuf::from(path.as_str().expect("a path"));
    assert!(
        path.starts_with(staging),
        "{} outside {}",
        path.display(),
        staging.display()
    );
    path
}

#[test]
fn snapshots_take_their_text_from_the_plugin() {
    if !node_available() {
        return;
    }
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let staging = data.join("staging");
    let folder = project_folder(dir.path(), "Novel", &["Text for the converter."]);
    let from_plugin = dir.path().join("plugin.idml");
    std::fs::write(&from_plugin, idml(&["Text from the plugin.", "Second paragraph."])).unwrap();

    // The plugin may take 3 seconds over an export, not 10 minutes.
    let mut engine = Engine::start(&data, &["--link-port", "0", "--no-schedule", "--plugin-timeout", "3"]);
    engine.ready();
    let mut client = Client::start(&data.join("link.json"), &from_plugin);
    assert_eq!(client.report("config")["staging"], json!(staging));
    client.report("connected");
    let connected = engine.event("plugin");
    assert_eq!(connected["connected"], true, "{connected}");
    assert_eq!(connected["plugin"], "0.1.0");
    assert_eq!(connected["indesign"], "21.0");
    let status = engine.call("status", Value::Null);
    assert_eq!(status["plugin"]["plugin"], "0.1.0", "{status}");
    assert_eq!(status["plugin"]["indesign"], "21.0");
    assert!(
        ["websocket", "http"].contains(&status["plugin"]["transport"].as_str().unwrap()),
        "{status}"
    );

    // A snapshot: the plugin exports the staged copy, inside the staging
    // folder; the engine is busy meanwhile and still answers.
    let added = engine.call("projects.add", json!({"folder": folder}));
    let id = added["project"]["id"].as_str().unwrap().to_string();
    let asked = engine.send("snapshot", None);
    let request = client.report("request");
    assert_eq!(request["staging"], json!(staging));
    let copy = staged(&request["staged"], &staging);
    assert_eq!(copy.file_name().unwrap(), "01.indd");
    let export = staged(&request["idml"], &staging);
    let map = staged(&request["pagemap"], &staging);
    assert_eq!(export.parent(), copy.parent(), "the export goes beside the staged copy");
    assert_eq!(map.parent(), copy.parent());
    let busy = engine.call("status", Value::Null);
    assert_eq!(busy["busy"], true, "{busy}");
    client.say("go");
    let reply = engine.reply(&asked);
    let result = &reply["result"]["results"][0];
    assert!(result["snapshot"].is_string(), "{reply}");
    assert_eq!(result["textPending"], 0);
    assert_eq!(result["warnings"], json!([]), "{reply}");
    let (extractor, paragraphs) = latest_text(&data, &id);
    assert_eq!(extractor, Some((ExtractorKind::Plugin, "21.0".to_string())));
    assert_eq!(
        paragraphs,
        [
            ("Text from the plugin.".to_string(), Some("7".to_string())),
            ("Second paragraph.".to_string(), Some("7".to_string())),
        ]
    );
    engine.events.clear();

    // A snapshot asked for from InDesign queues a snapshot of the project
    // that holds the document.
    write(
        &folder,
        "Chapters/01.indd",
        &idml(&["Changed for the converter."]),
        2_000_000,
    );
    let document = folder.join("Chapters/01.indd");
    client.say(&format!("snapshot {}", document.display()));
    assert_eq!(client.report("notified")["sent"], true);
    let started = engine.event("snapshot.started");
    assert_eq!(started, json!({"project": id, "trigger": "request"}));
    client.report("request");
    client.say("go");
    let finished = engine.event("snapshot.finished");
    assert!(finished["result"]["snapshot"].is_string(), "{finished}");
    let list = engine.call("snapshots.list", json!({"project": id}));
    assert_eq!(list["snapshots"].as_array().unwrap().len(), 2);
    assert_eq!(list["snapshots"][0]["trigger"], "request");

    // A document in no project: a warning.
    let elsewhere = dir.path().join("Elsewhere/a.indd");
    client.say(&format!("snapshot {}", elsewhere.display()));
    let warning = engine.event("warning");
    assert!(
        warning["message"].as_str().unwrap().contains("in no BookWorm project"),
        "{warning}"
    );

    // When the plugin fails, the converter reads the file, and the owner
    // is told why.
    write(
        &folder,
        "Chapters/01.indd",
        &idml(&["Read by the converter."]),
        3_000_000,
    );
    let asked = engine.send("snapshot", None);
    client.report("request");
    client.say("fail");
    let reply = engine.reply(&asked);
    let result = &reply["result"]["results"][0];
    assert_eq!(result["textPending"], 0, "{reply}");
    let warnings = result["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|w| w.as_str().unwrap().contains("plugin: ")),
        "{reply}"
    );
    let (extractor, paragraphs) = latest_text(&data, &id);
    assert_eq!(extractor.map(|e| e.0), Some(ExtractorKind::Idml));
    assert_eq!(paragraphs, [("Read by the converter.".to_string(), None)]);
    assert!(
        std::fs::read_dir(&staging).unwrap().next().is_none(),
        "staging is emptied"
    );

    // When the plugin does not answer in time, the converter reads the
    // file.
    write(
        &folder,
        "Chapters/01.indd",
        &idml(&["Read after a timeout."]),
        4_000_000,
    );
    let asked = engine.send("snapshot", None);
    client.report("request");
    let reply = engine.reply(&asked);
    let result = &reply["result"]["results"][0];
    assert_eq!(result["textPending"], 0, "{reply}");
    let warnings = result["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|w| w.as_str().unwrap().contains("did not answer")),
        "{reply}"
    );
    let (extractor, _) = latest_text(&data, &id);
    assert_eq!(extractor.map(|e| e.0), Some(ExtractorKind::Idml));

    // InDesign goes away.
    client.stop();
    let events = events_until(&mut engine, "plugin");
    let gone = &events.last().unwrap()["data"];
    assert_eq!(gone, &json!({"connected": false}));
    assert_eq!(engine.call("status", Value::Null)["plugin"], Value::Null);

    engine.close_input();
    assert_eq!(engine.wait_exit(Duration::from_secs(5)).code(), Some(0));
}
