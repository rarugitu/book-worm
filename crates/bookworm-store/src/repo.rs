//! A project's history repository (PRD §12.3; ST-1, ST-2, ST-9).
//!
//! One bare git repository per project, with no working tree. Snapshots
//! are commits on `refs/heads/main`; each snapshot's chunks hang off
//! `refs/bookworm/chunks/<snapshot-id>`. Nothing here moves a ref
//! backwards or deletes one.

use std::fs;
use std::path::{Path, PathBuf};

use bookworm_core::TextModel;
use git2::{Commit, ConfigLevel, ErrorCode, Oid, Repository, RepositoryInitOptions, Signature, Time, Tree};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::chunk::ChunkConfig;
use crate::error::{Result, StoreError};
use crate::ids::{FileId, SnapshotId};
use crate::records::{ChunkList, FileMeta, ProjectRecord, SnapshotSummary};
use crate::snapshot::{SnapshotInfo, SnapshotOptions, SnapshotWriter, Trigger};
use crate::text::read_text_tree;

pub(crate) const MAIN: &str = "refs/heads/main";
pub(crate) const CHUNKS_PREFIX: &str = "refs/bookworm/chunks/";
pub(crate) const TEXT_PREFIX: &str = "refs/bookworm/text/";
pub(crate) const LABELS: &str = "refs/bookworm/labels";
pub(crate) const BLOB_MODE: i32 = 0o100_644;
pub(crate) const TREE_MODE: i32 = 0o040_000;

/// The author and committer of every BookWorm commit.
const SIGNATURE_NAME: &str = "BookWorm";
const SIGNATURE_EMAIL: &str = "bookworm@localhost";

const CONFIG_VERSION: &str = "bookworm.version";
const CONFIG_MIN: &str = "bookworm.chunkMin";
const CONFIG_AVG: &str = "bookworm.chunkAvg";
const CONFIG_MAX: &str = "bookworm.chunkMax";
const STORE_VERSION: i64 = 1;

/// One project's history: snapshots, chunks, text revisions and labels.
pub struct ProjectRepo {
    pub(crate) repo: Repository,
    path: PathBuf,
    chunking: ChunkConfig,
}

impl ProjectRepo {
    /// Creates an empty history in a new or empty folder. The chunk sizes
    /// are fixed for the repository's life, so that every snapshot cuts
    /// files the same way and dedupes against the earlier ones.
    pub fn create(path: impl AsRef<Path>, chunking: ChunkConfig) -> Result<Self> {
        let path = path.as_ref();
        chunking.validate()?;
        if path.exists() {
            let mut entries = fs::read_dir(path).map_err(|e| StoreError::io(path, e))?;
            if entries.next().is_some() {
                return Err(StoreError::NotEmpty(path.to_path_buf()));
            }
        }
        let mut options = RepositoryInitOptions::new();
        options
            .bare(true)
            .no_reinit(true)
            .mkdir(true)
            .mkpath(true)
            .initial_head("main")
            .description("BookWorm project history");
        let repo = Repository::init_opts(path, &options)?;
        {
            let mut config = repo.config()?.open_level(ConfigLevel::Local)?;
            config.set_i64(CONFIG_VERSION, STORE_VERSION)?;
            config.set_i64(CONFIG_MIN, i64::from(chunking.min))?;
            config.set_i64(CONFIG_AVG, i64::from(chunking.avg))?;
            config.set_i64(CONFIG_MAX, i64::from(chunking.max))?;
            // Objects and refs reach the disk before the next step starts,
            // so a power cut cannot leave a ref to a missing object (NFR-5).
            config.set_bool("core.fsyncObjectFiles", true)?;
            // BookWorm decides when a history is packed. The git commands it
            // runs must not start git's own maintenance, which works in the
            // background after the command returns and can delete files
            // while BookWorm reads them. That includes a push received by a
            // history, as by the S3 tool's local remote.
            config.set_bool("maintenance.auto", false)?;
            config.set_i64("gc.auto", 0)?;
            config.set_bool("receive.autoGc", false)?;
        }
        drop(repo);
        owner_only(path)?;
        Self::open(path)
    }

    /// Opens a history created by [`ProjectRepo::create`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let not_a_store = || StoreError::NotAStore(path.to_path_buf());
        let repo = Repository::open_bare(path).map_err(|_| not_a_store())?;
        let config = repo.config()?;
        if config.get_i64(CONFIG_VERSION).ok() != Some(STORE_VERSION) {
            return Err(not_a_store());
        }
        let size = |key: &str| -> Result<u32> {
            let value = config.get_i64(key).map_err(|_| not_a_store())?;
            u32::try_from(value).map_err(|_| StoreError::corrupt(format!("bad {key} {value}")))
        };
        let chunking = ChunkConfig::new(size(CONFIG_MIN)?, size(CONFIG_AVG)?, size(CONFIG_MAX)?)?;
        Ok(ProjectRepo {
            repo,
            path: path.to_path_buf(),
            chunking,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn chunking(&self) -> ChunkConfig {
        self.chunking
    }

    /// Starts a snapshot on top of the latest one. Files are added one at
    /// a time, so only one file's bytes need to be in memory; nothing is
    /// visible in the history until [`SnapshotWriter::commit`].
    pub fn begin_snapshot(&self, options: SnapshotOptions) -> Result<SnapshotWriter<'_>> {
        SnapshotWriter::begin(self, options)
    }

    /// Every snapshot, oldest first.
    pub fn snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        let mut history = Vec::new();
        let mut next = self.main_tip()?;
        while let Some(oid) = next {
            let commit = self.repo.find_commit(oid)?;
            history.push(SnapshotInfo::from_commit(&commit)?);
            next = commit.parent_ids().next();
        }
        history.reverse();
        Ok(history)
    }

    /// The newest snapshot, if there is one.
    pub fn latest(&self) -> Result<Option<SnapshotInfo>> {
        match self.main_tip()? {
            Some(oid) => Ok(Some(SnapshotInfo::from_commit(&self.repo.find_commit(oid)?)?)),
            None => Ok(None),
        }
    }

    pub fn snapshot(&self, id: &SnapshotId) -> Result<SnapshotInfo> {
        SnapshotInfo::from_commit(&self.snapshot_commit(id)?)
    }

    /// `project.json` of a snapshot.
    pub fn project(&self, id: &SnapshotId) -> Result<ProjectRecord> {
        read_json(&self.repo, &self.snapshot_tree(id)?, "project.json")
    }

    /// The snapshot's files, in the order the snapshot listed them.
    pub fn files(&self, id: &SnapshotId) -> Result<Vec<(FileId, FileMeta)>> {
        let tree = self.snapshot_tree(id)?;
        let project: ProjectRecord = read_json(&self.repo, &tree, "project.json")?;
        project
            .files
            .into_iter()
            .map(|file| {
                let meta = read_json(&self.repo, &tree, &format!("files/{}/meta.json", file.id))?;
                Ok((file.id, meta))
            })
            .collect()
    }

    pub fn file(&self, id: &SnapshotId, file: &FileId) -> Result<FileMeta> {
        read_json(&self.repo, &self.file_tree(id, file)?, "meta.json")
    }

    pub fn chunk_list(&self, id: &SnapshotId, file: &FileId) -> Result<ChunkList> {
        read_json(&self.repo, &self.file_tree(id, file)?, "chunks.json")
    }

    /// `summary.json`: the change summary against the previous snapshot.
    pub fn summary(&self, id: &SnapshotId) -> Result<SnapshotSummary> {
        read_json(&self.repo, &self.snapshot_tree(id)?, "summary.json")
    }

    /// The text captured with the snapshot. For a version whose text was
    /// pending, the first text revision added later (ST-5), if any.
    pub fn text(&self, id: &SnapshotId, file: &FileId) -> Result<Option<TextModel>> {
        if let Some(model) = self.captured_text(id, file)? {
            return Ok(Some(model));
        }
        let revisions = self.later_text_revisions(id, file)?;
        match revisions.into_iter().next() {
            Some(tree) => Ok(Some(read_text_tree(&self.repo, &self.repo.find_tree(tree)?)?)),
            None => Ok(None),
        }
    }

    /// The text captured with the snapshot, ignoring later revisions.
    pub fn captured_text(&self, id: &SnapshotId, file: &FileId) -> Result<Option<TextModel>> {
        let tree = self.file_tree(id, file)?;
        match tree.get_name("text") {
            Some(entry) => Ok(Some(read_text_tree(&self.repo, &self.repo.find_tree(entry.id())?)?)),
            None => Ok(None),
        }
    }

    // -----------------------------------------------------------------------
    // Shared lookups

    pub(crate) fn main_tip(&self) -> Result<Option<Oid>> {
        ref_target(&self.repo, MAIN)
    }

    /// The commit of a snapshot on main.
    pub(crate) fn snapshot_commit(&self, id: &SnapshotId) -> Result<Commit<'_>> {
        let mut next = self.main_tip()?;
        while let Some(oid) = next {
            let commit = self.repo.find_commit(oid)?;
            if snapshot_id_of(&commit).as_ref() == Some(id) {
                return Ok(commit);
            }
            next = commit.parent_ids().next();
        }
        Err(StoreError::NoSnapshot(id.to_string()))
    }

    pub(crate) fn snapshot_tree(&self, id: &SnapshotId) -> Result<Tree<'_>> {
        Ok(self.snapshot_commit(id)?.tree()?)
    }

    pub(crate) fn file_tree(&self, id: &SnapshotId, file: &FileId) -> Result<Tree<'_>> {
        let tree = self.snapshot_tree(id)?;
        match subtree(&self.repo, &tree, &format!("files/{file}"))? {
            Some(tree) => Ok(tree),
            None => Err(StoreError::NoFile {
                snapshot: id.to_string(),
                file: file.to_string(),
            }),
        }
    }
}

/// Where a ref points, or `None` when it does not exist.
pub(crate) fn ref_target(repo: &Repository, name: &str) -> Result<Option<Oid>> {
    match repo.refname_to_id(name) {
        Ok(oid) => Ok(Some(oid)),
        Err(e) if e.code() == ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The snapshot ID a commit's trailers name, if any.
pub(crate) fn snapshot_id_of(commit: &Commit<'_>) -> Option<SnapshotId> {
    let message = commit.message().ok()?;
    let trailers = git2::message_trailers_strs(message).ok()?;
    let value = trailers.iter().find(|(key, _)| *key == "Snapshot-Id")?.1;
    SnapshotId::new(value).ok()
}

/// A subtree at `path`, or `None` when nothing is there.
pub(crate) fn subtree<'r>(repo: &'r Repository, tree: &Tree<'_>, path: &str) -> Result<Option<Tree<'r>>> {
    match tree.get_path(Path::new(path)) {
        Ok(entry) => Ok(Some(repo.find_tree(entry.id())?)),
        Err(e) if e.code() == ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn read_blob(repo: &Repository, tree: &Tree<'_>, path: &str) -> Result<Vec<u8>> {
    let entry = match tree.get_path(Path::new(path)) {
        Ok(entry) => entry,
        Err(e) if e.code() == ErrorCode::NotFound => {
            return Err(StoreError::corrupt(format!("missing {path}")));
        }
        Err(e) => return Err(e.into()),
    };
    Ok(repo.find_blob(entry.id())?.content().to_vec())
}

pub(crate) fn read_json<T: DeserializeOwned>(repo: &Repository, tree: &Tree<'_>, path: &str) -> Result<T> {
    let bytes = read_blob(repo, tree, path)?;
    serde_json::from_slice(&bytes).map_err(|e| StoreError::corrupt(format!("bad {path}: {e}")))
}

/// The signature of BookWorm's commits at `time` (seconds since 1970, UTC).
pub(crate) fn signature(time: i64) -> Result<Signature<'static>> {
    Ok(Signature::new(SIGNATURE_NAME, SIGNATURE_EMAIL, &Time::new(time, 0))?)
}

/// A copy of `base` with the tree `leaf` at `path`, replacing whatever was
/// there. Returns the new root tree.
pub(crate) fn insert_tree_at(repo: &Repository, base: Option<&Tree<'_>>, path: &[&str], leaf: Oid) -> Result<Oid> {
    let Some((first, rest)) = path.split_first() else {
        return Ok(leaf);
    };
    let mut builder = repo.treebuilder(base)?;
    let child = match base.and_then(|tree| tree.get_name(first)) {
        Some(entry) => Some(repo.find_tree(entry.id())?),
        None => None,
    };
    let child = insert_tree_at(repo, child.as_ref(), rest, leaf)?;
    builder.insert(first, child, TREE_MODE)?;
    Ok(builder.write()?)
}

/// Pretty JSON with one value per line, so that git's delta compression
/// finds the unchanged lines between versions.
pub(crate) fn json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|e| StoreError::Text(e.to_string()))?;
    bytes.push(b'\n');
    Ok(bytes)
}

impl Trigger {
    pub fn as_str(&self) -> &'static str {
        match self {
            Trigger::Daily => "daily",
            Trigger::Request => "request",
            Trigger::CatchUp => "catch-up",
        }
    }

    pub fn parse(text: &str) -> Option<Trigger> {
        match text {
            "daily" => Some(Trigger::Daily),
            "request" => Some(Trigger::Request),
            "catch-up" => Some(Trigger::CatchUp),
            _ => None,
        }
    }
}

/// Repositories are readable only by their owner (NFR-7).
#[cfg(unix)]
fn owner_only(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| StoreError::io(path, e))
}

#[cfg(not(unix))]
fn owner_only(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_histories_turn_off_git_maintenance() {
        let dir = tempfile::TempDir::new().expect("a temporary folder");
        let history = ProjectRepo::create(dir.path().join("history"), ChunkConfig::default()).expect("a history");
        let config = history.repo.config().expect("config").snapshot().expect("a snapshot");
        assert_eq!(config.get_bool("maintenance.auto").ok(), Some(false));
        assert_eq!(config.get_i64("gc.auto").ok(), Some(0));
        assert_eq!(config.get_bool("receive.autogc").ok(), Some(false));
    }
}
