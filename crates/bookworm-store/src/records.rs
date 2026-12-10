//! The JSON records in a snapshot's tree (PRD §12.3). Each names its
//! format, because history is kept forever and readers must know which
//! layout they hold.

use bookworm_core::{Extractor, ParagraphKind};
use serde::{Deserialize, Serialize};

use crate::chunk::ChunkConfig;
use crate::ids::{FileId, SnapshotId};

pub const PROJECT_FORMAT: &str = "bookworm.project/1";
pub const FILE_FORMAT: &str = "bookworm.file/1";
pub const CHUNKS_FORMAT: &str = "bookworm.chunks/1";
pub const TEXT_FORMAT: &str = "bookworm.text/1";
pub const SUMMARY_FORMAT: &str = "bookworm.summary/1";
pub const LABEL_FORMAT: &str = "bookworm.label/1";

/// The algorithm named in chunk lists.
pub const CHUNK_ALGORITHM: &str = "fastcdc-2020";

/// What a tracked file is (PRD Appendix A).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// An `.indd` document.
    Document,
    /// An `.indt` template (FU-2).
    Template,
    /// An `.indb` book.
    Book,
}

impl FileKind {
    /// The kind a file's extension implies, if it is one BookWorm tracks.
    pub fn from_path(path: &str) -> Option<FileKind> {
        let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
        match extension.as_str() {
            "indd" => Some(FileKind::Document),
            "indt" => Some(FileKind::Template),
            "indb" => Some(FileKind::Book),
            _ => None,
        }
    }
}

/// `project.json`: the project as it was at the snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    pub format: String,
    pub name: String,
    /// The project's root folder on the owner's Mac.
    pub root: String,
    /// The tracked files, in the order the snapshot listed them.
    pub files: Vec<TrackedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedFile {
    pub id: FileId,
    pub path: String,
    pub kind: FileKind,
}

/// Whether a version's text was extracted when it was captured (FU-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStatus {
    Extracted,
    /// No extractor could read the file yet. Text added later is stored
    /// under the snapshot's text ref (ST-5).
    Pending,
}

/// `files/<file-id>/meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMeta {
    pub format: String,
    /// Where the file was, relative to the project root where possible,
    /// with `/` between folders.
    pub path: String,
    pub kind: FileKind,
    pub size: u64,
    /// SHA-256 of the whole file, in lowercase hex. Restore checks it (RS-2).
    pub sha256: String,
    /// The file's modification time on the owner's Mac when it was
    /// captured, in nanoseconds since 1970 (UTC). Change detection compares
    /// it with the file's time now, so an unchanged file is not read again.
    /// Absent in records written before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ns: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xmp_document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xmp_instance_id: Option<String>,
    /// The InDesign version that last saved the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indesign_version: Option<String>,
    pub text: TextStatus,
    /// What produced the captured text, when there is any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extractor: Option<Extractor>,
}

/// `files/<file-id>/chunks.json`: the chunks that rebuild the file, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkList {
    pub format: String,
    /// How the file was cut. Later snapshots may use other sizes; old lists
    /// stay valid because each chunk records its own size.
    pub chunking: Chunking,
    pub size: u64,
    pub chunks: Vec<ChunkEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunking {
    pub algorithm: String,
    pub min: u32,
    pub avg: u32,
    pub max: u32,
}

impl Chunking {
    pub(crate) fn from_config(config: &ChunkConfig) -> Self {
        Chunking {
            algorithm: CHUNK_ALGORITHM.to_string(),
            min: config.min,
            avg: config.avg,
            max: config.max,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkEntry {
    /// The chunk's git blob ID.
    pub id: String,
    pub size: u64,
}

/// `files/<file-id>/text/order.json`: reading order and pages. The text
/// itself is in one `.txt` file per story, one paragraph per line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextOrder {
    pub format: String,
    pub extractor: Extractor,
    /// The stories in reading order.
    pub stories: Vec<StoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoryEntry {
    /// InDesign's story ID.
    pub id: String,
    /// The story's text file, next to `order.json`. Story IDs that are not
    /// safe as file names are escaped here.
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_page: Option<String>,
    /// One entry per line of the text file.
    pub paragraphs: Vec<ParagraphEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParagraphEntry {
    pub source_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "is_body")]
    pub kind: ParagraphKind,
}

fn is_body(kind: &ParagraphKind) -> bool {
    *kind == ParagraphKind::default()
}

/// `summary.json`: what changed since the previous snapshot (SN-7).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotSummary {
    pub format: String,
    pub snapshot: SnapshotId,
    pub previous: Option<SnapshotId>,
    pub files_added: usize,
    pub files_changed: usize,
    pub files_unchanged: usize,
    pub files_removed: usize,
    /// The text summaries of the compared files, added up field by field.
    pub text: serde_json::Map<String, serde_json::Value>,
    pub files: Vec<FileChange>,
}

/// One file's change since the previous snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileChange {
    pub id: FileId,
    pub path: String,
    pub change: ChangeKind,
    /// Whether the text was compared, and if not, why. Absent for
    /// unchanged files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextComparison>,
    /// `bookworm_core::Summary` of the text diff, as JSON. Kept as JSON so
    /// that fields added to the core summary are stored without changes here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Changed,
    Unchanged,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextComparison {
    /// Both sides had text from the same kind of extractor (DF-10).
    Compared,
    /// The new version has no text yet.
    Pending,
    /// The previous version has no text from the new text's extractor.
    PreviousPending,
    /// Both have text, from different kinds of extractor, so a diff would
    /// mix extractor differences with edits (DF-10).
    DifferentExtractors,
}

/// One snapshot's label and note in `refs/bookworm/labels` (SN-8).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LabelRecord {
    pub format: String,
    #[serde(flatten)]
    pub label: Label,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_from_extensions() {
        assert_eq!(FileKind::from_path("a/Chapter 1.INDD"), Some(FileKind::Document));
        assert_eq!(FileKind::from_path("series.indt"), Some(FileKind::Template));
        assert_eq!(FileKind::from_path("book.indb"), Some(FileKind::Book));
        assert_eq!(FileKind::from_path("chapter.idml"), None);
        assert_eq!(FileKind::from_path("indd"), None);
    }

    #[test]
    fn paragraph_entries_stay_small() {
        let entry = ParagraphEntry {
            source_index: 3,
            page: None,
            kind: ParagraphKind::Body,
        };
        assert_eq!(serde_json::to_string(&entry).expect("JSON"), r#"{"source_index":3}"#);
        let footnote: ParagraphEntry =
            serde_json::from_str(r#"{"source_index":2,"page":"7","kind":"footnote"}"#).expect("JSON");
        assert_eq!(footnote.kind, ParagraphKind::Footnote);
        assert_eq!(footnote.page.as_deref(), Some("7"));
    }
}
