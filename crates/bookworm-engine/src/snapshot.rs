//! The snapshot pipeline (PRD §12.2; engine protocol, "Snapshot pipeline").
//!
//! 1. Scan the folder.
//! 2. Detect changes against the latest snapshot's file records; take no
//!    snapshot when nothing changed.
//! 3. Stage each changed file with its Document fonts folder.
//! 4. Extract text.
//! 5. Commit.
//! 6. Push when a remote is set.
//! 7. Empty the staging folder.
//!
//! The owner's files are only read (AG-4): staging copies them into the
//! data folder, and extraction works on the copies.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::SystemTime;

use bookworm_project::{
    Change, FileChange, FileKind as ProjectKind, FileRecord, ScanWarning, Sha256Hash, Staged, WarningKind,
    detect_changes, scan, stage,
};
use bookworm_store::{
    FileId, FileInput, FileKind, Label, ProjectInfo, ProjectRepo, SnapshotOptions, StoreError, Trigger,
};

use crate::api::{
    ENGINE_VERSION, Event, Progress, SnapshotFinished, SnapshotParams, SnapshotReply, SnapshotResult, SnapshotStarted,
    Stage,
};
use crate::data::{create_private_dir, empty_dir};
use crate::engine::{Engine, seconds, text_pending};
use crate::error::{EngineError, capitalize};
use crate::projects::ProjectEntry;
use crate::text::{ExtractError, ExtractRequest, Extracted, TextSource};

/// What one snapshot is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRequest {
    pub trigger: Trigger,
    pub label: Option<String>,
    pub note: Option<String>,
}

impl SnapshotRequest {
    /// A daily or catch-up snapshot, with no label.
    pub fn scheduled(trigger: Trigger) -> Self {
        Self {
            trigger,
            label: None,
            note: None,
        }
    }

    /// True when there is a label or a note to set.
    fn has_label(&self) -> bool {
        let given = |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
        given(&self.label) || given(&self.note)
    }
}

impl Engine {
    /// `snapshot`: each named project, or every project that is not paused,
    /// one after another, with trigger `request` (SN-2). Fails only for an
    /// unknown project; a project whose snapshot fails has its `error` set.
    ///
    /// `source` reads text; `events` receives `snapshot.started`,
    /// `snapshot.progress` and `snapshot.finished` for each project.
    pub fn snapshot(
        &self,
        params: SnapshotParams,
        source: &dyn TextSource,
        events: &mut dyn FnMut(Event),
    ) -> Result<SnapshotReply, EngineError> {
        let ids: Vec<String> = match params.projects {
            Some(ids) => {
                for id in &ids {
                    self.project(id)?;
                }
                ids
            }
            None => self
                .projects()
                .into_iter()
                .filter(|p| !p.paused)
                .map(|p| p.id)
                .collect(),
        };
        let request = SnapshotRequest {
            trigger: Trigger::Request,
            label: params.label,
            note: params.note,
        };
        let mut results = Vec::with_capacity(ids.len());
        for id in ids {
            // A project removed while the earlier ones ran gets an error
            // of its own; the others' results stand.
            let result = self
                .snapshot_project(&id, &request, source, events)
                .unwrap_or_else(|error| SnapshotResult {
                    project: id.clone(),
                    snapshot: None,
                    unchanged: false,
                    files: 0,
                    changed: 0,
                    text_pending: 0,
                    pushed: None,
                    warnings: Vec::new(),
                    error: Some(error.message),
                });
            results.push(result);
        }
        Ok(SnapshotReply { results })
    }

    /// One project's snapshot, as the schedule or `snapshot` asks for it.
    /// Fails only when there is no such project: a snapshot that fails has
    /// its `error` set, and `snapshot.finished` is sent either way.
    ///
    /// A daily or catch-up snapshot that runs to the end, whether or not
    /// anything changed, counts for the schedule's catch-up rule.
    pub fn snapshot_project(
        &self,
        id: &str,
        request: &SnapshotRequest,
        source: &dyn TextSource,
        events: &mut dyn FnMut(Event),
    ) -> Result<SnapshotResult, EngineError> {
        let _turn = self
            .snapshot_turn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _running = self.start_running(id);
        let entry = self.project(id)?;
        let started = seconds(self.options.clock.now());
        events(Event::SnapshotStarted(SnapshotStarted {
            project: entry.id.clone(),
            trigger: request.trigger,
        }));

        let mut run = Run {
            engine: self,
            entry: &entry,
            source,
            events,
            warnings: Vec::new(),
        };
        let outcome = run.pipeline(request);
        let mut warnings = run.warnings;
        if let Err(error) = empty_dir(&self.data.staging()) {
            warnings.push(error.message);
        }
        let result = match outcome {
            Ok(mut result) => {
                result.warnings = warnings;
                result
            }
            Err(error) => SnapshotResult {
                project: entry.id.clone(),
                snapshot: None,
                unchanged: false,
                files: 0,
                changed: 0,
                text_pending: 0,
                pushed: None,
                warnings,
                error: Some(error.message),
            },
        };
        let saved = self.update_entry(&entry.id, |entry| {
            entry.last_error = result.error.clone();
            if result.error.is_none() && request.trigger != Trigger::Request {
                entry.last_scheduled = Some(started);
            }
        });
        let mut result = result;
        if let Err(error) = saved {
            result.warnings.push(error.message);
        }
        events(Event::SnapshotFinished(SnapshotFinished { result: result.clone() }));
        Ok(result)
    }
}

/// One snapshot in progress.
struct Run<'a> {
    engine: &'a Engine,
    entry: &'a ProjectEntry,
    source: &'a dyn TextSource,
    events: &'a mut dyn FnMut(Event),
    warnings: Vec<String>,
}

/// A file staged for the snapshot, with its text if any.
struct Prepared {
    staged: Staged,
    /// The file's own staging folder.
    folder: PathBuf,
    text: Option<Extracted>,
}

impl Run<'_> {
    fn pipeline(&mut self, request: &SnapshotRequest) -> Result<SnapshotResult, EngineError> {
        let entry = self.entry;
        let repo = self.engine.open_or_create_history(&entry.id)?;

        // 1. Scan.
        self.progress(Stage::Scan, None, None, None);
        let scanned =
            scan(&entry.folder, &entry.settings).map_err(|e| EngineError::failed(capitalize(&e.to_string())))?;
        for warning in &scanned.warnings {
            self.warnings.push(scan_warning(warning));
        }

        // 2. Detect changes against the latest snapshot's records.
        let latest = repo.latest()?;
        let mut records = Vec::new();
        // The latest snapshot's file IDs, by path.
        let mut recorded: HashMap<String, FileId> = HashMap::new();
        if let Some(latest) = &latest {
            for (id, meta) in repo.files(&latest.id)? {
                let sha256 = Sha256Hash::from_str(&meta.sha256)
                    .map_err(|e| EngineError::failed(format!("The history of {} is damaged: {e}", entry.name)))?;
                records.push(FileRecord {
                    path: meta.path.clone(),
                    size: meta.size,
                    // Records from before times were kept are read again.
                    modified_ns: meta.modified_ns.unwrap_or(i64::MIN),
                    sha256,
                });
                recorded.insert(meta.path, id);
            }
        }
        let changes = detect_changes(&scanned, &records);
        for warning in &changes.warnings {
            self.warnings.push(scan_warning(warning));
        }
        if !changes.snapshot_needed() {
            return self.unchanged(&repo, request);
        }

        // 3. Stage.
        let staging = self.engine.data.staging();
        create_private_dir(&staging)?;
        empty_dir(&staging)?;
        let to_stage: Vec<&FileChange> = changes.to_stage().collect();
        let total = to_stage.len();
        let mut prepared: HashMap<String, Prepared> = HashMap::new();
        for (index, file) in to_stage.iter().enumerate() {
            self.progress(Stage::Stage, Some(index), Some(total), Some(&file.path));
            let folder = staging.join(index.to_string());
            match stage(&entry.folder.join(&file.path), &folder, &self.engine.options.stage) {
                Ok(staged) => {
                    for warning in &staged.warnings {
                        self.warnings.push(format!("{}: {}", file.path, warning));
                    }
                    prepared.insert(
                        file.path.clone(),
                        Prepared {
                            staged,
                            folder,
                            text: None,
                        },
                    );
                }
                Err(error) => self.warnings.push(format!(
                    "{} was not captured: {}; it waits for the next snapshot",
                    file.path, error
                )),
            }
        }

        // 4. Extract text.
        let texts: Vec<&FileChange> = to_stage
            .iter()
            .copied()
            .filter(|f| prepared.contains_key(&f.path))
            .filter(|f| f.current.as_ref().is_some_and(|c| c.kind != ProjectKind::Book))
            .collect();
        let total = texts.len();
        for (index, file) in texts.iter().enumerate() {
            self.progress(Stage::Extract, Some(index), Some(total), Some(&file.path));
            let Some(item) = prepared.get_mut(&file.path) else {
                continue;
            };
            let kind = file.current.as_ref().map_or(ProjectKind::Document, |c| c.kind);
            let request = ExtractRequest {
                file: &item.staged.file,
                staging: &item.folder,
                path: &file.path,
                kind,
            };
            match self.source.extract(&request) {
                Ok(extracted) => {
                    for warning in &extracted.warnings {
                        self.warnings.push(format!("{}: {warning}", file.path));
                    }
                    item.text = Some(extracted);
                }
                Err(ExtractError::Unsupported(_)) => {}
                Err(ExtractError::Failed(message)) => self.warnings.push(format!(
                    "{}: no text could be extracted ({message}); its text is pending",
                    file.path
                )),
            }
        }

        // 5. Commit.
        let options = SnapshotOptions::new(
            ProjectInfo::new(entry.name.clone(), entry.folder.to_string_lossy()),
            request.trigger,
            ENGINE_VERSION,
        )
        .at(system_time(self.engine.options.clock.now()));
        let mut writer = repo.begin_snapshot(options)?;
        let total = changes.files.len();
        for (index, file) in changes.files.iter().enumerate() {
            self.progress(Stage::Commit, Some(index), Some(total), Some(&file.path));
            let previous = recorded.get(&file.path);
            match file.change {
                Change::New | Change::Changed => match prepared.get(&file.path) {
                    Some(item) => {
                        let id = previous.map_or_else(|| FileId::from_path(&file.path), Clone::clone);
                        let kind = file.current.as_ref().map_or(FileKind::Document, |c| store_kind(c.kind));
                        add_staged(&mut writer, id, &file.path, kind, item)?;
                    }
                    // Not staged: the previous version, if any, stands.
                    None => {
                        if let Some(previous) = previous {
                            writer.keep_file(previous)?;
                        }
                    }
                },
                Change::Touched => match (previous, &file.current) {
                    (Some(previous), Some(current)) => writer.keep_touched_file(previous, current.modified_ns)?,
                    (Some(previous), None) => writer.keep_file(previous)?,
                    (None, _) => {}
                },
                Change::Unchanged | Change::Unavailable => {
                    if let Some(previous) = previous {
                        writer.keep_file(previous)?;
                    }
                }
                Change::Removed => {}
            }
        }
        if !writer.has_changes()? {
            // Every changed file failed to stage.
            drop(writer);
            return self.unchanged(&repo, request);
        }
        self.progress(Stage::Commit, Some(total), Some(total), None);
        let committed = writer.commit()?;
        let snapshot_id = committed.info.id.clone();
        if request.has_label()
            && let Err(error) = repo.set_label(
                &snapshot_id,
                &Label {
                    label: request.label.clone(),
                    note: request.note.clone(),
                },
            )
        {
            self.warnings
                .push(format!("The snapshot was taken, but its label was not saved: {error}"));
        }

        // 6. Push.
        let pushed = self.push(&repo, true);
        let stats = committed.stats;
        Ok(SnapshotResult {
            project: entry.id.clone(),
            snapshot: Some(snapshot_id.to_string()),
            unchanged: false,
            files: stats.files,
            changed: stats.files_added + stats.files_changed + stats.files_removed,
            text_pending: text_pending(&repo, &snapshot_id)?,
            pushed,
            warnings: Vec::new(),
            error: None,
        })
    }

    /// The result when nothing changed. A push that failed before is tried
    /// again, so the remote catches up (ST-6).
    fn unchanged(&mut self, repo: &ProjectRepo, request: &SnapshotRequest) -> Result<SnapshotResult, EngineError> {
        if request.has_label() {
            self.warnings
                .push("Nothing changed, so no snapshot was taken and the label was not used".to_string());
        }
        let (files, pending) = match repo.latest()? {
            Some(latest) => (repo.files(&latest.id)?.len(), text_pending(repo, &latest.id)?),
            None => (0, 0),
        };
        let pushed = self.push(repo, false);
        Ok(SnapshotResult {
            project: self.entry.id.clone(),
            snapshot: None,
            unchanged: true,
            files,
            changed: 0,
            text_pending: pending,
            pushed,
            warnings: Vec::new(),
            error: None,
        })
    }

    /// Pushes when the project has a remote: always after a new snapshot,
    /// and otherwise only when the last push did not work. Records the
    /// outcome. None when no remote is set.
    fn push(&mut self, repo: &ProjectRepo, new_snapshot: bool) -> Option<bool> {
        let remote = self.entry.settings.remote.as_ref()?;
        let current = self.engine.project(&self.entry.id).ok();
        let up_to_date = current.as_ref().and_then(|p| p.last_push_ok) == Some(true);
        if !new_snapshot && up_to_date {
            return Some(true);
        }
        self.progress(Stage::Push, None, None, None);
        let outcome = repo.push(remote);
        let now = seconds(self.engine.options.clock.now());
        let error = outcome.as_ref().err().map(|e| capitalize(&e.to_string()));
        if let Some(message) = &error {
            self.warnings.push(format!(
                "{message}. The snapshot is safe on this Mac; the push is tried again at the next snapshot"
            ));
        }
        let saved = self.engine.update_entry(&self.entry.id, |entry| {
            entry.last_push = Some(now);
            entry.last_push_ok = Some(error.is_none());
            entry.last_push_error = error.clone();
            if error.is_none() {
                entry.last_push_succeeded = Some(now);
            }
        });
        if let Err(error) = saved {
            self.warnings.push(error.message);
        }
        Some(outcome.is_ok())
    }

    fn progress(&mut self, stage: Stage, done: Option<usize>, total: Option<usize>, file: Option<&str>) {
        (self.events)(Event::SnapshotProgress(Progress {
            project: self.entry.id.clone(),
            stage,
            done,
            total,
            file: file.map(str::to_string),
        }));
    }
}

/// Adds a staged file, with its text if any, to the snapshot.
fn add_staged(
    writer: &mut bookworm_store::SnapshotWriter<'_>,
    id: FileId,
    path: &str,
    kind: FileKind,
    item: &Prepared,
) -> Result<(), EngineError> {
    let bytes =
        fs::read(&item.staged.file).map_err(|e| EngineError::io("read the staged copy", &item.staged.file, &e))?;
    let mut input = FileInput::new(id, path, kind, &bytes).with_modified_ns(item.staged.modified_ns);
    if let Some(text) = &item.text {
        input = input.with_text(&text.model);
    }
    if kind != FileKind::Book {
        input.indesign_version = bookworm_convert::saved_by(&bytes);
    }
    writer.add_file(input).map_err(store_error)
}

/// A timestamp as the store takes it, to the second. Times before 1970
/// become 1970; the store refuses them anyway.
fn system_time(time: jiff::Timestamp) -> SystemTime {
    let seconds = u64::try_from(time.as_second()).unwrap_or(0);
    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds)
}

fn store_error(error: StoreError) -> EngineError {
    error.into()
}

fn store_kind(kind: ProjectKind) -> FileKind {
    match kind {
        ProjectKind::Document => FileKind::Document,
        ProjectKind::Template => FileKind::Template,
        ProjectKind::Book => FileKind::Book,
    }
}

/// A scan warning in the owner's words, as "Chapters/ch09.indd is online
/// only; it was skipped".
fn scan_warning(warning: &ScanWarning) -> String {
    let why = match warning.kind {
        WarningKind::OnlineOnly => "is online only",
        WarningKind::SymbolicLink => "is a symbolic link, which BookWorm does not follow",
        WarningKind::Unreadable => "cannot be read",
        WarningKind::InvalidName => "has a name that is not valid Unicode",
    };
    match &warning.detail {
        Some(detail) if warning.kind != WarningKind::OnlineOnly => {
            format!("{} {why} ({detail}); it was skipped", warning.path)
        }
        _ => format!("{} {why}; it was skipped", warning.path),
    }
}
