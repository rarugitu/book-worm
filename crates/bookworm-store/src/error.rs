//! Errors of the history store.

use std::path::PathBuf;

/// Why a store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("git: {0}")]
    Git(#[from] git2::Error),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0} is not a BookWorm history repository")]
    NotAStore(PathBuf),
    #[error("{0} exists and is not empty; a new history repository needs a new folder")]
    NotEmpty(PathBuf),
    #[error("bad chunk sizes: {0}")]
    BadChunkConfig(String),
    #[error("bad file ID {0:?}: use 1 to 64 ASCII letters, digits, '.', '_' or '-', not starting with '.'")]
    BadFileId(String),
    #[error("bad snapshot ID {0:?}")]
    BadSnapshotId(String),
    #[error("bad file path {0:?}")]
    BadPath(String),
    #[error("file {0} was given twice in one snapshot")]
    DuplicateFile(String),
    #[error("path {0} was given twice in one snapshot")]
    DuplicatePath(String),
    #[error("the snapshot time is before 1970")]
    BadTime,
    #[error("no snapshot {0}")]
    NoSnapshot(String),
    #[error("snapshot {snapshot} has no file {file}")]
    NoFile { snapshot: String, file: String },
    #[error("file {0} is not in the previous snapshot, so it cannot be kept as it was")]
    NotInPrevious(String),
    #[error("{0} exists; restore never overwrites a file")]
    TargetExists(PathBuf),
    #[error("the restored bytes do not match the snapshot: {0}")]
    Mismatch(String),
    #[error("the history changed while this snapshot was written, so the snapshot was not recorded")]
    Conflict,
    #[error("snapshot {snapshot} already has text from the {extractor} for file {file}")]
    RevisionExists {
        snapshot: String,
        file: String,
        extractor: String,
    },
    #[error("corrupt history: {0}")]
    Corrupt(String),
    #[error("cannot store or rebuild the text model: {0}")]
    Text(String),
    #[error("push to {remote} failed: {message}")]
    Push { remote: String, message: String },
}

impl StoreError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        StoreError::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn corrupt(message: impl Into<String>) -> Self {
        StoreError::Corrupt(message.into())
    }
}

impl From<serde_json::Error> for StoreError {
    /// JSON is only parsed from the repository, so a bad record means the
    /// history is damaged.
    fn from(error: serde_json::Error) -> Self {
        StoreError::Corrupt(format!("bad JSON record: {error}"))
    }
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;
