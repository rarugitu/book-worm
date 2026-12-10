//! The engine through its public API, in temporary folders: the project
//! list, snapshots, text sources, pushes, labels, compare, restore and the
//! schedule.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use bookworm_core::{ExtractorKind, TextModel};
use bookworm_engine::{
    AddParams, Clock, CompareParams, ConverterSource, DataDir, Engine, EngineOptions, ErrorCode, Event, ExtractError,
    ExtractRequest, Extracted, LabelParams, ListSnapshotsParams, NoText, ProjectStatus, RemoveParams, RestoreParams,
    SnapshotParams, SnapshotRequest, SnapshotResult, Stage, TextChain, TextSource, Trigger, UpdateParams,
};
use bookworm_idml::synthetic::IdmlBuilder;
use bookworm_project::StageOptions;
use bookworm_store::ProjectRepo;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Test doubles

/// A clock the test sets, in Polish time.
struct TestClock(Mutex<Timestamp>);

impl TestClock {
    fn advance(&self, seconds: i64) {
        let mut now = self.0.lock().expect("clock");
        *now += SignedDuration::from_secs(seconds);
    }

    fn set(&self, time: &str) {
        *self.0.lock().expect("clock") = time.parse().expect("time");
    }
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().expect("clock")
    }

    fn time_zone(&self) -> TimeZone {
        TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").expect("zone")
    }
}

/// Reads "documents" written by [`document`]: a first line `TEXT`, then
/// one paragraph per line. Anything else fails. It checks that it only
/// ever sees staged copies.
struct FakeSource {
    name: &'static str,
    kind: ExtractorKind,
    staging: PathBuf,
    calls: AtomicUsize,
    fail_all: bool,
}

impl FakeSource {
    fn new(name: &'static str, kind: ExtractorKind, staging: PathBuf) -> Self {
        Self {
            name,
            kind,
            staging,
            calls: AtomicUsize::new(0),
            fail_all: false,
        }
    }

    fn failing(name: &'static str, staging: PathBuf) -> Self {
        Self {
            fail_all: true,
            ..Self::new(name, ExtractorKind::Plugin, staging)
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

impl TextSource for FakeSource {
    fn name(&self) -> &str {
        self.name
    }

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        assert!(request.file.starts_with(&self.staging), "{}", request.file.display());
        assert_eq!(request.file.parent(), Some(request.staging));
        if self.fail_all {
            return Err(ExtractError::Failed("InDesign did not answer".into()));
        }
        let bytes = fs::read(request.file).map_err(|e| ExtractError::Failed(e.to_string()))?;
        let text = String::from_utf8(bytes).map_err(|_| ExtractError::Failed("not text".into()))?;
        let Some(body) = text.strip_prefix("TEXT\n") else {
            return Err(ExtractError::Failed("unreadable document".into()));
        };
        Ok(Extracted {
            model: model(self.kind, body.lines().collect()),
            warnings: Vec::new(),
        })
    }
}

fn model(kind: ExtractorKind, paragraphs: Vec<&str>) -> TextModel {
    let kind = serde_json::to_value(kind).expect("kind");
    let paragraphs: Vec<_> = paragraphs
        .iter()
        .enumerate()
        .map(|(i, text)| json!({"text": text, "source_index": i}))
        .collect();
    serde_json::from_value(json!({
        "extractor": {"kind": kind, "version": "test"},
        "stories": [{"id": "u1", "paragraphs": paragraphs}],
    }))
    .expect("model")
}

fn document(paragraphs: &[&str]) -> Vec<u8> {
    format!("TEXT\n{}\n", paragraphs.join("\n")).into_bytes()
}

// ---------------------------------------------------------------------------
// Setup

struct Setup {
    _dir: TempDir,
    root: PathBuf,
    clock: Arc<TestClock>,
    engine: Engine,
}

impl Setup {
    fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let root = dir.path().to_path_buf();
        let clock = Arc::new(TestClock(Mutex::new("2026-12-10T09:00:00Z".parse().expect("time"))));
        let engine = open_engine(&root.join("data"), clock.clone());
        Self {
            _dir: dir,
            root,
            clock,
            engine,
        }
    }

    fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    fn staging(&self) -> PathBuf {
        self.data().join("staging")
    }

    /// A project folder with these files, made under the test folder.
    fn folder(&self, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let folder = self.root.join(name);
        fs::create_dir_all(&folder).expect("folder");
        for (path, bytes) in files {
            write(&folder, path, bytes, 1_000_000);
        }
        folder
    }

    fn add(&self, folder: &Path) -> ProjectStatus {
        self.engine
            .add_project(AddParams {
                folder: folder.to_path_buf(),
                name: None,
                excludes: None,
            })
            .expect("added")
            .project
    }

    fn snapshot(&self, id: &str, source: &dyn TextSource) -> SnapshotResult {
        self.clock.advance(60);
        let request = SnapshotRequest {
            trigger: Trigger::Request,
            label: None,
            note: None,
        };
        self.engine
            .snapshot_project(id, &request, source, &mut |_| {})
            .expect("a snapshot result")
    }

    fn fake(&self) -> FakeSource {
        FakeSource::new("plugin", ExtractorKind::Plugin, self.staging())
    }

    fn history(&self, id: &str) -> ProjectRepo {
        ProjectRepo::open(self.data().join("projects").join(id).join("history")).expect("history")
    }
}

fn open_engine(data: &Path, clock: Arc<TestClock>) -> Engine {
    let options = EngineOptions {
        clock,
        stage: StageOptions {
            attempts: 1,
            pause: Duration::ZERO,
        },
        ..EngineOptions::default()
    };
    Engine::open(DataDir::open(data).expect("data folder"), options).expect("engine")
}

/// Writes a file and sets its modification time, in seconds.
fn write(folder: &Path, path: &str, bytes: &[u8], mtime: u64) {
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

/// Every file under a folder with its bytes and modification time.
fn tree(folder: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("list") {
            let path = entry.expect("entry").path();
            let metadata = fs::symlink_metadata(&path).expect("metadata");
            if metadata.is_dir() {
                stack.push(path);
            } else {
                out.push((
                    path.clone(),
                    fs::read(&path).expect("read"),
                    metadata.modified().expect("mtime"),
                ));
            }
        }
    }
    out.sort();
    out
}

fn is_empty_dir(path: &Path) -> bool {
    fs::read_dir(path).map(|mut e| e.next().is_none()).unwrap_or(false)
}

fn git(args: &[&str]) {
    let output = Command::new("git").args(args).output().expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// ---------------------------------------------------------------------------
// The project list

#[test]
fn the_engine_is_shareable_between_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Engine>();
}

#[test]
fn projects_are_added_listed_updated_and_survive_a_restart() {
    let s = Setup::new();
    let folder = s.folder("Pan Tadeusz", &[("Księga 1.indd", &document(&["Litwo!"]))]);
    let added = s
        .engine
        .add_project(AddParams {
            folder: folder.clone(),
            name: None,
            excludes: Some(vec!["Old".into()]),
        })
        .expect("added");
    assert!(added.warnings.is_empty());
    let project = added.project;
    assert_eq!(project.name, "Pan Tadeusz");
    assert!(project.id.starts_with("pan-tadeusz-"), "{}", project.id);
    assert_eq!(project.folder, folder);
    assert!(!project.paused);
    assert_eq!(project.last_snapshot, None);
    assert_eq!(project.remote, None);
    assert_eq!(project.settings.exclude, ["Old"]);
    // 09:00 UTC is 10:00 in Poland, so the next 08:00 is tomorrow's.
    assert_eq!(project.next_due, Some("2026-12-11T07:00:00Z".parse().expect("time")));
    assert!(s.data().join("projects").join(&project.id).join("history").is_dir());

    let updated = s
        .engine
        .update_project(UpdateParams {
            project: project.id.clone(),
            name: Some("Pan Tadeusz, wydanie 2".into()),
            paused: Some(true),
            settings: Some(json!({"snapshot_time": "06:30", "exclude": []})),
        })
        .expect("updated")
        .project;
    assert_eq!(updated.name, "Pan Tadeusz, wydanie 2");
    assert_eq!(updated.settings.name, "Pan Tadeusz, wydanie 2");
    assert!(updated.paused);
    assert_eq!(updated.next_due, None, "paused projects are never due");
    assert_eq!(updated.settings.snapshot_time.to_string(), "06:30");
    assert_eq!(updated.id, project.id, "IDs never change");

    // Bad settings change nothing.
    for (settings, what) in [
        (
            json!({"remote": "https://example.com/novel.git"}),
            "a remote that is not SSH",
        ),
        (json!({"snapshot_time": "25:00"}), "a bad time"),
        (json!({"root": "/elsewhere"}), "another folder"),
        (json!({"colour": "red"}), "an unknown setting"),
        (json!("08:00"), "not an object"),
    ] {
        let error = s
            .engine
            .update_project(UpdateParams {
                project: project.id.clone(),
                name: None,
                paused: None,
                settings: Some(settings),
            })
            .expect_err(what);
        assert_eq!(error.code, ErrorCode::BadRequest, "{what}: {error}");
    }
    let error = s
        .engine
        .update_project(UpdateParams {
            project: project.id.clone(),
            name: Some("  ".into()),
            paused: None,
            settings: None,
        })
        .expect_err("an empty name");
    assert_eq!(error.code, ErrorCode::BadRequest);

    // The list is written to projects.json and read back on restart.
    let listed = s.engine.list_projects().expect("list").projects;
    let reopened = open_engine(&s.data(), s.clock.clone());
    assert_eq!(reopened.list_projects().expect("list").projects, listed);
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(s.data().join("projects.json")).expect("read")).expect("json");
    assert_eq!(json["format"], "bookworm.projects/1");
    assert_eq!(json["projects"][0]["settings"]["name"], "Pan Tadeusz, wydanie 2");
    assert_eq!(json["projects"][0]["paused"], true);

    let missing = s
        .engine
        .update_project(UpdateParams {
            project: "nothing-000000".into(),
            name: None,
            paused: None,
            settings: None,
        })
        .expect_err("no such project");
    assert_eq!(missing.code, ErrorCode::NotFound);
}

#[test]
fn duplicate_and_overlapping_folders() {
    let s = Setup::new();
    let series = s.folder("Series", &[]);
    let book = s.folder("Series/Book one", &[]);
    let first = s.add(&series);

    // The same folder, however it is written, is a conflict.
    for spelling in [series.clone(), series.join("."), series.join("Book one/..")] {
        let error = s
            .engine
            .add_project(AddParams {
                folder: spelling.clone(),
                name: None,
                excludes: None,
            })
            .expect_err("duplicate");
        assert_eq!(error.code, ErrorCode::Conflict, "{}: {error}", spelling.display());
    }
    #[cfg(unix)]
    {
        let link = s.root.join("Link to series");
        std::os::unix::fs::symlink(&series, &link).expect("link");
        let error = s
            .engine
            .add_project(AddParams {
                folder: link,
                name: None,
                excludes: None,
            })
            .expect_err("duplicate through a link");
        assert_eq!(error.code, ErrorCode::Conflict);
    }

    // A folder inside another project's is allowed, with a warning.
    let added = s
        .engine
        .add_project(AddParams {
            folder: book.clone(),
            name: Some("Book one".into()),
            excludes: None,
        })
        .expect("nested project");
    assert_eq!(added.warnings.len(), 1);
    assert!(
        added.warnings[0].contains("lies inside the folder of project \"Series\""),
        "{}",
        added.warnings[0]
    );
    assert_ne!(added.project.id, first.id);

    // Folders that cannot be projects.
    let cases = [
        (PathBuf::from("relative/folder"), ErrorCode::BadRequest),
        (s.root.join("missing"), ErrorCode::BadRequest),
        (s.data(), ErrorCode::Refused),
        (s.data().join("staging"), ErrorCode::Refused),
        (s.root.clone(), ErrorCode::Refused),
    ];
    fs::write(s.root.join("file.indd"), b"x").expect("file");
    for (folder, code) in cases
        .into_iter()
        .chain([(s.root.join("file.indd"), ErrorCode::BadRequest)])
    {
        let error = s
            .engine
            .add_project(AddParams {
                folder: folder.clone(),
                name: None,
                excludes: None,
            })
            .expect_err("refused");
        assert_eq!(error.code, code, "{}: {error}", folder.display());
    }
    let error = s
        .engine
        .add_project(AddParams {
            folder: s.folder("Bad", &[]),
            name: None,
            excludes: Some(vec!["[".into()]),
        })
        .expect_err("bad pattern");
    assert_eq!(error.code, ErrorCode::BadRequest);
    assert_eq!(s.engine.list_projects().expect("list").projects.len(), 2);
}

#[test]
fn removing_a_project_keeps_its_history_unless_asked() {
    let s = Setup::new();
    let kept = s.add(&s.folder("Kept", &[("a.indd", &document(&["A."]))]));
    let deleted = s.add(&s.folder("Deleted", &[("a.indd", &document(&["A."]))]));
    s.snapshot(&kept.id, &s.fake());
    s.snapshot(&deleted.id, &s.fake());

    s.engine
        .remove_project(RemoveParams {
            project: kept.id.clone(),
            delete_history: false,
        })
        .expect("removed");
    assert!(s.data().join("projects").join(&kept.id).join("history").is_dir());
    s.engine
        .remove_project(RemoveParams {
            project: deleted.id.clone(),
            delete_history: true,
        })
        .expect("removed");
    assert!(!s.data().join("projects").join(&deleted.id).exists());
    assert!(s.engine.list_projects().expect("list").projects.is_empty());
    let again = s
        .engine
        .remove_project(RemoveParams {
            project: kept.id.clone(),
            delete_history: false,
        })
        .expect_err("gone");
    assert_eq!(again.code, ErrorCode::NotFound);
    // A new project with the same name never reuses a kept history's ID.
    let readded = s.add(&s.root.join("Kept"));
    assert_ne!(readded.id, kept.id);
    assert_eq!(readded.last_snapshot, None);
}

// ---------------------------------------------------------------------------
// Snapshots

#[test]
fn a_first_snapshot_then_an_unchanged_one() {
    let s = Setup::new();
    let folder = s.folder(
        "Novel",
        &[
            ("Chapters/01.indd", &document(&["Ala ma kota.", "Kot ma Alę."])),
            ("Chapters/02.indd", &document(&["Drugi rozdział."])),
            ("Series.indt", &document(&["Szablon."])),
            ("Novel.indb", b"book bytes"),
            ("Chapters/~01~abc.idlk", b"lock"),
            ("Chapters/02.idml", b"not tracked"),
        ],
    );
    let project = s.add(&folder);
    let before = tree(&folder);
    let source = s.fake();

    let mut events = Vec::new();
    s.clock.advance(60);
    let reply = s
        .engine
        .snapshot(
            SnapshotParams {
                projects: Some(vec![project.id.clone()]),
                label: Some("Sent to editor".into()),
                note: Some("First full draft".into()),
            },
            &source,
            &mut |event| events.push(event),
        )
        .expect("snapshot");
    let result = &reply.results[0];
    assert_eq!(result.error, None);
    assert!(!result.unchanged);
    assert_eq!(result.files, 4);
    assert_eq!(result.changed, 4);
    assert_eq!(result.text_pending, 0);
    assert_eq!(result.pushed, None);
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    let snapshot = result.snapshot.clone().expect("a snapshot ID");
    assert_eq!(source.calls(), 3, "documents and templates, not the book");

    // Events: started, progress through the stages, finished.
    let names: Vec<&str> = events.iter().map(Event::name).collect();
    assert_eq!(names.first(), Some(&"snapshot.started"));
    assert_eq!(names.last(), Some(&"snapshot.finished"));
    let stages: Vec<Stage> = events
        .iter()
        .filter_map(|e| match e {
            Event::SnapshotProgress(p) => Some(p.stage),
            _ => None,
        })
        .collect();
    let mut seen = stages.clone();
    seen.dedup();
    assert_eq!(seen, [Stage::Scan, Stage::Stage, Stage::Extract, Stage::Commit]);
    match &events[0] {
        Event::SnapshotStarted(started) => assert_eq!(started.trigger, Trigger::Request),
        other => panic!("{other:?}"),
    }
    match events.last() {
        Some(Event::SnapshotFinished(finished)) => assert_eq!(&finished.result, result),
        other => panic!("{other:?}"),
    }

    // The history holds the files, their text and the label.
    let repo = s.history(&project.id);
    let latest = repo.latest().expect("latest").expect("a snapshot");
    assert_eq!(latest.id.as_str(), snapshot);
    assert_eq!(latest.trigger, bookworm_store::Trigger::Request);
    let files = repo.files(&latest.id).expect("files");
    let paths: Vec<&str> = files.iter().map(|(_, m)| m.path.as_str()).collect();
    assert_eq!(
        paths,
        ["Chapters/01.indd", "Chapters/02.indd", "Novel.indb", "Series.indt"]
    );
    assert!(files.iter().all(|(_, m)| m.modified_ns == Some(1_000_000_000_000_000)));
    let text = repo.text(&latest.id, &files[0].0).expect("text").expect("some text");
    assert_eq!(text.stories[0].paragraphs[1].text, "Kot ma Alę.");

    let status = s.engine.list_projects().expect("list").projects.remove(0);
    let last = status.last_snapshot.expect("last snapshot");
    assert_eq!(last.id, snapshot);
    assert_eq!(last.label.as_deref(), Some("Sent to editor"));
    assert_eq!(last.time, "2026-12-10T09:01:00Z".parse().expect("time"));
    assert_eq!(status.last_error, None);

    let listed = s
        .engine
        .list_snapshots(ListSnapshotsParams {
            project: project.id.clone(),
            limit: None,
        })
        .expect("list")
        .snapshots;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].note.as_deref(), Some("First full draft"));
    assert_eq!((listed[0].files, listed[0].changed, listed[0].text_pending), (4, 4, 0));

    // Nothing changed: no snapshot, and the extractor is not called.
    let mut events = Vec::new();
    let reply = s
        .engine
        .snapshot(
            SnapshotParams {
                label: Some("Ignored".into()),
                ..SnapshotParams::default()
            },
            &source,
            &mut |event| events.push(event),
        )
        .expect("snapshot");
    let result = &reply.results[0];
    assert!(result.unchanged);
    assert_eq!(result.snapshot, None);
    assert_eq!(result.files, 4);
    assert_eq!(result.changed, 0);
    assert_eq!(result.error, None);
    assert_eq!(result.warnings.len(), 1, "the unused label: {:?}", result.warnings);
    assert_eq!(source.calls(), 3);
    assert_eq!(repo.snapshots().expect("history").len(), 1);
    assert!(matches!(events.last(), Some(Event::SnapshotFinished(_))));

    // The owner's files were only read (AG-4), and staging is empty.
    assert_eq!(tree(&folder), before);
    assert!(is_empty_dir(&s.staging()));
}

#[test]
fn changed_touched_removed_and_online_only_files() {
    let s = Setup::new();
    let folder = s.folder(
        "Novel",
        &[
            ("01.indd", &document(&["Pierwszy."])),
            ("02.indd", &document(&["Drugi."])),
            ("03.indd", &document(&["Trzeci."])),
            ("04.indd", &document(&["Czwarty."])),
        ],
    );
    let project = s.add(&folder);
    let source = s.fake();
    s.snapshot(&project.id, &source);
    let repo = s.history(&project.id);

    // Saved without edits: the same bytes with a new time.
    write(&folder, "02.indd", &document(&["Drugi."]), 2_000_000);
    let result = s.snapshot(&project.id, &source);
    assert!(result.unchanged, "{result:?}");

    // An edit of the same size, read because its time moved; the touched
    // file's new time is recorded with it.
    write(&folder, "01.indd", &document(&["Pierwsza."]), 3_000_000);
    let result = s.snapshot(&project.id, &source);
    assert_eq!(
        (result.unchanged, result.files, result.changed),
        (false, 4, 1),
        "{result:?}"
    );
    let latest = repo.latest().expect("latest").expect("snapshot");
    let meta: Vec<_> = repo.files(&latest.id).expect("files");
    assert_eq!(meta[1].1.modified_ns, Some(2_000_000_000_000_000));
    assert_eq!(meta[0].1.modified_ns, Some(3_000_000_000_000_000));
    let summary = repo.summary(&latest.id).expect("summary");
    assert_eq!(summary.files_changed, 1);
    assert_eq!(summary.text["words_inserted"], 1);

    // A removed file and an online-only one. The online-only file keeps
    // its last version; it is not removed.
    fs::remove_file(folder.join("03.indd")).expect("remove");
    fs::remove_file(folder.join("04.indd")).expect("evict");
    fs::write(folder.join(".04.indd.icloud"), b"placeholder").expect("placeholder");
    fs::write(folder.join(".05.indd.icloud"), b"placeholder").expect("placeholder");
    let result = s.snapshot(&project.id, &source);
    assert_eq!(
        (result.unchanged, result.files, result.changed),
        (false, 3, 1),
        "{result:?}"
    );
    assert_eq!(
        result.warnings,
        [
            "04.indd is online only; it was skipped",
            "05.indd is online only; it was skipped"
        ]
    );
    let latest = repo.latest().expect("latest").expect("snapshot");
    let paths: Vec<String> = repo
        .files(&latest.id)
        .expect("files")
        .into_iter()
        .map(|(_, m)| m.path)
        .collect();
    assert_eq!(paths, ["01.indd", "02.indd", "04.indd"]);
    assert_eq!(repo.summary(&latest.id).expect("summary").files_removed, 1);

    // Nothing else changed: the warnings stay, but no snapshot is taken.
    let result = s.snapshot(&project.id, &source);
    assert!(result.unchanged);
    assert_eq!(result.files, 3);
    assert_eq!(result.warnings.len(), 2);
    assert_eq!(repo.snapshots().expect("history").len(), 3);
}

#[test]
fn text_is_pending_when_extraction_fails_and_chains_fall_back() {
    let s = Setup::new();
    let folder = s.folder(
        "Novel",
        &[
            ("01.indd", &document(&["Tekst."])),
            ("02.indd", b"garbage that no one reads"),
        ],
    );
    let project = s.add(&folder);

    // The plugin fails; the second source reads one file and not the other.
    let chain = TextChain::new()
        .then(FakeSource::failing("plugin", s.staging()))
        .then(FakeSource::new("converter", ExtractorKind::Converter, s.staging()));
    let result = s.snapshot(&project.id, &chain);
    assert_eq!(result.error, None);
    assert_eq!(result.files, 2);
    assert_eq!(result.text_pending, 1);
    assert_eq!(
        result.warnings,
        [
            "01.indd: plugin: InDesign did not answer",
            "02.indd: no text could be extracted (plugin: InDesign did not answer; converter: unreadable \
             document); its text is pending"
        ]
    );
    let repo = s.history(&project.id);
    let latest = repo.latest().expect("latest").expect("snapshot");
    let files = repo.files(&latest.id).expect("files");
    assert_eq!(
        files[0].1.extractor.as_ref().map(|e| e.kind),
        Some(ExtractorKind::Converter)
    );
    assert_eq!(files[1].1.text, bookworm_store::TextStatus::Pending);
    let status = s.engine.list_projects().expect("list").projects.remove(0);
    assert_eq!(status.text_pending, 1);

    // With no source at all, every new version is text pending, silently.
    write(&folder, "01.indd", &document(&["Tekst zmieniony."]), 5_000_000);
    let result = s.snapshot(&project.id, &NoText);
    assert_eq!(result.text_pending, 2);
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
}

#[test]
fn the_converter_source_reads_real_idml_in_a_snapshot() {
    // The scanner tracks .indd, .indt and .indb only, never .idml, so the
    // IDML package sits in a file named .indd. The converter source judges
    // files by their content.
    let s = Setup::new();
    let idml = |paragraphs: &[&str]| {
        let mut builder = IdmlBuilder::new();
        let page = builder.page("1");
        builder.story("u100", paragraphs).frame("u100", page, 40.0, 40.0);
        builder.build()
    };
    let folder = s.folder(
        "Novel",
        &[(
            "Rozdział.indd",
            &idml(&["Litwo, ojczyzno moja.", "Ty jesteś jak zdrowie."]),
        )],
    );
    let project = s.add(&folder);
    let chain = TextChain::new()
        .then(FakeSource::failing("plugin", s.staging()))
        .then(ConverterSource);
    let first = s.snapshot(&project.id, &chain);
    assert_eq!((first.files, first.text_pending), (1, 0), "{first:?}");
    write(
        &folder,
        "Rozdział.indd",
        &idml(&[
            "Litwo! Ojczyzno moja!",
            "Ty jesteś jak zdrowie.",
            "Ile cię trzeba cenić.",
        ]),
        2_000_000,
    );
    let second = s.snapshot(&project.id, &chain);
    assert_eq!(second.changed, 1);

    let repo = s.history(&project.id);
    let latest = repo.latest().expect("latest").expect("snapshot");
    let (id, meta) = repo.files(&latest.id).expect("files").remove(0);
    assert_eq!(meta.extractor.as_ref().map(|e| e.kind), Some(ExtractorKind::Idml));
    let text = repo.text(&latest.id, &id).expect("text").expect("text");
    assert_eq!(text.stories[0].paragraphs.len(), 3);

    let compared = s
        .engine
        .compare(CompareParams {
            project: project.id.clone(),
            old: "previous".into(),
            new: "latest".into(),
            ignore_punctuation: false,
        })
        .expect("compare");
    assert_eq!(compared.summary.paragraphs_inserted, 1);
    assert_eq!(compared.summary.paragraphs_modified, 1);
    let markdown = fs::read_to_string(&compared.markdown).expect("markdown");
    assert!(markdown.contains("**Ile cię trzeba cenić.**"), "{markdown}");
}

#[test]
fn a_snapshot_of_a_missing_folder_fails_and_is_recorded() {
    let s = Setup::new();
    let folder = s.folder("Novel", &[("01.indd", &document(&["A."]))]);
    let project = s.add(&folder);
    fs::rename(&folder, s.root.join("Unplugged")).expect("move away");
    let mut events = Vec::new();
    let result = s
        .engine
        .snapshot_project(
            &project.id,
            &SnapshotRequest::scheduled(Trigger::Daily),
            &s.fake(),
            &mut |e| events.push(e),
        )
        .expect("a result");
    let error = result.error.clone().expect("an error");
    assert!(error.starts_with("Cannot read the project folder"), "{error}");
    assert_eq!(result.snapshot, None);
    assert!(matches!(events.last(), Some(Event::SnapshotFinished(f)) if f.result == result));
    let status = s.engine.list_projects().expect("list").projects.remove(0);
    assert_eq!(status.last_error.as_deref(), Some(error.as_str()));
    // A failed daily snapshot does not count for the schedule.
    s.clock.set("2026-12-10T12:00:00Z");
    assert_eq!(s.engine.due_snapshots(None).len(), 0, "added after today's due time");
    s.clock.set("2026-12-11T12:00:00Z");
    assert_eq!(s.engine.due_snapshots(None).len(), 1);

    fs::rename(s.root.join("Unplugged"), &folder).expect("plug back in");
    let result = s.snapshot(&project.id, &s.fake());
    assert_eq!(result.error, None);
    let status = s.engine.list_projects().expect("list").projects.remove(0);
    assert_eq!(status.last_error, None);

    let error = s
        .engine
        .snapshot(
            SnapshotParams {
                projects: Some(vec!["missing-000000".into()]),
                ..SnapshotParams::default()
            },
            &s.fake(),
            &mut |_| {},
        )
        .expect_err("unknown project");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn paused_projects_are_left_out_unless_named() {
    let s = Setup::new();
    let active = s.add(&s.folder("Active", &[("a.indd", &document(&["A."]))]));
    let paused = s.add(&s.folder("Paused", &[("a.indd", &document(&["A."]))]));
    s.engine
        .update_project(UpdateParams {
            project: paused.id.clone(),
            name: None,
            paused: Some(true),
            settings: None,
        })
        .expect("paused");
    let reply = s
        .engine
        .snapshot(SnapshotParams::default(), &s.fake(), &mut |_| {})
        .expect("snapshot");
    let ids: Vec<&str> = reply.results.iter().map(|r| r.project.as_str()).collect();
    assert_eq!(ids, [active.id.as_str()]);
    let reply = s
        .engine
        .snapshot(
            SnapshotParams {
                projects: Some(vec![paused.id.clone()]),
                ..SnapshotParams::default()
            },
            &s.fake(),
            &mut |_| {},
        )
        .expect("snapshot");
    assert!(reply.results[0].snapshot.is_some());
}

// ---------------------------------------------------------------------------
// Pushes

#[test]
fn pushes_are_recorded_when_they_work_and_when_they_fail() {
    let s = Setup::new();
    let folder = s.folder("Novel", &[("01.indd", &document(&["A."]))]);
    let project = s.add(&folder);
    // Settings accept SSH addresses only. git's `insteadOf`, set in this
    // history alone, sends the push to a local bare repository instead;
    // the settings' rules stay as they are.
    let address = "ssh://git@bookworm.invalid/books/novel.git";
    s.engine
        .update_project(UpdateParams {
            project: project.id.clone(),
            name: None,
            paused: None,
            settings: Some(json!({"remote": address})),
        })
        .expect("remote set");
    let history = s.data().join("projects").join(&project.id).join("history");
    let history_arg = history.to_str().expect("UTF-8");
    let remote = s.root.join("remote.git");
    let missing = s.root.join("missing.git");
    git(&["init", "--bare", "-q", remote.to_str().expect("UTF-8")]);
    let point_to = |target: &Path| {
        git(&[
            "--git-dir",
            history_arg,
            "config",
            "--replace-all",
            &format!("url.{}.insteadOf", target.display()),
            address,
        ]);
    };

    // A failing push: recorded, not an error.
    point_to(&missing);
    let result = s.snapshot(&project.id, &s.fake());
    assert_eq!(result.error, None);
    assert!(result.snapshot.is_some());
    assert_eq!(result.pushed, Some(false));
    assert!(
        result.warnings.iter().any(|w| w.starts_with("Push to")),
        "{:?}",
        result.warnings
    );
    let remote_status = s.engine.list_projects().expect("list").projects[0]
        .remote
        .clone()
        .expect("remote");
    assert!(remote_status.configured);
    assert_eq!(remote_status.last_push_ok, Some(false));
    assert!(remote_status.last_push.is_some());
    assert_eq!(remote_status.last_push_succeeded, None);
    assert!(remote_status.last_push_error.is_some());

    // Nothing changed, but the failed push is tried again; now it works.
    git(&[
        "--git-dir",
        history_arg,
        "config",
        "--unset-all",
        &format!("url.{}.insteadOf", missing.display()),
    ]);
    point_to(&remote);
    let result = s.snapshot(&project.id, &s.fake());
    assert!(result.unchanged);
    assert_eq!(result.pushed, Some(true));
    let remote_status = s.engine.list_projects().expect("list").projects[0]
        .remote
        .clone()
        .expect("remote");
    assert_eq!(remote_status.last_push_ok, Some(true));
    assert_eq!(remote_status.last_push_error, None);
    assert_eq!(remote_status.last_push_succeeded, remote_status.last_push);
    let local = s.history(&project.id).latest().expect("latest").expect("snapshot");
    let remote_main = Command::new("git")
        .args([
            "--git-dir",
            remote.to_str().expect("UTF-8"),
            "rev-parse",
            "refs/heads/main",
        ])
        .output()
        .expect("git");
    assert_eq!(String::from_utf8_lossy(&remote_main.stdout).trim(), local.commit);

    // A new snapshot pushes again.
    write(&folder, "01.indd", &document(&["B, changed."]), 2_000_000);
    let result = s.snapshot(&project.id, &s.fake());
    assert_eq!(result.pushed, Some(true));

    // Changing the remote forgets the push state.
    let status = s
        .engine
        .update_project(UpdateParams {
            project: project.id.clone(),
            name: None,
            paused: None,
            settings: Some(json!({"remote": "git@example.com:books/other.git"})),
        })
        .expect("updated")
        .project;
    let remote_status = status.remote.expect("remote");
    assert_eq!((remote_status.last_push, remote_status.last_push_ok), (None, None));
}

// ---------------------------------------------------------------------------
// Labels, compare and restore

#[test]
fn labels_can_be_set_and_cleared() {
    let s = Setup::new();
    let project = s.add(&s.folder("Novel", &[("01.indd", &document(&["A."]))]));
    let snapshot = s.snapshot(&project.id, &s.fake()).snapshot.expect("snapshot");
    let list = |s: &Setup| {
        s.engine
            .list_snapshots(ListSnapshotsParams {
                project: project.id.clone(),
                limit: Some(5),
            })
            .expect("list")
            .snapshots
            .remove(0)
    };
    s.engine
        .set_label(LabelParams {
            project: project.id.clone(),
            snapshot: snapshot.clone(),
            label: Some("Proofs".into()),
            note: Some("To the printer".into()),
        })
        .expect("set");
    let entry = list(&s);
    assert_eq!(entry.label.as_deref(), Some("Proofs"));
    assert_eq!(entry.note.as_deref(), Some("To the printer"));
    // Missing or empty text clears it.
    s.engine
        .set_label(LabelParams {
            project: project.id.clone(),
            snapshot: snapshot.clone(),
            label: Some(" ".into()),
            note: None,
        })
        .expect("cleared");
    let entry = list(&s);
    assert_eq!((entry.label, entry.note), (None, None));

    for bad in ["20200101T000000Z-000000", "../../etc"] {
        let error = s
            .engine
            .set_label(LabelParams {
                project: project.id.clone(),
                snapshot: bad.into(),
                label: Some("x".into()),
                note: None,
            })
            .expect_err("no snapshot");
        assert_eq!(error.code, ErrorCode::NotFound, "{bad}");
    }
}

#[test]
fn compare_two_snapshots() {
    let s = Setup::new();
    let folder = s.folder(
        "Novel",
        &[
            ("01.indd", &document(&["Ala ma kota.", "Kot ma Alę."])),
            ("02.indd", &document(&["Ten rozdział zniknie."])),
        ],
    );
    let project = s.add(&folder);
    let source = s.fake();
    let first = s.snapshot(&project.id, &source).snapshot.expect("first");
    write(
        &folder,
        "01.indd",
        &document(&["Ala ma psa.", "Kot ma Alę.", "Nowe zdanie."]),
        2_000_000,
    );
    fs::remove_file(folder.join("02.indd")).expect("remove");
    write(&folder, "03.indd", &document(&["Nowy rozdział, tak"]), 2_000_000);
    let second = s.snapshot(&project.id, &source).snapshot.expect("second");

    let compared = s
        .engine
        .compare(CompareParams {
            project: project.id.clone(),
            old: "previous".into(),
            new: "latest".into(),
            ignore_punctuation: false,
        })
        .expect("compare");
    let reports = s.data().join("reports").join(&project.id);
    assert_eq!(compared.markdown, reports.join(format!("{first}_{second}.md")));
    assert_eq!(compared.json, reports.join(format!("{first}_{second}.json")));
    let summary = compared.summary;
    assert_eq!(summary.paragraphs_modified, 1, "{summary:?}");
    // One new paragraph in 01, one in the added 03; one deleted with 02.
    assert_eq!(summary.paragraphs_inserted, 2, "{summary:?}");
    assert_eq!(summary.paragraphs_deleted, 1, "{summary:?}");
    assert_eq!(summary.words_inserted, 1 + 2 + 3, "{summary:?}");

    let markdown = fs::read_to_string(&compared.markdown).expect("markdown");
    assert!(markdown.starts_with("# Text changes in Novel\n"), "{markdown}");
    assert!(markdown.contains(&format!("snapshot {first}")), "{markdown}");
    assert!(markdown.contains("- 01.indd: changed;"), "{markdown}");
    assert!(markdown.contains("- 02.indd: removed;"), "{markdown}");
    assert!(markdown.contains("- 03.indd: added;"), "{markdown}");
    assert!(markdown.contains("\n## 01.indd\n"), "{markdown}");
    assert!(markdown.contains("~~kota.~~ **psa.**"), "{markdown}");
    assert!(markdown.contains("**Nowe zdanie.**"), "{markdown}");
    assert!(markdown.contains("~~Ten rozdział zniknie.~~"), "{markdown}");
    assert!(!markdown.contains("\n# Text changes\n"), "{markdown}");

    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&compared.json).expect("json")).expect("json");
    assert_eq!(json["format"], "bookworm.compare/1");
    assert_eq!(json["project"]["id"], project.id.as_str());
    assert_eq!(json["old"]["snapshot"], first.as_str());
    assert_eq!(json["new"]["snapshot"], second.as_str());
    assert_eq!(json["summary"]["words_inserted"], 6);
    let files = json["files"].as_array().expect("files");
    assert_eq!(files.len(), 3);
    assert_eq!(files[0]["path"], "01.indd");
    assert_eq!(files[0]["status"], "changed");
    assert_eq!(files[0]["diff"]["format"], "bookworm.diff/1");
    assert_eq!(files[0]["diff"]["old"]["extractor"]["kind"], "plugin");

    // The same comparison by ID, ignoring punctuation, has its own name.
    let by_id = s
        .engine
        .compare(CompareParams {
            project: project.id.clone(),
            old: first.clone(),
            new: second.clone(),
            ignore_punctuation: true,
        })
        .expect("compare");
    assert_eq!(
        by_id.markdown,
        reports.join(format!("{first}_{second}_no-punctuation.md"))
    );
    let markdown = fs::read_to_string(&by_id.markdown).expect("markdown");
    assert!(markdown.contains("Changes to punctuation alone are hidden."));

    // A snapshot with itself has no changes.
    let same = s
        .engine
        .compare(CompareParams {
            project: project.id.clone(),
            old: second.clone(),
            new: "latest".into(),
            ignore_punctuation: false,
        })
        .expect("compare");
    assert_eq!(same.summary, bookworm_core::Summary::default());
    assert!(
        fs::read_to_string(&same.markdown)
            .expect("md")
            .contains("No file changed.")
    );

    for (old, new) in [
        ("previous", first.as_str()),
        ("20200101T000000Z-000000", "latest"),
        ("previous", "x"),
    ] {
        let error = s
            .engine
            .compare(CompareParams {
                project: project.id.clone(),
                old: old.into(),
                new: new.into(),
                ignore_punctuation: false,
            })
            .expect_err("no such snapshot");
        assert_eq!(error.code, ErrorCode::NotFound, "{old} {new}: {error}");
    }
}

#[test]
fn compare_never_mixes_extractors() {
    let s = Setup::new();
    let folder = s.folder("Novel", &[("01.indd", &document(&["Pierwsza wersja."]))]);
    let project = s.add(&folder);
    s.snapshot(&project.id, &s.fake());
    write(&folder, "01.indd", &document(&["Druga wersja tekstu."]), 2_000_000);
    let converter = FakeSource::new("converter", ExtractorKind::Converter, s.staging());
    s.snapshot(&project.id, &converter);

    // Plugin text on one side, converter text on the other, and the
    // converter cannot read these bytes again: not compared (DF-10).
    let compared = s
        .engine
        .compare(CompareParams {
            project: project.id.clone(),
            old: "previous".into(),
            new: "latest".into(),
            ignore_punctuation: false,
        })
        .expect("compare");
    assert_eq!(compared.summary, bookworm_core::Summary::default());
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&compared.json).expect("json")).expect("json");
    assert_eq!(json["files"][0]["diff"], serde_json::Value::Null);
    let reason = json["files"][0]["reason"].as_str().expect("a reason");
    assert!(reason.contains("different extractors"), "{reason}");
    let markdown = fs::read_to_string(&compared.markdown).expect("markdown");
    assert!(markdown.contains("01.indd: changed; text not compared"), "{markdown}");
}

#[test]
fn restore_all_files_or_one() {
    let s = Setup::new();
    let one = document(&["Pierwszy."]);
    let two = document(&["Drugi rozdział, dłuższy."]);
    let folder = s.folder(
        "Novel",
        &[
            ("Chapters/01.indd", &one),
            ("Chapters/02.indd", &two),
            ("Novel.indb", b"book"),
        ],
    );
    let project = s.add(&folder);
    let snapshot = s.snapshot(&project.id, &s.fake()).snapshot.expect("snapshot");
    write(&folder, "Chapters/01.indd", &document(&["Zmieniony."]), 2_000_000);
    s.snapshot(&project.id, &s.fake());

    // The whole first snapshot, into a folder that does not exist yet.
    let target = s.root.join("Restored/All");
    let restored = s
        .engine
        .restore(RestoreParams {
            project: project.id.clone(),
            snapshot: snapshot.clone(),
            target: target.clone(),
            files: None,
        })
        .expect("restored")
        .restored;
    assert_eq!(restored.len(), 3);
    assert_eq!(fs::read(target.join("Chapters/01.indd")).expect("read"), one);
    assert_eq!(fs::read(target.join("Chapters/02.indd")).expect("read"), two);
    assert_eq!(fs::read(target.join("Novel.indb")).expect("read"), b"book");
    assert_eq!(restored[0].path, target.join("Chapters/01.indd"));
    assert_eq!(restored[0].bytes, one.len() as u64);

    // One file, into an empty folder that exists.
    let file_id = restored[1].file.clone();
    let target = s.root.join("Restored/One");
    fs::create_dir_all(&target).expect("folder");
    let restored = s
        .engine
        .restore(RestoreParams {
            project: project.id.clone(),
            snapshot: snapshot.clone(),
            target: target.clone(),
            files: Some(vec![file_id.clone()]),
        })
        .expect("restored")
        .restored;
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].file, file_id);
    assert_eq!(tree(&target).len(), 1);
    assert_eq!(fs::read(target.join("Chapters/02.indd")).expect("read"), two);
}

#[test]
fn restore_refuses_targets_that_could_overwrite() {
    let s = Setup::new();
    let folder = s.folder("Novel", &[("01.indd", &document(&["A."]))]);
    let other = s.folder("Other", &[]);
    let project = s.add(&folder);
    s.add(&other);
    let snapshot = s.snapshot(&project.id, &s.fake()).snapshot.expect("snapshot");
    let full = s.root.join("Full");
    fs::create_dir_all(&full).expect("folder");
    fs::write(full.join("keep.txt"), b"mine").expect("file");
    fs::write(s.root.join("a file"), b"mine").expect("file");

    let cases = [
        (folder.clone(), ErrorCode::Refused),
        (folder.join("Restored"), ErrorCode::Refused),
        (other.join("Deep/Restored"), ErrorCode::Refused),
        (s.data().join("restored"), ErrorCode::Refused),
        (full.clone(), ErrorCode::Refused),
        (s.root.join("a file"), ErrorCode::Refused),
        (PathBuf::from("relative"), ErrorCode::BadRequest),
    ];
    let before = tree(&s.root.join("Novel"));
    for (target, code) in cases {
        let error = s
            .engine
            .restore(RestoreParams {
                project: project.id.clone(),
                snapshot: snapshot.clone(),
                target: target.clone(),
                files: None,
            })
            .expect_err("refused");
        assert_eq!(error.code, code, "{}: {error}", target.display());
    }
    assert_eq!(tree(&s.root.join("Novel")), before);
    assert_eq!(fs::read(full.join("keep.txt")).expect("read"), b"mine");
    assert!(!folder.join("Restored").exists());

    let target = s.root.join("Restored");
    for (snapshot, files) in [
        (snapshot.as_str(), Some(vec!["no-such-file".to_string()])),
        ("20200101T000000Z-000000", None),
    ] {
        let error = s
            .engine
            .restore(RestoreParams {
                project: project.id.clone(),
                snapshot: snapshot.into(),
                target: target.clone(),
                files,
            })
            .expect_err("not found");
        assert_eq!(error.code, ErrorCode::NotFound, "{error}");
    }
    assert!(!target.exists(), "a refused restore writes nothing");
}

// ---------------------------------------------------------------------------
// The schedule

#[test]
fn scheduled_snapshots_and_catch_ups() {
    let s = Setup::new();
    // Added at 10:00 Polish time, after the day's 08:00.
    let project = s.add(&s.folder("Novel", &[("01.indd", &document(&["A."]))]));
    assert!(s.engine.due_snapshots(None).is_empty());

    // The next morning's regular check finds the daily snapshot due.
    s.clock.set("2026-12-11T07:00:30Z");
    let due = s
        .engine
        .due_snapshots(Some("2026-12-11T06:59:30Z".parse().expect("time")));
    assert_eq!(due.len(), 1);
    assert_eq!(
        (due[0].project.as_str(), due[0].trigger),
        (project.id.as_str(), Trigger::Daily)
    );
    let result = s
        .engine
        .snapshot_project(
            &project.id,
            &SnapshotRequest::scheduled(Trigger::Daily),
            &s.fake(),
            &mut |_| {},
        )
        .expect("daily");
    assert!(result.snapshot.is_some());
    let repo = s.history(&project.id);
    assert_eq!(
        repo.latest().expect("latest").expect("snapshot").trigger,
        bookworm_store::Trigger::Daily
    );
    // Done for the day, even at a restart.
    s.clock.set("2026-12-11T12:00:00Z");
    assert!(s.engine.due_snapshots(None).is_empty());

    // Three days asleep: one catch-up. An unchanged one still counts.
    s.clock.set("2026-12-14T09:00:00Z");
    let due = s
        .engine
        .due_snapshots(Some("2026-12-11T20:00:00Z".parse().expect("time")));
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].trigger, Trigger::CatchUp);
    let result = s
        .engine
        .snapshot_project(
            &project.id,
            &SnapshotRequest::scheduled(Trigger::CatchUp),
            &s.fake(),
            &mut |_| {},
        )
        .expect("catch-up");
    assert!(result.unchanged);
    assert!(s.engine.due_snapshots(None).is_empty());
    let reopened = open_engine(&s.data(), s.clock.clone());
    assert!(reopened.due_snapshots(None).is_empty(), "kept in projects.json");

    // A requested snapshot does not count; a paused project is never due.
    s.clock.set("2026-12-15T09:00:00Z");
    s.snapshot(&project.id, &s.fake());
    assert_eq!(s.engine.due_snapshots(None).len(), 1);
    s.engine
        .update_project(UpdateParams {
            project: project.id.clone(),
            name: None,
            paused: Some(true),
            settings: None,
        })
        .expect("paused");
    assert!(s.engine.due_snapshots(None).is_empty());
}

#[test]
fn status_reports_the_engine_and_its_projects() {
    let s = Setup::new();
    s.add(&s.folder("Novel", &[]));
    let status = s.engine.status(None, false).expect("status");
    assert_eq!(status.protocol, 1);
    assert_eq!(status.data_dir, s.data());
    assert!(!status.busy);
    assert_eq!(status.projects.len(), 1);
    let value = serde_json::to_value(&status).expect("json");
    assert_eq!(value["plugin"], serde_json::Value::Null);
    assert!(value.get("dataDir").is_some());
    assert!(s.engine.status(None, true).expect("status").busy);
    match s.engine.ready_event() {
        Event::Ready(ready) => assert_eq!(ready.data_dir, s.data()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn opening_the_engine_empties_leftover_staging() {
    let dir = TempDir::new().expect("temp dir");
    let data = dir.path().join("data");
    fs::create_dir_all(data.join("staging/0")).expect("folders");
    fs::write(data.join("staging/0/left.indd"), b"x").expect("file");
    let clock = Arc::new(TestClock(Mutex::new("2026-12-10T09:00:00Z".parse().expect("time"))));
    open_engine(&data, clock);
    assert!(is_empty_dir(&data.join("staging")));
    assert!(data.join("projects").is_dir());
    assert!(data.join("reports").is_dir());
}

#[test]
fn a_failed_restore_removes_what_it_wrote() {
    let s = Setup::new();
    let folder = s.folder(
        "Novel",
        &[
            ("Chapters/01.indd", &document(&["Pierwszy."])),
            ("Chapters/02.indd", &document(&["Drugi."])),
            ("Novel.indb", b"book bytes"),
        ],
    );
    let project = s.add(&folder);
    let snapshot = s.snapshot(&project.id, &s.fake()).snapshot.expect("snapshot");
    // Damage the last file's first chunk, so the restore fails at the end.
    let repo = s.history(&project.id);
    let id = bookworm_store::SnapshotId::new(snapshot.as_str()).expect("id");
    let (book, _) = repo.files(&id).expect("files").pop().expect("a file");
    let chunk = repo.chunk_list(&id, &book).expect("chunks").chunks[0].id.clone();
    let object = s
        .data()
        .join("projects")
        .join(&project.id)
        .join("history/objects")
        .join(&chunk[..2])
        .join(&chunk[2..]);
    fs::remove_file(&object).expect("remove a chunk");

    let missing = s.root.join("Restored");
    let empty = s.root.join("Empty");
    fs::create_dir_all(&empty).expect("folder");
    for target in [&missing, &empty] {
        let error = s
            .engine
            .restore(RestoreParams {
                project: project.id.clone(),
                snapshot: snapshot.clone(),
                target: target.clone(),
                files: None,
            })
            .expect_err("a damaged chunk");
        assert_eq!(error.code, ErrorCode::Failed, "{error}");
        assert!(error.message.contains("nothing was restored"), "{error}");
    }
    assert!(!missing.exists());
    assert!(is_empty_dir(&empty));
}
