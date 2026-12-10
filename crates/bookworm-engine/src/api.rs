//! The protocol's JSON shapes: method parameters, results and events
//! (engine protocol, "Shared shapes", "Methods" and "Events").
//!
//! Results and events serialize to exactly the protocol's shapes, with
//! `camelCase` names and `null` where the protocol has one, so the host
//! writes them as they are. Parameters ignore fields they do not know.

use std::path::PathBuf;

use bookworm_core::Summary;
use bookworm_project::Settings;
use bookworm_store::Trigger;
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{EngineError, ErrorCode};

/// The engine's version, as `ready` and `status` report it.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The protocol version this library speaks.
pub const PROTOCOL_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Shared shapes

/// A project as the menu shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStatus {
    pub id: String,
    pub name: String,
    pub folder: PathBuf,
    pub paused: bool,
    /// None when the project has no snapshot yet.
    pub last_snapshot: Option<LastSnapshot>,
    /// None for a paused project.
    pub next_due: Option<Timestamp>,
    /// Files of the last snapshot whose text is still pending (FU-8).
    /// Books are not counted: they have no text yet.
    pub text_pending: usize,
    /// Why the last snapshot failed, if it did.
    pub last_error: Option<String>,
    /// None when no remote is set.
    pub remote: Option<RemoteStatus>,
    /// Not in the protocol's shape: the project's settings, so the app can
    /// show them and send them back changed to `projects.update`.
    pub settings: Settings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastSnapshot {
    pub id: String,
    pub time: Timestamp,
    pub trigger: Trigger,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub configured: bool,
    /// When the last push was tried; None before the first.
    pub last_push: Option<Timestamp>,
    /// Whether it worked; None before the first.
    pub last_push_ok: Option<bool>,
    /// Not in the protocol's shape: when a push last worked, so the app can
    /// tell when pushes have failed for 24 hours (ST-6).
    pub last_push_succeeded: Option<Timestamp>,
    /// Not in the protocol's shape: why the last push failed.
    pub last_push_error: Option<String>,
}

/// One project's snapshot, requested or scheduled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotResult {
    pub project: String,
    /// None when nothing changed or the snapshot failed.
    pub snapshot: Option<String>,
    pub unchanged: bool,
    /// Files in the snapshot; for an unchanged project, in its last one.
    pub files: usize,
    /// Files added, changed or removed since the snapshot before.
    pub changed: usize,
    /// Files whose text is pending.
    pub text_pending: usize,
    /// None when no remote is set; false when the push failed. A failed
    /// push is not an error: the snapshot is safe locally (ST-6).
    pub pushed: Option<bool>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Results

/// The result of a method that returns nothing: `{}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Empty {}

/// The plugin's connection, which the host knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub transport: Transport,
    /// The plugin's version.
    pub plugin: String,
    /// InDesign's version.
    pub indesign: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Websocket,
    Http,
}

/// `status`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusResult {
    pub engine: String,
    pub protocol: u32,
    pub data_dir: PathBuf,
    /// None when no plugin is connected.
    pub plugin: Option<PluginInfo>,
    pub projects: Vec<ProjectStatus>,
    /// True while a snapshot runs or waits.
    pub busy: bool,
}

/// `projects.list`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectsResult {
    pub projects: Vec<ProjectStatus>,
}

/// `projects.add`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AddResult {
    pub project: ProjectStatus,
    /// Overlaps with other projects' folders (PR-9).
    pub warnings: Vec<String>,
}

/// `projects.update`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectResult {
    pub project: ProjectStatus,
}

/// `snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotReply {
    pub results: Vec<SnapshotResult>,
}

/// `snapshots.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotsResult {
    /// Newest first.
    pub snapshots: Vec<SnapshotEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotEntry {
    pub id: String,
    pub time: Timestamp,
    pub trigger: Trigger,
    pub label: Option<String>,
    pub note: Option<String>,
    /// Files in the snapshot.
    pub files: usize,
    /// Files added, changed or removed since the snapshot before.
    pub changed: usize,
    pub text_pending: usize,
}

/// `compare`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompareResult {
    /// The Markdown report.
    pub markdown: PathBuf,
    /// The JSON report.
    pub json: PathBuf,
    /// The totals over every compared file, as in `bookworm.diff/1`.
    pub summary: Summary,
}

/// `restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreResult {
    pub restored: Vec<RestoredEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoredEntry {
    /// The file's ID.
    pub file: String,
    /// Where it was written.
    pub path: PathBuf,
    /// Its size.
    pub bytes: u64,
}

// ---------------------------------------------------------------------------
// Parameters

/// `projects.add`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddParams {
    pub folder: PathBuf,
    #[serde(default)]
    pub name: Option<String>,
    /// Exclude patterns: see `bookworm_project::Settings::exclude`.
    #[serde(default)]
    pub excludes: Option<Vec<String>>,
}

/// `projects.update`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateParams {
    pub project: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub paused: Option<bool>,
    /// The whole settings object, as `bookworm_project::Settings` writes
    /// it. Its `name` and `root` may be left out.
    #[serde(default)]
    pub settings: Option<serde_json::Value>,
}

/// `projects.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveParams {
    pub project: String,
    #[serde(default)]
    pub delete_history: bool,
}

/// `snapshot`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotParams {
    /// Without it, every project that is not paused.
    #[serde(default)]
    pub projects: Option<Vec<String>>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// `snapshots.list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSnapshotsParams {
    pub project: String,
    /// 50 when left out.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// `labels.set`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelParams {
    pub project: String,
    pub snapshot: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// `compare`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareParams {
    pub project: String,
    /// A snapshot ID, or `previous`: the snapshot before `new`.
    pub old: String,
    /// A snapshot ID, or `latest`.
    pub new: String,
    #[serde(default)]
    pub ignore_punctuation: bool,
}

/// `restore`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreParams {
    pub project: String,
    pub snapshot: String,
    /// An absolute path: a missing folder or an empty one.
    pub target: PathBuf,
    /// File IDs; without them, the whole snapshot.
    #[serde(default)]
    pub files: Option<Vec<String>>,
}

/// A request's method and parameters, checked. The host parses each line's
/// `method` and `params` into one, then calls the matching method of
/// [`crate::Engine`].
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Status,
    ProjectsList,
    ProjectsAdd(AddParams),
    ProjectsUpdate(UpdateParams),
    ProjectsRemove(RemoveParams),
    Snapshot(SnapshotParams),
    SnapshotsList(ListSnapshotsParams),
    LabelsSet(LabelParams),
    Compare(CompareParams),
    Restore(RestoreParams),
    Shutdown,
}

impl Request {
    /// Checks a method's name and parameters: `unknown_method` for a name
    /// the protocol does not have, `bad_request` for parameters that are
    /// missing or of the wrong type. Parameters may be left out, or null,
    /// for methods that take none.
    pub fn parse(method: &str, params: Option<serde_json::Value>) -> Result<Request, EngineError> {
        let params = params.unwrap_or(serde_json::Value::Null);
        Ok(match method {
            "status" => Request::Status,
            "projects.list" => Request::ProjectsList,
            "projects.add" => Request::ProjectsAdd(parse_params(method, params)?),
            "projects.update" => Request::ProjectsUpdate(parse_params(method, params)?),
            "projects.remove" => Request::ProjectsRemove(parse_params(method, params)?),
            "snapshot" => Request::Snapshot(if params.is_null() {
                SnapshotParams::default()
            } else {
                parse_params(method, params)?
            }),
            "snapshots.list" => Request::SnapshotsList(parse_params(method, params)?),
            "labels.set" => Request::LabelsSet(parse_params(method, params)?),
            "compare" => Request::Compare(parse_params(method, params)?),
            "restore" => Request::Restore(parse_params(method, params)?),
            "shutdown" => Request::Shutdown,
            _ => {
                return Err(EngineError::new(
                    ErrorCode::UnknownMethod,
                    format!("No method {method:?}"),
                ));
            }
        })
    }
}

fn parse_params<T: DeserializeOwned>(method: &str, params: serde_json::Value) -> Result<T, EngineError> {
    if params.is_null() {
        return Err(EngineError::bad_request(format!("{method} needs parameters")));
    }
    serde_json::from_value(params).map_err(|e| EngineError::bad_request(format!("Bad parameters for {method}: {e}")))
}

// ---------------------------------------------------------------------------
// Events

/// An event the engine sends unprompted. It serializes to the whole line,
/// `{"event": "snapshot.progress", "data": {…}}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum Event {
    #[serde(rename = "ready")]
    Ready(ReadyData),
    #[serde(rename = "plugin")]
    Plugin(PluginEvent),
    #[serde(rename = "snapshot.started")]
    SnapshotStarted(SnapshotStarted),
    #[serde(rename = "snapshot.progress")]
    SnapshotProgress(Progress),
    #[serde(rename = "snapshot.finished")]
    SnapshotFinished(SnapshotFinished),
    #[serde(rename = "warning")]
    Warning(WarningData),
    #[serde(rename = "fatal")]
    Fatal(FatalData),
}

impl Event {
    /// The event's name, as `snapshot.progress`.
    pub fn name(&self) -> &'static str {
        match self {
            Event::Ready(_) => "ready",
            Event::Plugin(_) => "plugin",
            Event::SnapshotStarted(_) => "snapshot.started",
            Event::SnapshotProgress(_) => "snapshot.progress",
            Event::SnapshotFinished(_) => "snapshot.finished",
            Event::Warning(_) => "warning",
            Event::Fatal(_) => "fatal",
        }
    }

    /// A warning that is not about one project.
    pub fn warning(message: impl Into<String>) -> Event {
        Event::Warning(WarningData {
            project: None,
            message: message.into(),
        })
    }

    pub fn fatal(message: impl Into<String>) -> Event {
        Event::Fatal(FatalData {
            message: message.into(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadyData {
    pub engine: String,
    pub protocol: u32,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginEvent {
    pub connected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<Transport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indesign: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotStarted {
    pub project: String,
    pub trigger: Trigger,
}

/// A step of the snapshot pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Scan,
    Stage,
    Extract,
    Commit,
    Push,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub project: String,
    pub stage: Stage,
    /// Files done so far in this stage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    /// The file being worked on, relative to the project folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotFinished {
    pub result: SnapshotResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WarningData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FatalData {
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn time(text: &str) -> Timestamp {
        text.parse().expect("time")
    }

    #[test]
    fn project_status_shape() {
        let status = ProjectStatus {
            id: "novel-3f2a1c".into(),
            name: "Novel".into(),
            folder: "/Users/me/Books/Novel".into(),
            paused: false,
            last_snapshot: Some(LastSnapshot {
                id: "20261210T080000Z-a1b2c3".into(),
                time: time("2026-12-10T08:00:00Z"),
                trigger: Trigger::Daily,
                label: None,
            }),
            next_due: Some(time("2026-12-11T07:00:00Z")),
            text_pending: 0,
            last_error: None,
            remote: Some(RemoteStatus {
                configured: true,
                last_push: Some(time("2026-12-10T08:00:04Z")),
                last_push_ok: Some(true),
                last_push_succeeded: Some(time("2026-12-10T08:00:04Z")),
                last_push_error: None,
            }),
            settings: Settings::new("Novel", "/Users/me/Books/Novel"),
        };
        let mut value = serde_json::to_value(&status).expect("json");
        value.as_object_mut().expect("object").remove("settings");
        value["remote"]
            .as_object_mut()
            .expect("object")
            .remove("lastPushSucceeded");
        value["remote"].as_object_mut().expect("object").remove("lastPushError");
        assert_eq!(
            value,
            json!({
                "id": "novel-3f2a1c",
                "name": "Novel",
                "folder": "/Users/me/Books/Novel",
                "paused": false,
                "lastSnapshot": {"id": "20261210T080000Z-a1b2c3", "time": "2026-12-10T08:00:00Z", "trigger": "daily", "label": null},
                "nextDue": "2026-12-11T07:00:00Z",
                "textPending": 0,
                "lastError": null,
                "remote": {"configured": true, "lastPush": "2026-12-10T08:00:04Z", "lastPushOk": true}
            })
        );
        let none = ProjectStatus {
            last_snapshot: None,
            next_due: None,
            remote: None,
            ..status
        };
        let value = serde_json::to_value(&none).expect("json");
        assert_eq!(value["lastSnapshot"], json!(null));
        assert_eq!(value["nextDue"], json!(null));
        assert_eq!(value["remote"], json!(null));
    }

    #[test]
    fn snapshot_result_shape() {
        let result = SnapshotResult {
            project: "novel-3f2a1c".into(),
            snapshot: Some("20261210T080000Z-a1b2c3".into()),
            unchanged: false,
            files: 12,
            changed: 3,
            text_pending: 1,
            pushed: Some(true),
            warnings: vec!["Chapters/ch09.indd is online only; it was skipped".into()],
            error: None,
        };
        assert_eq!(
            serde_json::to_value(&result).expect("json"),
            json!({
                "project": "novel-3f2a1c",
                "snapshot": "20261210T080000Z-a1b2c3",
                "unchanged": false,
                "files": 12,
                "changed": 3,
                "textPending": 1,
                "pushed": true,
                "warnings": ["Chapters/ch09.indd is online only; it was skipped"],
                "error": null
            })
        );
        let unchanged = SnapshotResult {
            snapshot: None,
            unchanged: true,
            pushed: None,
            ..result
        };
        let value = serde_json::to_value(&unchanged).expect("json");
        assert_eq!(value["snapshot"], json!(null));
        assert_eq!(value["pushed"], json!(null));
    }

    #[test]
    fn event_lines() {
        let progress = Event::SnapshotProgress(Progress {
            project: "novel-3f2a1c".into(),
            stage: Stage::Extract,
            done: Some(2),
            total: Some(5),
            file: None,
        });
        assert_eq!(progress.name(), "snapshot.progress");
        assert_eq!(
            serde_json::to_value(&progress).expect("json"),
            json!({"event": "snapshot.progress", "data": {"project": "novel-3f2a1c", "stage": "extract", "done": 2, "total": 5}})
        );
        let ready = Event::Ready(ReadyData {
            engine: ENGINE_VERSION.into(),
            protocol: PROTOCOL_VERSION,
            data_dir: "/data".into(),
        });
        assert_eq!(
            serde_json::to_value(&ready).expect("json"),
            json!({"event": "ready", "data": {"engine": ENGINE_VERSION, "protocol": 1, "dataDir": "/data"}})
        );
        let started = Event::SnapshotStarted(SnapshotStarted {
            project: "p".into(),
            trigger: Trigger::CatchUp,
        });
        assert_eq!(
            serde_json::to_value(&started).expect("json"),
            json!({"event": "snapshot.started", "data": {"project": "p", "trigger": "catch-up"}})
        );
        assert_eq!(
            serde_json::to_value(Event::warning("careful")).expect("json"),
            json!({"event": "warning", "data": {"message": "careful"}})
        );
        assert_eq!(
            serde_json::to_value(Event::fatal("locked")).expect("json"),
            json!({"event": "fatal", "data": {"message": "locked"}})
        );
        let plugin = Event::Plugin(PluginEvent {
            connected: true,
            transport: Some(Transport::Websocket),
            plugin: Some("1.0.0".into()),
            indesign: Some("21.2".into()),
        });
        assert_eq!(
            serde_json::to_value(&plugin).expect("json"),
            json!({"event": "plugin", "data": {"connected": true, "transport": "websocket", "plugin": "1.0.0", "indesign": "21.2"}})
        );
    }

    #[test]
    fn requests_parse_or_say_why_not() {
        assert_eq!(Request::parse("status", None).expect("status"), Request::Status);
        assert_eq!(
            Request::parse("snapshot", None).expect("snapshot"),
            Request::Snapshot(SnapshotParams::default())
        );
        assert_eq!(
            Request::parse(
                "snapshot",
                Some(json!({"projects": ["a"], "label": "Sent to editor", "extra": 1}))
            )
            .expect("snapshot"),
            Request::Snapshot(SnapshotParams {
                projects: Some(vec!["a".into()]),
                label: Some("Sent to editor".into()),
                note: None,
            })
        );
        assert_eq!(
            Request::parse("projects.remove", Some(json!({"project": "a", "deleteHistory": true}))).expect("remove"),
            Request::ProjectsRemove(RemoveParams {
                project: "a".into(),
                delete_history: true,
            })
        );
        assert_eq!(
            Request::parse(
                "compare",
                Some(json!({"project": "a", "old": "previous", "new": "latest", "ignorePunctuation": true}))
            )
            .expect("compare"),
            Request::Compare(CompareParams {
                project: "a".into(),
                old: "previous".into(),
                new: "latest".into(),
                ignore_punctuation: true,
            })
        );
        let unknown = Request::parse("projects.rename", None).expect_err("unknown");
        assert_eq!(unknown.code, ErrorCode::UnknownMethod);
        let missing = Request::parse("projects.add", None).expect_err("no params");
        assert_eq!(missing.code, ErrorCode::BadRequest);
        let wrong = Request::parse("projects.remove", Some(json!({"project": 5}))).expect_err("wrong type");
        assert_eq!(wrong.code, ErrorCode::BadRequest);
        assert_eq!(serde_json::to_value(Empty {}).expect("json"), json!({}));
    }
}
