//! The engine: the project list and the methods the host calls.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use bookworm_project::{Overlap, Settings, StageOptions, check_nesting};
use bookworm_store::{ChunkConfig, FileKind, Label, ProjectRepo, SnapshotId, StoreError, TextStatus, Trigger};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::api::{
    AddParams, AddResult, ENGINE_VERSION, Empty, Event, LabelParams, LastSnapshot, ListSnapshotsParams,
    PROTOCOL_VERSION, PluginInfo, ProjectResult, ProjectStatus, ProjectsResult, ReadyData, RemoteStatus, RemoveParams,
    SnapshotEntry, SnapshotsResult, StatusResult, UpdateParams,
};
use crate::data::{DataDir, create_private_dir, empty_dir};
use crate::error::EngineError;
use crate::projects::{ProjectEntry, ProjectList, new_project_id};
use crate::schedule;

/// `snapshots.list` returns this many when no limit is given.
pub const DEFAULT_LIST_LIMIT: usize = 50;

/// Where the engine gets the time and the local time zone. Tests use a
/// clock they set.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
    fn time_zone(&self) -> TimeZone;
}

/// The system's clock and time zone.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn time_zone(&self) -> TimeZone {
        TimeZone::system()
    }
}

/// How the engine works, beyond its data folder.
#[derive(Clone)]
pub struct EngineOptions {
    pub clock: Arc<dyn Clock>,
    /// How hard staging tries for a stable copy (SN-3).
    pub stage: StageOptions,
    /// Chunk sizes for new histories (ST-3).
    pub chunking: ChunkConfig,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            clock: Arc::new(SystemClock),
            stage: StageOptions::default(),
            chunking: ChunkConfig::default(),
        }
    }
}

/// A project whose scheduled snapshot is due: see [`Engine::due_snapshots`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueSnapshot {
    pub project: String,
    pub trigger: Trigger,
}

/// The engine library: one per data folder.
///
/// Every method takes `&self`, and the engine is `Send` and `Sync`, so the
/// host can share it, as in an `Arc`, and run a snapshot on one thread
/// while it answers other requests on another. Snapshots run one at a time;
/// a second one waits for the first.
pub struct Engine {
    pub(crate) data: DataDir,
    pub(crate) options: EngineOptions,
    projects: Mutex<ProjectList>,
    /// Projects whose snapshot is running.
    running: Mutex<HashSet<String>>,
    /// Held while a snapshot runs.
    pub(crate) snapshot_turn: Mutex<()>,
}

impl Engine {
    /// Opens the engine on a data folder: reads `projects.json`, makes the
    /// folders it needs, and empties `staging`, which a crash may have left
    /// full. The caller takes the data folder's lock first.
    pub fn open(data: DataDir, options: EngineOptions) -> Result<Self, EngineError> {
        let projects = ProjectList::load(&data.projects_file())?;
        create_private_dir(&data.root().join("projects"))?;
        create_private_dir(&data.root().join("reports"))?;
        create_private_dir(&data.staging())?;
        empty_dir(&data.staging())?;
        Ok(Self {
            data,
            options,
            projects: Mutex::new(projects),
            running: Mutex::new(HashSet::new()),
            snapshot_turn: Mutex::new(()),
        })
    }

    pub fn data_dir(&self) -> &DataDir {
        &self.data
    }

    /// The `ready` event, sent once before any reply.
    pub fn ready_event(&self) -> Event {
        Event::Ready(ReadyData {
            engine: ENGINE_VERSION.to_string(),
            protocol: PROTOCOL_VERSION,
            data_dir: self.data.root().to_path_buf(),
        })
    }

    /// `status`. The host knows whether the plugin is connected and
    /// whether snapshots wait in its queue (`waiting`).
    pub fn status(&self, plugin: Option<PluginInfo>, waiting: bool) -> Result<StatusResult, EngineError> {
        let busy = waiting || !self.lock_running().is_empty();
        Ok(StatusResult {
            engine: ENGINE_VERSION.to_string(),
            protocol: PROTOCOL_VERSION,
            data_dir: self.data.root().to_path_buf(),
            plugin,
            projects: self.list_projects()?.projects,
            busy,
        })
    }

    /// `projects.list`.
    pub fn list_projects(&self) -> Result<ProjectsResult, EngineError> {
        let entries = self.lock_projects().projects.clone();
        let projects = entries
            .iter()
            .map(|entry| self.project_status(entry))
            .collect::<Result<_, _>>()?;
        Ok(ProjectsResult { projects })
    }

    /// `projects.add`. The folder must be absolute, exist and be readable.
    /// It may not be another project's folder (`conflict`), nor hold the
    /// data folder or lie inside it (`refused`). Overlaps with other
    /// projects' folders are warnings (PR-9).
    pub fn add_project(&self, params: AddParams) -> Result<AddResult, EngineError> {
        let folder = params.folder;
        if !folder.is_absolute() {
            return Err(EngineError::bad_request(format!(
                "The project folder must be an absolute path, not {}",
                folder.display()
            )));
        }
        let folder = lexically_normal(&folder);
        let metadata = fs::metadata(&folder)
            .map_err(|e| EngineError::bad_request(format!("Cannot use {}: {e}", folder.display())))?;
        if !metadata.is_dir() {
            return Err(EngineError::bad_request(format!(
                "{} is not a folder",
                folder.display()
            )));
        }
        fs::read_dir(&folder)
            .map_err(|e| EngineError::bad_request(format!("Cannot read {}: {e}", folder.display())))?;
        let resolved = resolve(&folder);
        let data = resolve(self.data.root());
        if data.starts_with(&resolved) || resolved.starts_with(&data) {
            return Err(EngineError::refused(format!(
                "{} overlaps BookWorm's data folder {}; BookWorm never stores its data among the owner's files",
                folder.display(),
                self.data.root().display()
            )));
        }
        let name = match params.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => folder_name(&folder),
        };
        let settings = Settings {
            exclude: params.excludes.unwrap_or_default(),
            ..Settings::new(name, folder.clone())
        };
        settings.validate()?;

        let mut list = self.lock_projects();
        let existing: Vec<Settings> = list.projects.iter().map(|p| p.settings.clone()).collect();
        let nesting = check_nesting(&folder, &existing);
        if let Some(same) = nesting.iter().find(|n| n.overlap == Overlap::Same) {
            return Err(EngineError::conflict(format!(
                "{} is already the folder of project {:?}",
                folder.display(),
                same.project
            )));
        }
        let warnings = nesting
            .iter()
            .map(|n| crate::error::capitalize(&n.to_string()))
            .collect();
        let id = new_project_id(&settings.name, |candidate| {
            list.projects.iter().any(|p| p.id == candidate) || self.data.project_dir(candidate).exists()
        });
        create_private_dir(&self.data.project_dir(&id))?;
        ProjectRepo::create(self.data.history(&id), self.options.chunking)?;
        let entry = ProjectEntry::new(id, settings, seconds(self.options.clock.now()));
        list.projects.push(entry.clone());
        if let Err(error) = list.save(&self.data.projects_file()) {
            list.projects.pop();
            let _ = fs::remove_dir_all(self.data.project_dir(&entry.id));
            return Err(error);
        }
        drop(list);
        Ok(AddResult {
            project: self.project_status(&entry)?,
            warnings,
        })
    }

    /// `projects.update`. New settings replace the whole settings object;
    /// their `name` and `root` may be left out. The folder cannot change.
    pub fn update_project(&self, params: UpdateParams) -> Result<ProjectResult, EngineError> {
        let mut list = self.lock_projects();
        let before = list.get(&params.project)?.clone();
        let mut entry = before.clone();
        if let Some(value) = params.settings {
            let settings = settings_from_value(value, &entry)?;
            if settings.root != entry.folder {
                return Err(EngineError::bad_request(format!(
                    "The project folder cannot change from {} to {}; add the new folder as a new project",
                    entry.folder.display(),
                    settings.root.display()
                )));
            }
            entry.name = settings.name.clone();
            entry.settings = settings;
        }
        if let Some(name) = params.name {
            entry.name = name.trim().to_string();
            entry.settings.name = entry.name.clone();
        }
        entry.settings.validate()?;
        if let Some(paused) = params.paused {
            entry.paused = paused;
        }
        if entry.settings.remote != before.settings.remote {
            entry.reset_push();
        }
        *list.get_mut(&params.project)? = entry.clone();
        if let Err(error) = list.save(&self.data.projects_file()) {
            *list.get_mut(&params.project)? = before;
            return Err(error);
        }
        drop(list);
        Ok(ProjectResult {
            project: self.project_status(&entry)?,
        })
    }

    /// `projects.remove`. The history stays on disk unless `deleteHistory`
    /// is true (PR-4). Refused with `conflict` while the project's snapshot
    /// runs.
    pub fn remove_project(&self, params: RemoveParams) -> Result<Empty, EngineError> {
        let running = self.lock_running();
        if running.contains(&params.project) {
            return Err(EngineError::conflict(format!(
                "A snapshot of project {} is running; try again when it ends",
                params.project
            )));
        }
        let mut list = self.lock_projects();
        let index = list
            .projects
            .iter()
            .position(|p| p.id == params.project)
            .ok_or_else(|| EngineError::no_project(&params.project))?;
        let entry = list.projects.remove(index);
        if let Err(error) = list.save(&self.data.projects_file()) {
            list.projects.insert(index, entry);
            return Err(error);
        }
        drop(list);
        drop(running);
        if params.delete_history {
            for folder in [self.data.project_dir(&entry.id), self.data.reports(&entry.id)] {
                match fs::remove_dir_all(&folder) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(EngineError::io("remove", &folder, &error)),
                }
            }
        }
        Ok(Empty {})
    }

    /// `snapshots.list`: newest first, `limit` of them (50 by default).
    pub fn list_snapshots(&self, params: ListSnapshotsParams) -> Result<SnapshotsResult, EngineError> {
        let entry = self.project(&params.project)?;
        let limit = params.limit.unwrap_or(DEFAULT_LIST_LIMIT);
        let Some(repo) = self.open_history(&entry.id)? else {
            return Ok(SnapshotsResult { snapshots: Vec::new() });
        };
        let labels: BTreeMap<SnapshotId, Label> = repo.labels()?.into_iter().collect();
        let mut snapshots = Vec::new();
        for info in repo.snapshots()?.into_iter().rev().take(limit) {
            let summary = repo.summary(&info.id)?;
            let label = labels.get(&info.id).cloned().unwrap_or_default();
            snapshots.push(SnapshotEntry {
                id: info.id.to_string(),
                time: from_unix(info.time),
                trigger: info.trigger,
                label: label.label,
                note: label.note,
                files: summary.files_added + summary.files_changed + summary.files_unchanged,
                changed: summary.files_added + summary.files_changed + summary.files_removed,
                text_pending: text_pending(&repo, &info.id)?,
            });
        }
        Ok(SnapshotsResult { snapshots })
    }

    /// `labels.set`. Empty or missing text clears the label or note (SN-8).
    pub fn set_label(&self, params: LabelParams) -> Result<Empty, EngineError> {
        let entry = self.project(&params.project)?;
        let repo = self
            .open_history(&entry.id)?
            .ok_or_else(|| no_snapshot(&params.snapshot))?;
        let id = SnapshotId::new(&params.snapshot).map_err(|_| no_snapshot(&params.snapshot))?;
        repo.set_label(
            &id,
            &Label {
                label: params.label,
                note: params.note,
            },
        )?;
        Ok(Empty {})
    }

    /// The scheduled snapshots due now, for the host's once-a-minute check.
    /// `last_check` is the time of the host's previous check, None at start.
    /// Paused projects are never due. See [`crate::schedule`].
    pub fn due_snapshots(&self, last_check: Option<Timestamp>) -> Vec<DueSnapshot> {
        let now = self.options.clock.now();
        let tz = self.options.clock.time_zone();
        let list = self.lock_projects();
        list.projects
            .iter()
            .filter(|p| !p.paused)
            .filter_map(|p| {
                let last_run = p.last_scheduled.map_or(p.created, |run| run.max(p.created));
                schedule::scheduled_trigger(p.settings.snapshot_time, &tz, now, last_check, last_run).map(|trigger| {
                    DueSnapshot {
                        project: p.id.clone(),
                        trigger,
                    }
                })
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Shared

    /// A copy of a project's entry.
    pub(crate) fn project(&self, id: &str) -> Result<ProjectEntry, EngineError> {
        self.lock_projects().get(id).cloned()
    }

    /// Every project's entry.
    pub(crate) fn projects(&self) -> Vec<ProjectEntry> {
        self.lock_projects().projects.clone()
    }

    /// Changes a project's entry and saves the list. Nothing happens if the
    /// project was removed meanwhile.
    pub(crate) fn update_entry(&self, id: &str, change: impl FnOnce(&mut ProjectEntry)) -> Result<(), EngineError> {
        let mut list = self.lock_projects();
        let Ok(entry) = list.get_mut(id) else {
            return Ok(());
        };
        change(entry);
        list.save(&self.data.projects_file())
    }

    /// Marks a project's snapshot as running until the guard is dropped.
    pub(crate) fn start_running(&self, id: &str) -> RunningGuard<'_> {
        self.lock_running().insert(id.to_string());
        RunningGuard {
            engine: self,
            id: id.to_string(),
        }
    }

    /// The project's history, None if it has none on disk.
    pub(crate) fn open_history(&self, id: &str) -> Result<Option<ProjectRepo>, EngineError> {
        let path = self.data.history(id);
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(ProjectRepo::open(&path)?))
    }

    /// The project's history, made if it has none.
    pub(crate) fn open_or_create_history(&self, id: &str) -> Result<ProjectRepo, EngineError> {
        match self.open_history(id)? {
            Some(repo) => Ok(repo),
            None => {
                create_private_dir(&self.data.project_dir(id))?;
                Ok(ProjectRepo::create(self.data.history(id), self.options.chunking)?)
            }
        }
    }

    pub(crate) fn project_status(&self, entry: &ProjectEntry) -> Result<ProjectStatus, EngineError> {
        let mut last_snapshot = None;
        let mut pending = 0;
        if let Some(repo) = self.open_history(&entry.id)?
            && let Some(info) = repo.latest()?
        {
            pending = text_pending(&repo, &info.id)?;
            last_snapshot = Some(LastSnapshot {
                id: info.id.to_string(),
                time: from_unix(info.time),
                trigger: info.trigger,
                label: repo.label(&info.id)?.and_then(|label| label.label),
            });
        }
        let next_due = (!entry.paused).then(|| {
            let clock = &self.options.clock;
            schedule::next_due(entry.settings.snapshot_time, &clock.time_zone(), clock.now())
        });
        let remote = entry.settings.remote.as_ref().map(|_| RemoteStatus {
            configured: true,
            last_push: entry.last_push,
            last_push_ok: entry.last_push_ok,
            last_push_succeeded: entry.last_push_succeeded,
            last_push_error: entry.last_push_error.clone(),
        });
        Ok(ProjectStatus {
            id: entry.id.clone(),
            name: entry.name.clone(),
            folder: entry.folder.clone(),
            paused: entry.paused,
            last_snapshot,
            next_due,
            text_pending: pending,
            last_error: entry.last_error.clone(),
            remote,
            settings: entry.settings.clone(),
        })
    }

    fn lock_projects(&self) -> MutexGuard<'_, ProjectList> {
        // A panic while the list was held leaves it as it was in memory;
        // projects.json is only ever replaced whole.
        self.projects.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_running(&self) -> MutexGuard<'_, HashSet<String>> {
        self.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Clears a project's running mark when dropped.
pub(crate) struct RunningGuard<'e> {
    engine: &'e Engine,
    id: String,
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.engine.lock_running().remove(&self.id);
    }
}

/// Files of a snapshot whose text is pending: no text was captured and none
/// was added later. Books are left out: no extractor reads them yet.
pub(crate) fn text_pending(repo: &ProjectRepo, id: &SnapshotId) -> Result<usize, StoreError> {
    let mut pending = 0;
    for (file, meta) in repo.files(id)? {
        if meta.kind != FileKind::Book && meta.text == TextStatus::Pending && repo.text(id, &file)?.is_none() {
            pending += 1;
        }
    }
    Ok(pending)
}

/// Settings from `projects.update`, with the project's name and folder
/// filled in where the app left them out.
fn settings_from_value(mut value: serde_json::Value, entry: &ProjectEntry) -> Result<Settings, EngineError> {
    let object = value
        .as_object_mut()
        .ok_or_else(|| EngineError::bad_request("settings must be a JSON object"))?;
    if !object.contains_key("name") {
        object.insert("name".into(), entry.name.clone().into());
    }
    if !object.contains_key("root") {
        let root = entry.folder.to_string_lossy().into_owned();
        object.insert("root".into(), root.into());
    }
    Ok(Settings::from_json(&value.to_string())?)
}

pub(crate) fn no_snapshot(id: &str) -> EngineError {
    EngineError::not_found(format!("No snapshot {id}"))
}

/// A time to the second, as the protocol writes times.
pub(crate) fn seconds(time: Timestamp) -> Timestamp {
    from_unix(time.as_second())
}

/// A store time, in seconds since 1970, as a timestamp.
pub(crate) fn from_unix(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// The last part of a folder's path, for a project's default name.
fn folder_name(folder: &Path) -> String {
    folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.display().to_string())
}

/// An absolute path without `.` parts or a trailing `/`. `..` parts stay,
/// since resolving them by name can be wrong across links.
fn lexically_normal(path: &Path) -> PathBuf {
    path.components().filter(|c| *c != Component::CurDir).collect()
}

/// An absolute path with links resolved in the part that exists, and `.`
/// and `..` resolved by name in the rest, so that two spellings of one
/// folder compare equal.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    for existing in absolute.ancestors() {
        let Ok(mut resolved) = fs::canonicalize(existing) else {
            continue;
        };
        let rest = absolute.strip_prefix(existing).unwrap_or(Path::new(""));
        for component in rest.components() {
            match component {
                Component::Normal(name) => resolved.push(name),
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            }
        }
        return resolved;
    }
    absolute
}
