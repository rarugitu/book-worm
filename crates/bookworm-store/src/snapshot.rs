//! Taking a snapshot (PRD §12.2; SN-5 to SN-7, ST-2 to ST-4, NFR-5).
//!
//! A snapshot is written in three steps:
//!
//! 1. Objects: chunk blobs as each file is added, then the text, the
//!    records, the snapshot commit and the chunk commit.
//! 2. `refs/bookworm/chunks/<snapshot-id>`, created only if it is new.
//! 3. `refs/heads/main`, moved only if it still points at the parent.
//!
//! A crash before step 2 leaves only unreferenced objects. A crash between
//! steps 2 and 3 leaves a chunk ref for a snapshot that is not in the
//! history; nothing reads it, and the next snapshot gets a new ID. Either
//! way every snapshot on main still has all of its chunks.

use std::collections::{BTreeSet, HashSet};
use std::time::SystemTime;

use bookworm_core::{DiffOptions, Extractor, ExtractorKind, TextModel, diff_models};
use git2::{Commit, ErrorCode, ObjectType, Oid, Repository};
use serde::{Deserialize, Serialize};

use crate::chunk;
use crate::error::{Result, StoreError};
use crate::ids::{FileId, SnapshotId, readable_utc, unix_seconds};
use crate::records::{
    CHUNKS_FORMAT, ChangeKind, ChunkEntry, ChunkList, Chunking, FILE_FORMAT, FileChange, FileKind, FileMeta,
    PROJECT_FORMAT, ProjectRecord, SUMMARY_FORMAT, SnapshotSummary, TextComparison, TextStatus, TrackedFile,
};
use crate::repo::{
    BLOB_MODE, CHUNKS_PREFIX, MAIN, ProjectRepo, TREE_MODE, json_bytes, read_json, ref_target, signature,
    snapshot_id_of, subtree,
};
use crate::sha256_hex;
use crate::text::{empty_like, kind_name, read_text_tree, tree_extractor_kind, write_text_tree};

/// The extractor recorded for a file whose text is pending.
pub const TEXT_PENDING: &str = "text-pending";

/// What started a snapshot (SN-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trigger {
    Daily,
    Request,
    CatchUp,
}

/// The project as the snapshot records it in `project.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectInfo {
    pub name: String,
    /// The project's root folder on the owner's Mac.
    pub root: String,
}

impl ProjectInfo {
    pub fn new(name: impl Into<String>, root: impl Into<String>) -> Self {
        ProjectInfo {
            name: name.into(),
            root: root.into(),
        }
    }
}

/// What a snapshot records besides its files.
#[derive(Debug, Clone)]
pub struct SnapshotOptions {
    pub project: ProjectInfo,
    pub trigger: Trigger,
    /// The agent's version, recorded in the `Agent-Version` trailer.
    pub agent_version: String,
    /// When the snapshot was taken; it names the snapshot.
    pub time: SystemTime,
}

impl SnapshotOptions {
    /// Options for a snapshot taken now.
    pub fn new(project: ProjectInfo, trigger: Trigger, agent_version: impl Into<String>) -> Self {
        SnapshotOptions {
            project,
            trigger,
            agent_version: agent_version.into(),
            time: SystemTime::now(),
        }
    }

    /// The same options with another time, for replays and tests.
    pub fn at(mut self, time: SystemTime) -> Self {
        self.time = time;
        self
    }
}

/// One file's version, as the agent staged it.
#[derive(Debug, Clone)]
pub struct FileInput<'a> {
    pub id: FileId,
    /// Relative to the project root where possible, with `/` between folders.
    pub path: String,
    pub kind: FileKind,
    /// The staged copy's bytes.
    pub bytes: &'a [u8],
    /// The extracted text, or `None` while it is pending (FU-8).
    pub text: Option<&'a TextModel>,
    pub xmp_document_id: Option<String>,
    pub xmp_instance_id: Option<String>,
    pub indesign_version: Option<String>,
    /// The file's modification time, in nanoseconds since 1970 (UTC), for
    /// change detection at the next snapshot.
    pub modified_ns: Option<i64>,
}

impl<'a> FileInput<'a> {
    pub fn new(id: FileId, path: impl Into<String>, kind: FileKind, bytes: &'a [u8]) -> Self {
        FileInput {
            id,
            path: path.into(),
            kind,
            bytes,
            text: None,
            xmp_document_id: None,
            xmp_instance_id: None,
            indesign_version: None,
            modified_ns: None,
        }
    }

    pub fn with_text(mut self, model: &'a TextModel) -> Self {
        self.text = Some(model);
        self
    }

    pub fn with_modified_ns(mut self, modified_ns: i64) -> Self {
        self.modified_ns = Some(modified_ns);
        self
    }
}

/// A snapshot as its commit records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotInfo {
    pub id: SnapshotId,
    /// The snapshot commit's ID.
    pub commit: String,
    /// Seconds since 1970, UTC.
    pub time: i64,
    pub trigger: Trigger,
    pub agent_version: String,
    /// Each file's extractor, as `(file, "<kind> <version>")`, or
    /// [`TEXT_PENDING`].
    pub extractors: Vec<(FileId, String)>,
}

impl SnapshotInfo {
    pub(crate) fn from_commit(commit: &Commit<'_>) -> Result<Self> {
        let message = commit
            .message()
            .map_err(|_| StoreError::corrupt(format!("commit {} has a message that is not UTF-8", commit.id())))?;
        let trailers = git2::message_trailers_strs(message)?;
        let mut id = None;
        let mut trigger = None;
        let mut agent_version = String::new();
        let mut extractors = Vec::new();
        for (key, value) in trailers.iter() {
            match key {
                "Snapshot-Id" => id = SnapshotId::new(value).ok(),
                "Trigger" => trigger = Trigger::parse(value),
                "Agent-Version" => agent_version = value.to_string(),
                "Extractor" => {
                    let (file, extractor) = value.split_once(' ').unwrap_or((value, ""));
                    let file = FileId::new(file).map_err(|_| StoreError::corrupt(format!("bad Extractor {value}")))?;
                    extractors.push((file, extractor.to_string()));
                }
                _ => {}
            }
        }
        let missing = |what: &str| StoreError::corrupt(format!("commit {} has no {what} trailer", commit.id()));
        Ok(SnapshotInfo {
            id: id.ok_or_else(|| missing("Snapshot-Id"))?,
            commit: commit.id().to_string(),
            time: commit.time().seconds(),
            trigger: trigger.ok_or_else(|| missing("Trigger"))?,
            agent_version,
            extractors,
        })
    }
}

/// What a snapshot stored, for the S3 measurements and the menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SnapshotStats {
    pub files: usize,
    pub files_added: usize,
    pub files_changed: usize,
    pub files_unchanged: usize,
    pub files_removed: usize,
    /// Chunks this snapshot wrote.
    pub chunks_new: usize,
    /// Chunk uses already stored: by earlier snapshots, earlier in this
    /// one, or by files that did not change.
    pub chunks_reused: usize,
    /// Size of the new chunks before compression.
    pub bytes_new: u64,
    /// Size of all files in the snapshot.
    pub bytes_total: u64,
}

/// A recorded snapshot.
#[derive(Debug, Clone)]
pub struct CommittedSnapshot {
    pub info: SnapshotInfo,
    pub stats: SnapshotStats,
}

/// Builds one snapshot. Chunks are written as files are added; the
/// snapshot enters the history only in [`SnapshotWriter::commit`].
/// Dropping the writer leaves the history as it was.
pub struct SnapshotWriter<'r> {
    store: &'r ProjectRepo,
    options: SnapshotOptions,
    id: SnapshotId,
    time: i64,
    parent: Option<Parent>,
    files: Vec<StagedFile>,
    ids: HashSet<FileId>,
    paths: HashSet<String>,
    /// Every chunk the snapshot needs, for its chunk ref.
    chunks: BTreeSet<Oid>,
    stats: SnapshotStats,
}

struct Parent {
    commit: Oid,
    tree: Oid,
    id: SnapshotId,
}

struct StagedFile {
    tracked: TrackedFile,
    /// The `files/<file-id>` tree.
    tree: Oid,
    /// The `Extractor` trailer's value after the file ID.
    extractor: String,
    change: FileChange,
}

/// A file's entry in the previous snapshot.
struct PreviousFile {
    tree: Oid,
    meta: FileMeta,
    chunks_blob: Oid,
    text_tree: Option<Oid>,
}

enum PreviousText {
    Found(TextModel),
    OtherExtractor,
    Missing,
}

impl<'r> SnapshotWriter<'r> {
    pub(crate) fn begin(store: &'r ProjectRepo, options: SnapshotOptions) -> Result<Self> {
        let repo = &store.repo;
        let time = unix_seconds(options.time)?;
        let parent = match store.main_tip()? {
            Some(oid) => {
                let commit = repo.find_commit(oid)?;
                let id = snapshot_id_of(&commit)
                    .ok_or_else(|| StoreError::corrupt(format!("commit {oid} on main has no Snapshot-Id")))?;
                Some(Parent {
                    commit: oid,
                    tree: commit.tree_id(),
                    id,
                })
            }
            None => None,
        };
        let id = unused_id(repo, options.time)?;
        Ok(SnapshotWriter {
            store,
            options,
            id,
            time,
            parent,
            files: Vec::new(),
            ids: HashSet::new(),
            paths: HashSet::new(),
            chunks: BTreeSet::new(),
            stats: SnapshotStats::default(),
        })
    }

    /// The ID the snapshot will have.
    pub fn id(&self) -> &SnapshotId {
        &self.id
    }

    /// The snapshot this one builds on.
    pub fn previous(&self) -> Option<&SnapshotId> {
        self.parent.as_ref().map(|p| &p.id)
    }

    /// The counts so far. Removed files are counted at commit.
    pub fn stats(&self) -> SnapshotStats {
        self.stats
    }

    /// True when a file was added or changed, or a file of the previous
    /// snapshot is missing: the daily snapshot is skipped otherwise (SN-1).
    pub fn has_changes(&self) -> Result<bool> {
        Ok(self.stats.files_added + self.stats.files_changed > 0 || !self.removed_ids()?.is_empty())
    }

    /// Adds a file's version. Its bytes are chunked and stored now, unless
    /// they equal the previous version's (same SHA-256), whose entry is
    /// reused without chunking again.
    pub fn add_file(&mut self, input: FileInput<'_>) -> Result<()> {
        self.check_new(&input.id, &input.path)?;
        let store = self.store;
        let repo = &store.repo;
        let size = input.bytes.len() as u64;
        let sha256 = sha256_hex(input.bytes);
        let previous = self.previous_file(&input.id)?;
        let unchanged = previous
            .as_ref()
            .is_some_and(|p| p.meta.sha256 == sha256 && p.meta.size == size);

        let chunks_blob = match &previous {
            Some(p) if unchanged => {
                self.note_kept_chunks(p)?;
                p.chunks_blob
            }
            _ => {
                let list = self.write_chunks(input.bytes)?;
                repo.blob(&json_bytes(&list)?)?
            }
        };

        let (text_tree, text, extractor) = match (input.text, &previous) {
            (Some(model), _) => (
                Some(write_text_tree(repo, model)?),
                TextStatus::Extracted,
                Some(model.extractor.clone()),
            ),
            (None, Some(p)) if unchanged => (p.text_tree, p.meta.text, p.meta.extractor.clone()),
            (None, _) => (None, TextStatus::Pending, None),
        };

        // XMP fields belong to the bytes, so an unchanged file keeps them
        // when the caller did not read them again.
        let old_meta = previous.as_ref().filter(|_| unchanged).map(|p| &p.meta);
        let meta = FileMeta {
            format: FILE_FORMAT.to_string(),
            path: input.path.clone(),
            kind: input.kind,
            size,
            sha256,
            modified_ns: input.modified_ns,
            xmp_document_id: input
                .xmp_document_id
                .or_else(|| old_meta.and_then(|m| m.xmp_document_id.clone())),
            xmp_instance_id: input
                .xmp_instance_id
                .or_else(|| old_meta.and_then(|m| m.xmp_instance_id.clone())),
            indesign_version: input
                .indesign_version
                .or_else(|| old_meta.and_then(|m| m.indesign_version.clone())),
            text,
            extractor,
        };

        let mut builder = repo.treebuilder(None)?;
        builder.insert("meta.json", repo.blob(&json_bytes(&meta)?)?, BLOB_MODE)?;
        builder.insert("chunks.json", chunks_blob, BLOB_MODE)?;
        if let Some(text_tree) = text_tree {
            builder.insert("text", text_tree, TREE_MODE)?;
        }
        let tree = builder.write()?;

        let change = self.compare(&input.id, &input.path, previous.as_ref(), unchanged, input.text)?;
        let file = StagedFile {
            tracked: TrackedFile {
                id: input.id,
                path: input.path,
                kind: input.kind,
            },
            tree,
            extractor: extractor_token(meta.extractor.as_ref()),
            change,
        };
        self.stage(file, size);
        Ok(())
    }

    /// Keeps a file exactly as the previous snapshot has it, without its
    /// bytes: for files the agent knows are unchanged.
    pub fn keep_file(&mut self, id: &FileId) -> Result<()> {
        self.keep(id, None)
    }

    /// Keeps a file whose content is as the previous snapshot has it but
    /// whose modification time moved, as after a save without edits. Its
    /// record takes the new time, so the next change check need not read
    /// the file again. Bytes and text stay as they were.
    pub fn keep_touched_file(&mut self, id: &FileId, modified_ns: i64) -> Result<()> {
        self.keep(id, Some(modified_ns))
    }

    fn keep(&mut self, id: &FileId, modified_ns: Option<i64>) -> Result<()> {
        let previous = self
            .previous_file(id)?
            .ok_or_else(|| StoreError::NotInPrevious(id.to_string()))?;
        self.check_new(id, &previous.meta.path)?;
        self.note_kept_chunks(&previous)?;
        let tree = match modified_ns {
            Some(time) if previous.meta.modified_ns != Some(time) => {
                let repo = &self.store.repo;
                let meta = FileMeta {
                    modified_ns: Some(time),
                    ..previous.meta.clone()
                };
                let base = repo.find_tree(previous.tree)?;
                let mut builder = repo.treebuilder(Some(&base))?;
                builder.insert("meta.json", repo.blob(&json_bytes(&meta)?)?, BLOB_MODE)?;
                builder.write()?
            }
            _ => previous.tree,
        };
        let file = StagedFile {
            tracked: TrackedFile {
                id: id.clone(),
                path: previous.meta.path.clone(),
                kind: previous.meta.kind,
            },
            tree,
            extractor: extractor_token(previous.meta.extractor.as_ref()),
            change: FileChange {
                id: id.clone(),
                path: previous.meta.path,
                change: ChangeKind::Unchanged,
                text: None,
                summary: None,
            },
        };
        self.stage(file, previous.meta.size);
        Ok(())
    }

    /// Records the snapshot: objects first, then the chunk ref, then main.
    /// Fails with [`StoreError::Conflict`] if another snapshot was recorded
    /// since [`ProjectRepo::begin_snapshot`].
    pub fn commit(mut self) -> Result<CommittedSnapshot> {
        let store = self.store;
        let repo = &store.repo;

        let removed = self.removed_files()?;
        self.stats.files_removed = removed.len();
        let summary = self.summary(removed);
        let project = ProjectRecord {
            format: PROJECT_FORMAT.to_string(),
            name: self.options.project.name.clone(),
            root: self.options.project.root.clone(),
            files: self.files.iter().map(|f| f.tracked.clone()).collect(),
        };

        let mut files = repo.treebuilder(None)?;
        for file in &self.files {
            files.insert(file.tracked.id.as_str(), file.tree, TREE_MODE)?;
        }
        let files = files.write()?;
        let mut root = repo.treebuilder(None)?;
        root.insert("project.json", repo.blob(&json_bytes(&project)?)?, BLOB_MODE)?;
        root.insert("summary.json", repo.blob(&json_bytes(&summary)?)?, BLOB_MODE)?;
        root.insert("files", files, TREE_MODE)?;
        let tree = repo.find_tree(root.write()?)?;

        let author = signature(self.time)?;
        let parent = match &self.parent {
            Some(p) => Some(repo.find_commit(p.commit)?),
            None => None,
        };
        let parents: Vec<&Commit<'_>> = parent.iter().collect();
        let commit = repo.commit(None, &author, &author, &self.message(), &tree, &parents)?;

        let chunk_tree = repo.find_tree(write_chunk_tree(repo, &self.chunks)?)?;
        let chunk_message = format!(
            "Chunks of snapshot {id}\n\nSnapshot-Id: {id}\nSnapshot-Commit: {commit}\n",
            id = self.id
        );
        let chunk_commit = repo.commit(None, &author, &author, &chunk_message, &chunk_tree, &[])?;
        checkpoint(Step::ObjectsWritten)?;

        let expected = self.parent.as_ref().map(|p| p.commit);
        if store.main_tip()? != expected {
            return Err(StoreError::Conflict);
        }
        let log = format!("bookworm: snapshot {}", self.id);
        let chunk_ref = format!("{CHUNKS_PREFIX}{}", self.id);
        repo.reference(&chunk_ref, chunk_commit, false, &log)
            .map_err(conflict_or_git)?;
        checkpoint(Step::ChunkRefWritten)?;
        match expected {
            Some(old) => repo.reference_matching(MAIN, commit, true, old, &log),
            None => repo.reference(MAIN, commit, false, &log),
        }
        .map_err(conflict_or_git)?;

        let info = SnapshotInfo {
            id: self.id.clone(),
            commit: commit.to_string(),
            time: self.time,
            trigger: self.options.trigger,
            agent_version: self.agent_version(),
            extractors: self
                .files
                .iter()
                .map(|f| (f.tracked.id.clone(), f.extractor.clone()))
                .collect(),
        };
        Ok(CommittedSnapshot {
            info,
            stats: self.stats,
        })
    }

    // -----------------------------------------------------------------------

    /// Fails for a bad path, or for a file or path already in the snapshot.
    fn check_new(&self, id: &FileId, path: &str) -> Result<()> {
        if path.is_empty() || path.contains('\0') || path.contains(['\n', '\r']) {
            return Err(StoreError::BadPath(path.to_string()));
        }
        if self.ids.contains(id) {
            return Err(StoreError::DuplicateFile(id.to_string()));
        }
        if self.paths.contains(path) {
            return Err(StoreError::DuplicatePath(path.to_string()));
        }
        Ok(())
    }

    /// Records a file as part of the snapshot, once it is fully written.
    fn stage(&mut self, file: StagedFile, size: u64) {
        match file.change.change {
            ChangeKind::Added => self.stats.files_added += 1,
            ChangeKind::Changed => self.stats.files_changed += 1,
            ChangeKind::Unchanged | ChangeKind::Removed => self.stats.files_unchanged += 1,
        }
        self.stats.files += 1;
        self.stats.bytes_total += size;
        self.ids.insert(file.tracked.id.clone());
        self.paths.insert(file.tracked.path.clone());
        self.files.push(file);
    }

    fn previous_file(&self, id: &FileId) -> Result<Option<PreviousFile>> {
        let Some(parent) = &self.parent else {
            return Ok(None);
        };
        let store = self.store;
        let repo = &store.repo;
        let tree = repo.find_tree(parent.tree)?;
        let Some(file_tree) = subtree(repo, &tree, &format!("files/{id}"))? else {
            return Ok(None);
        };
        let meta: FileMeta = read_json(repo, &file_tree, "meta.json")?;
        let chunks_blob = file_tree
            .get_name("chunks.json")
            .ok_or_else(|| StoreError::corrupt(format!("file {id} of {} has no chunks.json", parent.id)))?
            .id();
        Ok(Some(PreviousFile {
            tree: file_tree.id(),
            meta,
            chunks_blob,
            text_tree: file_tree.get_name("text").map(|e| e.id()),
        }))
    }

    /// Cuts the bytes into chunks and stores the ones not stored yet.
    fn write_chunks(&mut self, bytes: &[u8]) -> Result<ChunkList> {
        let config = self.store.chunking();
        let ranges = chunk::cut(bytes, &config)?;
        let odb = self.store.repo.odb()?;
        let mut chunks = Vec::with_capacity(ranges.len());
        for range in ranges {
            let data = bytes
                .get(range)
                .ok_or_else(|| StoreError::corrupt("chunk outside the file"))?;
            let oid = Oid::hash_object(ObjectType::Blob, data)?;
            if self.chunks.contains(&oid) || odb.exists(oid) {
                self.stats.chunks_reused += 1;
            } else {
                let written = odb.write(ObjectType::Blob, data)?;
                if written != oid {
                    return Err(StoreError::corrupt(format!("chunk {oid} was stored as {written}")));
                }
                self.stats.chunks_new += 1;
                self.stats.bytes_new += data.len() as u64;
            }
            self.chunks.insert(oid);
            chunks.push(ChunkEntry {
                id: oid.to_string(),
                size: data.len() as u64,
            });
        }
        Ok(ChunkList {
            format: CHUNKS_FORMAT.to_string(),
            chunking: Chunking::from_config(&config),
            size: bytes.len() as u64,
            chunks,
        })
    }

    /// The previous version's chunks are needed again by this snapshot.
    fn note_kept_chunks(&mut self, previous: &PreviousFile) -> Result<()> {
        let list: ChunkList = serde_json::from_slice(self.store.repo.find_blob(previous.chunks_blob)?.content())
            .map_err(|e| StoreError::corrupt(format!("bad chunks.json: {e}")))?;
        for entry in &list.chunks {
            let oid =
                Oid::from_str(&entry.id).map_err(|_| StoreError::corrupt(format!("bad chunk ID {}", entry.id)))?;
            self.chunks.insert(oid);
            self.stats.chunks_reused += 1;
        }
        Ok(())
    }

    /// The file's change since the previous snapshot, with a text summary
    /// when both versions have text from the same kind of extractor.
    fn compare(
        &self,
        id: &FileId,
        path: &str,
        previous: Option<&PreviousFile>,
        unchanged: bool,
        text: Option<&TextModel>,
    ) -> Result<FileChange> {
        let mut change = FileChange {
            id: id.clone(),
            path: path.to_string(),
            change: match previous {
                None => ChangeKind::Added,
                Some(_) if unchanged => ChangeKind::Unchanged,
                Some(_) => ChangeKind::Changed,
            },
            text: None,
            summary: None,
        };
        if change.change == ChangeKind::Unchanged {
            return Ok(change);
        }
        let Some(new) = text else {
            change.text = Some(TextComparison::Pending);
            return Ok(change);
        };
        let old = match previous {
            None => empty_like(new),
            Some(p) => match self.previous_text(id, p, new.extractor.kind)? {
                PreviousText::Found(model) => model,
                PreviousText::OtherExtractor => {
                    change.text = Some(TextComparison::DifferentExtractors);
                    return Ok(change);
                }
                PreviousText::Missing => {
                    change.text = Some(TextComparison::PreviousPending);
                    return Ok(change);
                }
            },
        };
        change.text = Some(TextComparison::Compared);
        change.summary = Some(text_summary(&old, new)?);
        Ok(change)
    }

    /// The previous version's text from one kind of extractor: captured
    /// with it, or added to it later (ST-5).
    fn previous_text(&self, id: &FileId, previous: &PreviousFile, kind: ExtractorKind) -> Result<PreviousText> {
        let repo = &self.store.repo;
        let mut other = false;
        if let Some(tree) = previous.text_tree {
            let tree = repo.find_tree(tree)?;
            if tree_extractor_kind(repo, &tree)? == kind {
                return Ok(PreviousText::Found(read_text_tree(repo, &tree)?));
            }
            other = true;
        }
        if let Some(parent) = &self.parent {
            if let Some(model) = self.store.text_from(&parent.id, id, kind)? {
                return Ok(PreviousText::Found(model));
            }
            other = other || !self.store.later_text_revisions(&parent.id, id)?.is_empty();
        }
        Ok(if other {
            PreviousText::OtherExtractor
        } else {
            PreviousText::Missing
        })
    }

    fn removed_ids(&self) -> Result<Vec<TrackedFile>> {
        let Some(parent) = &self.parent else {
            return Ok(Vec::new());
        };
        let repo = &self.store.repo;
        let project: ProjectRecord = read_json(repo, &repo.find_tree(parent.tree)?, "project.json")?;
        Ok(project
            .files
            .into_iter()
            .filter(|f| !self.ids.contains(&f.id))
            .collect())
    }

    /// Files of the previous snapshot that this one leaves out. Their text
    /// counts as deleted.
    fn removed_files(&self) -> Result<Vec<FileChange>> {
        let mut changes = Vec::new();
        for file in self.removed_ids()? {
            let mut change = FileChange {
                id: file.id.clone(),
                path: file.path.clone(),
                change: ChangeKind::Removed,
                text: Some(TextComparison::PreviousPending),
                summary: None,
            };
            if let Some(parent) = &self.parent
                && let Some(old) = self.store.text(&parent.id, &file.id)?
            {
                change.text = Some(TextComparison::Compared);
                change.summary = Some(text_summary(&old, &empty_like(&old))?);
            }
            changes.push(change);
        }
        Ok(changes)
    }

    fn summary(&self, removed: Vec<FileChange>) -> SnapshotSummary {
        let mut files: Vec<FileChange> = self.files.iter().map(|f| f.change.clone()).collect();
        files.extend(removed);
        let mut text = serde_json::Map::new();
        for summary in files.iter().filter_map(|f| f.summary.as_ref()) {
            add_numbers(&mut text, summary);
        }
        SnapshotSummary {
            format: SUMMARY_FORMAT.to_string(),
            snapshot: self.id.clone(),
            previous: self.parent.as_ref().map(|p| p.id.clone()),
            files_added: self.stats.files_added,
            files_changed: self.stats.files_changed,
            files_unchanged: self.stats.files_unchanged,
            files_removed: self.stats.files_removed,
            text,
            files,
        }
    }

    fn agent_version(&self) -> String {
        let version = one_line(&self.options.agent_version);
        if version.is_empty() {
            "unknown".to_string()
        } else {
            version
        }
    }

    /// The commit message: a readable subject, then the trailers SN-5 asks
    /// for. Readers use only the trailers.
    fn message(&self) -> String {
        let s = &self.stats;
        let mut message = format!(
            "Snapshot {} ({}): {} added, {} changed, {} unchanged, {} removed\n\n",
            readable_utc(self.time),
            self.options.trigger.as_str(),
            s.files_added,
            s.files_changed,
            s.files_unchanged,
            s.files_removed
        );
        message.push_str(&format!("Snapshot-Id: {}\n", self.id));
        message.push_str(&format!("Trigger: {}\n", self.options.trigger.as_str()));
        for file in &self.files {
            message.push_str(&format!("Extractor: {} {}\n", file.tracked.id, file.extractor));
        }
        message.push_str(&format!("Agent-Version: {}\n", self.agent_version()));
        message
    }
}

/// An ID whose chunk ref does not exist yet.
fn unused_id(repo: &Repository, time: SystemTime) -> Result<SnapshotId> {
    for _ in 0..16 {
        let id = SnapshotId::generate(time)?;
        if ref_target(repo, &format!("{CHUNKS_PREFIX}{id}"))?.is_none() {
            return Ok(id);
        }
    }
    Err(StoreError::Conflict)
}

/// The chunk tree: every chunk under a folder named by the first two hex
/// digits of its ID, like git's own object store.
fn write_chunk_tree(repo: &Repository, chunks: &BTreeSet<Oid>) -> Result<Oid> {
    let mut root = repo.treebuilder(None)?;
    let mut folder: Option<(String, git2::TreeBuilder<'_>)> = None;
    for oid in chunks {
        let hex = oid.to_string();
        let prefix = hex.get(..2).unwrap_or("00").to_string();
        let same = folder.as_ref().is_some_and(|(p, _)| *p == prefix);
        if !same {
            if let Some((name, builder)) = folder.take() {
                root.insert(&name, builder.write()?, TREE_MODE)?;
            }
            folder = Some((prefix, repo.treebuilder(None)?));
        }
        if let Some((_, builder)) = folder.as_mut() {
            builder.insert(&hex, *oid, BLOB_MODE)?;
        }
    }
    if let Some((name, builder)) = folder {
        root.insert(&name, builder.write()?, TREE_MODE)?;
    }
    Ok(root.write()?)
}

/// The `bookworm_core::Summary` of a diff, as JSON.
fn text_summary(old: &TextModel, new: &TextModel) -> Result<serde_json::Value> {
    let diff = diff_models(old, new, DiffOptions::default());
    serde_json::to_value(diff.summary).map_err(|e| StoreError::Text(e.to_string()))
}

/// Adds the numbers of one JSON object to the running totals, field by
/// field, whatever fields the core summary has.
fn add_numbers(totals: &mut serde_json::Map<String, serde_json::Value>, summary: &serde_json::Value) {
    let Some(fields) = summary.as_object() else {
        return;
    };
    for (key, value) in fields {
        let Some(n) = value.as_u64() else {
            continue;
        };
        let sum = totals.get(key).and_then(|v| v.as_u64()).unwrap_or(0).saturating_add(n);
        totals.insert(key.clone(), serde_json::Value::from(sum));
    }
}

/// `<kind> <version>` for the `Extractor` trailer, or [`TEXT_PENDING`].
fn extractor_token(extractor: Option<&Extractor>) -> String {
    let Some(extractor) = extractor else {
        return TEXT_PENDING.to_string();
    };
    let kind = kind_name(extractor.kind);
    let version = one_line(&extractor.version);
    if version.is_empty() {
        kind
    } else {
        format!("{kind} {version}")
    }
}

fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

fn conflict_or_git(error: git2::Error) -> StoreError {
    match error.code() {
        ErrorCode::Exists | ErrorCode::Modified | ErrorCode::Locked => StoreError::Conflict,
        _ => StoreError::Git(error),
    }
}

/// Points between the steps of a commit, where tests simulate a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    ObjectsWritten,
    ChunkRefWritten,
}

#[cfg(test)]
thread_local! {
    /// Makes the next commit on this thread stop after the step.
    pub(crate) static CRASH_AFTER: std::cell::Cell<Option<Step>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn checkpoint(step: Step) -> Result<()> {
    if CRASH_AFTER.with(|c| c.get()) == Some(step) {
        return Err(StoreError::io(
            "crash test",
            std::io::Error::other(format!("simulated crash after {step:?}")),
        ));
    }
    Ok(())
}

#[cfg(not(test))]
fn checkpoint(_step: Step) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_add_up_field_by_field() {
        let mut totals = serde_json::Map::new();
        add_numbers(
            &mut totals,
            &serde_json::json!({"words_inserted": 3, "words_deleted": 1}),
        );
        add_numbers(&mut totals, &serde_json::json!({"words_inserted": 2, "note": "x"}));
        assert_eq!(
            serde_json::Value::Object(totals),
            serde_json::json!({"words_inserted": 5, "words_deleted": 1})
        );
    }

    #[test]
    fn trailer_values_stay_on_one_line() {
        assert_eq!(one_line(" 21.2\n(beta)\r"), "21.2 (beta)");
        assert_eq!(one_line("\n"), "");
        assert_eq!(extractor_token(None), TEXT_PENDING);
        let plugin = Extractor::new(ExtractorKind::Plugin, "21.2");
        assert_eq!(extractor_token(Some(&plugin)), "plugin 21.2");
        let idml = Extractor::new(ExtractorKind::Idml, "");
        assert_eq!(extractor_token(Some(&idml)), "idml");
    }
}
