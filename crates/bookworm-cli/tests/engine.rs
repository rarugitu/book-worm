//! `bookworm engine` as the app runs it: the real binary in a temporary
//! data folder, spoken to in JSON lines (prd/engine-protocol.md).

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{Engine, idml, project_folder, write};
use serde_json::{Value, json};
use tempfile::TempDir;

/// How long a clean exit may take.
const EXIT: Duration = Duration::from_secs(5);

/// The engine without the link and without the schedule, so that tests
/// see only the snapshots they ask for.
fn quiet(data: &Path) -> Engine {
    Engine::start(data, &["--no-link", "--no-schedule"])
}

fn add(engine: &mut Engine, folder: &Path) -> String {
    let added = engine.call("projects.add", json!({"folder": folder}));
    added["project"]["id"].as_str().expect("an ID").to_string()
}

#[test]
fn ready_comes_first_then_status() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let mut engine = quiet(&data);
    let ready = engine.ready();
    assert_eq!(ready["protocol"], 1);
    assert_eq!(ready["engine"], env!("CARGO_PKG_VERSION"));
    assert_eq!(ready["dataDir"], json!(data));

    let status = engine.call("status", Value::Null);
    assert_eq!(status["protocol"], 1);
    assert_eq!(status["dataDir"], json!(data));
    assert_eq!(status["plugin"], Value::Null);
    assert_eq!(status["projects"], json!([]));
    assert_eq!(status["busy"], false);
    // Parameters may be left out.
    engine.write_line(r#"{"id": "bare", "method": "status"}"#);
    assert_eq!(engine.reply("bare")["result"]["busy"], false);

    // The data folder is laid out as the protocol says.
    for name in ["engine.lock", "projects", "staging", "reports"] {
        assert!(data.join(name).exists(), "{name}");
    }
    assert!(!data.join("link.json").exists(), "no link, no link file");

    let started = Instant::now();
    engine.close_input();
    let status = engine.wait_exit(EXIT);
    assert_eq!(status.code(), Some(0));
    assert!(started.elapsed() < EXIT);
    assert_eq!(engine.rest(), Vec::<Value>::new());
}

#[test]
fn the_data_folder_option_wins() {
    let dir = TempDir::new().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_bookworm"));
    command
        .args(["engine", "--no-link", "--no-schedule", "--data-dir"])
        .arg(dir.path().join("option"))
        .env("BOOKWORM_DATA_DIR", dir.path().join("variable"));
    let mut engine = Engine::spawn(command);
    assert_eq!(engine.ready()["dataDir"], json!(dir.path().join("option")));
    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
    assert!(!dir.path().join("variable").exists());
}

#[test]
fn unknown_methods_and_bad_lines() {
    let dir = TempDir::new().unwrap();
    let mut engine = quiet(&dir.path().join("data"));
    engine.ready();

    assert_eq!(engine.call_error("projects.rename", None), "unknown_method");
    assert_eq!(engine.call_error("projects.add", None), "bad_request");
    assert_eq!(
        engine.call_error("projects.remove", Some(json!({"project": 5}))),
        "bad_request"
    );
    assert_eq!(
        engine.call_error("snapshots.list", Some(json!({"project": "nobody-000000"}))),
        "not_found"
    );
    assert_eq!(
        engine.call_error("snapshot", Some(json!({"projects": ["nobody-000000"]}))),
        "not_found"
    );

    // Not JSON, but the ID can be read: a reply.
    engine.write_line(r#"{"id": "broken", "method": "status""#);
    assert_eq!(engine.reply("broken")["error"]["code"], "bad_request");
    // JSON without a method.
    engine.write_line(r#"{"id": "nomethod"}"#);
    assert_eq!(engine.reply("nomethod")["error"]["code"], "bad_request");

    // No ID to be read: warnings.
    engine.write_line("this is not JSON");
    let warning = engine.event("warning");
    assert!(warning["message"].as_str().unwrap().contains("not JSON"), "{warning}");
    engine.write_line(r#"{"id": 7, "method": "status"}"#);
    engine.event("warning");
    engine.write_line(r#"["status"]"#);
    engine.event("warning");
    // A line over the limit is skipped to its end.
    engine.write_line(&format!(
        r#"{{"id": "long", "method": "status", "pad": "{}"}}"#,
        "x".repeat(2 << 20)
    ));
    let warning = engine.event("warning");
    assert!(warning["message"].as_str().unwrap().contains("longer"), "{warning}");
    // Blank lines are ignored.
    engine.write_line("   ");

    // The engine still works.
    assert_eq!(engine.call("projects.list", Value::Null)["projects"], json!([]));
    assert!(engine.events.is_empty(), "{:?}", engine.events);
    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
}

#[test]
fn projects_snapshots_compare_and_restore() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let folder = project_folder(
        dir.path(),
        "Novel",
        &["Litwo, ojczyzno moja.", "Ty jesteś jak zdrowie."],
    );
    let mut engine = quiet(&data);
    engine.ready();

    let added = engine.call("projects.add", json!({"folder": folder, "name": "Pan Tadeusz"}));
    assert_eq!(added["warnings"], json!([]));
    let project = added["project"].clone();
    let id = project["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("pan-tadeusz-"), "{id}");
    assert_eq!(project["folder"], json!(folder));
    assert_eq!(project["lastSnapshot"], Value::Null);
    assert_eq!(
        engine.call_error("projects.add", Some(json!({"folder": folder}))),
        "conflict"
    );
    let listed = engine.call("projects.list", Value::Null);
    assert_eq!(listed["projects"][0]["id"], json!(id));

    // The first snapshot: events, then the reply.
    let first = engine.call("snapshot", json!({"label": "First draft"}));
    let result = &first["results"][0];
    assert_eq!(result["project"], json!(id));
    assert_eq!(result["unchanged"], false);
    assert_eq!(
        (result["files"].clone(), result["changed"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(result["textPending"], 0);
    assert_eq!(result["pushed"], Value::Null);
    assert_eq!(result["error"], Value::Null);
    let first_id = result["snapshot"].as_str().expect("a snapshot ID").to_string();
    let started = engine.take_events("snapshot.started");
    assert_eq!(started, [json!({"project": id, "trigger": "request"})]);
    let stages: Vec<Value> = engine
        .take_events("snapshot.progress")
        .iter()
        .map(|p| p["stage"].clone())
        .collect();
    for stage in ["scan", "stage", "extract", "commit"] {
        assert!(stages.contains(&json!(stage)), "{stage} in {stages:?}");
    }
    let finished = engine.take_events("snapshot.finished");
    assert_eq!(finished, [json!({"result": result})]);

    // Nothing changed: no snapshot.
    let again = engine.call("snapshot", json!({"projects": [id]}));
    assert_eq!(again["results"][0]["unchanged"], true);
    assert_eq!(again["results"][0]["snapshot"], Value::Null);
    assert_eq!(again["results"][0]["files"], 1);
    engine.take_events("snapshot.started");
    engine.take_events("snapshot.progress");
    engine.take_events("snapshot.finished");

    // A changed chapter: a second snapshot.
    write(
        &folder,
        "Chapters/01.indd",
        &idml(&[
            "Litwo! Ojczyzno moja!",
            "Ty jesteś jak zdrowie.",
            "Ile cię trzeba cenić.",
        ]),
        2_000_000,
    );
    let second = engine.call("snapshot", Value::Null);
    let second_id = second["results"][0]["snapshot"]
        .as_str()
        .expect("a second snapshot")
        .to_string();
    assert_ne!(first_id, second_id);

    let list = engine.call("snapshots.list", json!({"project": id}));
    let snapshots = list["snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0]["id"], json!(second_id), "newest first");
    assert_eq!(snapshots[1]["id"], json!(first_id));
    assert_eq!(snapshots[1]["label"], "First draft");
    assert_eq!(snapshots[1]["trigger"], "request");
    let limited = engine.call("snapshots.list", json!({"project": id, "limit": 1}));
    assert_eq!(limited["snapshots"].as_array().unwrap().len(), 1);
    engine.call(
        "labels.set",
        json!({"project": id, "snapshot": second_id, "label": "Sent to editor"}),
    );
    let status = engine.call("status", Value::Null);
    assert_eq!(status["projects"][0]["lastSnapshot"]["id"], json!(second_id));
    assert_eq!(status["projects"][0]["lastSnapshot"]["label"], "Sent to editor");

    let compared = engine.call("compare", json!({"project": id, "old": "previous", "new": "latest"}));
    assert_eq!(compared["summary"]["paragraphs_inserted"], 1, "{compared}");
    assert_eq!(compared["summary"]["paragraphs_modified"], 1, "{compared}");
    let markdown = Path::new(compared["markdown"].as_str().unwrap());
    assert!(
        markdown.starts_with(data.join("reports").join(&id)),
        "{}",
        markdown.display()
    );
    let report = fs::read_to_string(markdown).unwrap();
    assert!(report.contains("**Ile cię trzeba cenić.**"), "{report}");
    assert!(Path::new(compared["json"].as_str().unwrap()).is_file());

    // Restore the first version into a new folder.
    let target = dir.path().join("Restored");
    let restored = engine.call(
        "restore",
        json!({"project": id, "snapshot": first_id, "target": target}),
    );
    let entries = restored["restored"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{restored}");
    assert_eq!(entries[0]["path"], json!(target.join("Chapters/01.indd")));
    assert_eq!(
        fs::read(target.join("Chapters/01.indd")).unwrap(),
        idml(&["Litwo, ojczyzno moja.", "Ty jesteś jak zdrowie."])
    );
    // Not into a folder that holds files, nor inside the project.
    assert_eq!(
        engine.call_error(
            "restore",
            Some(json!({"project": id, "snapshot": first_id, "target": target}))
        ),
        "refused"
    );
    assert_eq!(
        engine.call_error(
            "restore",
            Some(json!({"project": id, "snapshot": first_id, "target": folder.join("Old")}))
        ),
        "refused"
    );

    engine.call("projects.update", json!({"project": id, "paused": true}));
    engine.call("projects.remove", json!({"project": id, "deleteHistory": false}));
    assert_eq!(engine.call("projects.list", Value::Null)["projects"], json!([]));

    // `shutdown` replies, then the engine exits.
    let started = Instant::now();
    let shutdown = engine.send("shutdown", None);
    assert_eq!(engine.reply(&shutdown)["result"], json!({}));
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
    assert!(started.elapsed() < EXIT);
}

#[test]
fn snapshots_queue_behind_each_other_and_requests_go_on() {
    let dir = TempDir::new().unwrap();
    let mut engine = quiet(&dir.path().join("data"));
    engine.ready();
    let mut ids = Vec::new();
    for name in ["One", "Two", "Three"] {
        let folder = project_folder(dir.path(), name, &[name]);
        ids.push(add(&mut engine, &folder));
    }
    // Three snapshot requests at once, then a status: every request gets
    // exactly one reply.
    let all = engine.send("snapshot", None);
    let one = engine.send("snapshot", Some(json!({"projects": [ids[0]]})));
    let two = engine.send("snapshot", Some(json!({"projects": [ids[1], ids[1]]})));
    let status = engine.send("status", None);
    let mut replies = std::collections::HashMap::new();
    while replies.len() < 4 {
        let line = engine.next().expect("a line");
        if line.get("event").is_some() {
            engine.events.push(line);
        } else {
            let id = line["id"].as_str().unwrap().to_string();
            assert!(replies.insert(id, line).is_none(), "one reply per request");
        }
    }
    assert!(replies[&status]["result"]["busy"].is_boolean());
    let all_results = replies[&all]["result"]["results"].as_array().unwrap();
    let projects: Vec<&Value> = all_results.iter().map(|r| &r["project"]).collect();
    assert_eq!(projects, ids.iter().collect::<Vec<_>>(), "results in the order asked");
    assert!(all_results.iter().all(|r| r["snapshot"].is_string()), "{all_results:?}");
    assert_eq!(replies[&one]["result"]["results"].as_array().unwrap().len(), 1);
    // Asked twice in one request: one snapshot, reported twice.
    let twice = replies[&two]["result"]["results"].as_array().unwrap();
    assert_eq!(twice.len(), 2);
    assert_eq!(twice[0], twice[1]);
    // Snapshots never overlap: each start follows the finish before it.
    let order: Vec<&str> = engine
        .events
        .iter()
        .filter_map(|e| e["event"].as_str())
        .filter(|name| *name != "snapshot.progress")
        .collect();
    for pair in order.chunks(2) {
        assert_eq!(pair, ["snapshot.started", "snapshot.finished"], "{order:?}");
    }
    assert_eq!(engine.call("status", Value::Null)["busy"], false);
    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
}

#[test]
fn a_second_engine_on_the_same_folder_exits_with_3() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let mut first = quiet(&data);
    first.ready();

    let mut second = quiet(&data);
    let fatal = second.next().expect("a line");
    assert_eq!(fatal["event"], "fatal", "{fatal}");
    assert!(
        fatal["data"]["message"].as_str().unwrap().contains("already"),
        "{fatal}"
    );
    assert_eq!(second.wait_exit(EXIT).code(), Some(3));
    assert_eq!(second.rest(), Vec::<Value>::new());

    // The first goes on, and once it is gone the folder is free.
    assert_eq!(first.call("status", Value::Null)["busy"], false);
    first.close_input();
    assert_eq!(first.wait_exit(EXIT).code(), Some(0));
    let mut third = quiet(&data);
    third.ready();
    third.close_input();
    assert_eq!(third.wait_exit(EXIT).code(), Some(0));
}

#[test]
fn a_missed_daily_snapshot_is_caught_up_at_start() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let folder = project_folder(dir.path(), "Novel", &["Ala ma kota."]);
    let mut engine = quiet(&data);
    engine.ready();
    let id = add(&mut engine, &folder);
    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));

    // Added two days ago and never snapshotted on schedule.
    let file = data.join("projects.json");
    let mut list: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let two_days_ago = jiff::Timestamp::now()
        .checked_sub(jiff::SignedDuration::from_hours(48))
        .unwrap();
    list["projects"][0]["created"] = json!(two_days_ago.to_string());
    fs::write(&file, list.to_string()).unwrap();

    let mut engine = Engine::start(&data, &["--no-link"]);
    engine.ready();
    let started = engine.event("snapshot.started");
    assert_eq!(started, json!({"project": id, "trigger": "catch-up"}));
    let finished = engine.event("snapshot.finished");
    assert!(finished["result"]["snapshot"].is_string(), "{finished}");
    let list = engine.call("snapshots.list", json!({"project": id}));
    assert_eq!(list["snapshots"][0]["trigger"], "catch-up");
    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
}

#[test]
fn end_of_input_lets_the_running_snapshot_finish() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let mut engine = quiet(&data);
    engine.ready();
    let mut ids = Vec::new();
    for name in ["One", "Two"] {
        let folder = project_folder(dir.path(), name, &[name]);
        ids.push(add(&mut engine, &folder));
    }
    let asked = engine.send("snapshot", None);
    engine.event("snapshot.started");
    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
    // Every request is answered: by its results if both snapshots ran,
    // or by an error if the second was abandoned.
    let rest = engine.rest();
    let replies: Vec<&Value> = rest.iter().filter(|line| line["id"] == json!(asked)).collect();
    assert_eq!(replies.len(), 1, "{rest:?}");
    let reply = replies[0];
    if let Some(error) = reply.get("error") {
        assert_eq!(error["code"], "failed");
    } else {
        assert_eq!(reply["result"]["results"].as_array().unwrap().len(), 2);
    }
    // At least the first snapshot is in its history.
    let mut engine = quiet(&data);
    engine.ready();
    let list = engine.call("snapshots.list", json!({"project": ids[0]}));
    assert_eq!(list["snapshots"].as_array().unwrap().len(), 1);
    assert!(fs::read_dir(data.join("staging")).unwrap().next().is_none());
    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
}

#[cfg(unix)]
#[test]
fn sigterm_exits_cleanly() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let mut engine = quiet(&data);
    engine.ready();
    let killed = Command::new("kill")
        .args(["-TERM", &engine.pid().to_string()])
        .status()
        .expect("kill runs");
    assert!(killed.success());
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
    // The lock is free again.
    let mut again = quiet(&data);
    again.ready();
    again.close_input();
    assert_eq!(again.wait_exit(EXIT).code(), Some(0));
}

#[test]
fn the_link_writes_its_file_and_status_shows_no_plugin() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    let mut engine = Engine::start(&data, &["--link-port", "0", "--no-schedule"]);
    engine.ready();
    let link: Value = serde_json::from_str(&fs::read_to_string(data.join("link.json")).unwrap()).unwrap();
    assert_eq!(link["staging"], json!(data.join("staging")));
    assert!(link["port"].as_u64().unwrap() > 0);
    assert!(link["secret"].as_str().unwrap().len() >= 32);
    assert_eq!(engine.call("status", Value::Null)["plugin"], Value::Null);

    // A second engine, on another data folder, finds the port taken: it
    // warns and runs without the plugin. Its data folder is given with
    // "..", which the plugin would refuse in the staging folder.
    let port = link["port"].as_u64().unwrap().to_string();
    fs::create_dir_all(dir.path().join("other")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_bookworm"));
    command
        .args(["engine", "--no-schedule", "--link-port", &port, "--data-dir"])
        .arg(dir.path().join("other/../second"));
    let mut second = Engine::spawn(command);
    let resolved = fs::canonicalize(dir.path()).unwrap().join("second");
    assert_eq!(second.ready()["dataDir"], json!(resolved));
    let warning = second.event("warning");
    assert!(
        warning["message"].as_str().unwrap().contains("link did not start"),
        "{warning}"
    );
    assert_eq!(second.call("status", Value::Null)["dataDir"], json!(resolved));
    second.close_input();
    assert_eq!(second.wait_exit(EXIT).code(), Some(0));

    engine.close_input();
    assert_eq!(engine.wait_exit(EXIT).code(), Some(0));
}
