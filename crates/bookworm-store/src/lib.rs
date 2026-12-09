//! BookWorm's history store: one bare git repository per project (PRD
//! §8.7, §12.3).
//!
//! - Each snapshot is one commit on `refs/heads/main`, in a linear history
//!   (ST-2). Its tree holds `project.json`, `summary.json` and, per file,
//!   `meta.json`, `chunks.json` and the canonical text.
//! - File bytes are cut into content-defined chunks (FastCDC), each one a
//!   git blob, so versions and files share what they have in common
//!   (ST-3). No tracked file is ever one whole blob (ST-4).
//! - Each snapshot's chunks hang off `refs/bookworm/chunks/<snapshot-id>`.
//!   Objects are written first and refs last, so a crash never leaves a
//!   snapshot without its chunks (NFR-5).
//! - Restores rebuild a file into a new path and check its SHA-256 (RS-1,
//!   RS-2).
//! - Nothing rewrites or deletes a ref (ST-9). Text added later (ST-5) and
//!   labels (SN-8) go to refs of their own.
//!
//! ```no_run
//! use bookworm_store::{ChunkConfig, FileId, FileInput, FileKind, ProjectInfo, ProjectRepo, SnapshotOptions, Trigger};
//!
//! # fn main() -> Result<(), bookworm_store::StoreError> {
//! let repo = ProjectRepo::create("/tmp/history", ChunkConfig::default())?;
//! let bytes = std::fs::read("chapter.indd").unwrap_or_default();
//! let project = ProjectInfo::new("My book", "/Users/me/Books/My book");
//! let mut snapshot = repo.begin_snapshot(SnapshotOptions::new(project, Trigger::Request, "0.1.0"))?;
//! let id = FileId::new("chapter-1")?;
//! snapshot.add_file(FileInput::new(id.clone(), "chapter.indd", FileKind::Document, &bytes))?;
//! let committed = snapshot.commit()?;
//! repo.restore_file(&committed.info.id, &id, "/tmp/restored/chapter.indd".as_ref())?;
//! # Ok(())
//! # }
//! ```

mod chunk;
mod error;
mod ids;
mod labels;
mod push;
mod records;
mod repo;
mod restore;
mod revisions;
mod snapshot;
mod text;
mod verify;

pub use chunk::ChunkConfig;
pub use error::StoreError;
pub use ids::{FileId, SnapshotId, readable_utc};
pub use records::{
    ChangeKind, ChunkEntry, ChunkList, Chunking, FileChange, FileKind, FileMeta, Label, ParagraphEntry, ProjectRecord,
    SnapshotSummary, StoryEntry, TextComparison, TextOrder, TextStatus, TrackedFile,
};
pub use repo::ProjectRepo;
pub use restore::RestoredFile;
pub use snapshot::{
    CommittedSnapshot, FileInput, ProjectInfo, SnapshotInfo, SnapshotOptions, SnapshotStats, SnapshotWriter,
    TEXT_PENDING, Trigger,
};
pub use verify::VerifyReport;

use sha2::{Digest, Sha256};

/// SHA-256 of some bytes in lowercase hex, as `meta.json` records it.
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod crash_tests;
