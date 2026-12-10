//! Comparing two snapshots of a project (DF-1, DF-10; RP-1 to RP-4).
//!
//! Files are matched by file ID. Each changed file's text is diffed with
//! `bookworm_core::diff_models`, both sides from one kind of extractor
//! (DF-10): the plugin's when both versions have it, otherwise the
//! converter's, made on demand from the stored bytes when a version lacks
//! it and kept as a text revision (ST-5). An added file is compared with
//! nothing, and a removed one with nothing in its place.
//!
//! The reports go to `<data>/reports/<project-id>/`:
//!
//! - Markdown for the owner: the totals, then each changed file with its
//!   changes as `bookworm_core::report::markdown` writes them;
//! - JSON in format `bookworm.compare/1`: the totals and, for each changed
//!   file, its whole diff in format `bookworm.diff/1`.

use std::collections::BTreeMap;

use bookworm_core::report::{self, Labels, escape_inline};
use bookworm_core::{DiffOptions, DocumentDiff, ExtractorKind, Summary, TextModel, diff_models};
use bookworm_store::{FileId, FileKind, FileMeta, Label, ProjectRepo, SnapshotId, SnapshotInfo, StoreError};
use serde::Serialize;

use crate::api::{CompareParams, CompareResult};
use crate::data::{create_private_dir, write_atomic};
use crate::engine::{Engine, from_unix, no_snapshot};
use crate::error::EngineError;
use crate::projects::ProjectEntry;
use crate::text::ConverterSource;

/// The format of the JSON report.
pub const COMPARE_FORMAT: &str = "bookworm.compare/1";

impl Engine {
    /// `compare`: diffs the text of two snapshots and writes the reports.
    /// `old` may be `previous`, the snapshot before `new`, and `new` may be
    /// `latest`.
    pub fn compare(&self, params: CompareParams) -> Result<CompareResult, EngineError> {
        let entry = self.project(&params.project)?;
        let repo = self
            .open_history(&entry.id)?
            .ok_or_else(|| EngineError::not_found(format!("Project {} has no snapshots yet", entry.name)))?;
        let history = repo.snapshots()?;
        let new_index = if params.new == "latest" {
            history
                .len()
                .checked_sub(1)
                .ok_or_else(|| EngineError::not_found(format!("Project {} has no snapshots yet", entry.name)))?
        } else {
            find(&history, &params.new)?
        };
        let old_index = if params.old == "previous" {
            new_index.checked_sub(1).ok_or_else(|| {
                EngineError::not_found(format!(
                    "Snapshot {} is the project's first; there is none before it",
                    history[new_index].id
                ))
            })?
        } else {
            find(&history, &params.old)?
        };
        let old = &history[old_index];
        let new = &history[new_index];
        let options = DiffOptions {
            ignore_punctuation: params.ignore_punctuation,
        };
        let files = compare_files(&repo, &old.id, &new.id, options)?;
        let summary = files
            .iter()
            .filter_map(|f| f.diff.as_ref())
            .fold(Summary::default(), |total, diff| total + diff.summary);
        let labels: BTreeMap<SnapshotId, Label> = repo.labels()?.into_iter().collect();
        let sides = Sides {
            old: Side::of(old, labels.get(&old.id)),
            new: Side::of(new, labels.get(&new.id)),
        };

        let folder = self.data.reports(&entry.id);
        create_private_dir(&folder)?;
        let stem = format!(
            "{}_{}{}",
            old.id,
            new.id,
            if params.ignore_punctuation {
                "_no-punctuation"
            } else {
                ""
            }
        );
        let markdown_path = folder.join(format!("{stem}.md"));
        let json_path = folder.join(format!("{stem}.json"));
        write_atomic(
            &markdown_path,
            markdown(&entry, &sides, params.ignore_punctuation, &summary, &files).as_bytes(),
        )?;
        write_atomic(
            &json_path,
            json(&entry, &sides, params.ignore_punctuation, &summary, &files)?.as_bytes(),
        )?;
        Ok(CompareResult {
            markdown: markdown_path,
            json: json_path,
            summary,
        })
    }
}

fn find(history: &[SnapshotInfo], id: &str) -> Result<usize, EngineError> {
    history
        .iter()
        .position(|info| info.id.as_str() == id)
        .ok_or_else(|| no_snapshot(id))
}

/// What happened to one file between the two snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum FileStatus {
    Added,
    Changed,
    Removed,
}

/// One file that differs between the snapshots.
struct FileDiff {
    id: FileId,
    path: String,
    status: FileStatus,
    /// None when the text could not be compared, with the reason.
    diff: Option<DocumentDiff>,
    reason: Option<String>,
}

/// The files that differ, in the new snapshot's order, then the removed
/// ones in the old snapshot's order.
fn compare_files(
    repo: &ProjectRepo,
    old: &SnapshotId,
    new: &SnapshotId,
    options: DiffOptions,
) -> Result<Vec<FileDiff>, EngineError> {
    let old_files = repo.files(old)?;
    let new_files = repo.files(new)?;
    let old_by_id: BTreeMap<&FileId, &FileMeta> = old_files.iter().map(|(id, meta)| (id, meta)).collect();
    let mut out = Vec::new();
    for (id, meta) in &new_files {
        let before = old_by_id.get(id).copied();
        if before.is_some_and(|b| b.sha256 == meta.sha256 && b.size == meta.size) {
            continue;
        }
        let status = if before.is_some() {
            FileStatus::Changed
        } else {
            FileStatus::Added
        };
        let picked = pick_texts(repo, before.map(|m| (old, m)), Some((new, meta)), id)?;
        out.push(file_diff(id, &meta.path, status, picked, options));
    }
    for (id, meta) in &old_files {
        if new_files.iter().any(|(new_id, _)| new_id == id) {
            continue;
        }
        let picked = pick_texts(repo, Some((old, meta)), None, id)?;
        out.push(file_diff(id, &meta.path, FileStatus::Removed, picked, options));
    }
    Ok(out)
}

fn file_diff(id: &FileId, path: &str, status: FileStatus, picked: Picked, options: DiffOptions) -> FileDiff {
    let (diff, reason) = match picked {
        Picked::Texts(old, new) => {
            let old = old.unwrap_or_else(|| empty_like(new.as_ref()));
            let new = new.unwrap_or_else(|| empty_like(Some(&old)));
            (Some(diff_models(&old, &new, options)), None)
        }
        Picked::NotCompared(reason) => (None, Some(reason)),
    };
    FileDiff {
        id: id.clone(),
        path: path.to_string(),
        status,
        diff,
        reason,
    }
}

/// An empty model from the same extractor, to compare a file with nothing.
fn empty_like(model: Option<&TextModel>) -> TextModel {
    TextModel {
        extractor: model.map_or_else(bookworm_convert::extractor, |m| m.extractor.clone()),
        stories: Vec::new(),
    }
}

/// The texts to diff, or why there are none.
enum Picked {
    Texts(Option<TextModel>, Option<TextModel>),
    NotCompared(String),
}

/// Kinds of extractor in the order DF-10 prefers them.
const PREFERENCE: [ExtractorKind; 3] = [ExtractorKind::Plugin, ExtractorKind::Converter, ExtractorKind::Idml];

/// Chooses one kind of extractor for both versions of a file (DF-10).
fn pick_texts(
    repo: &ProjectRepo,
    old: Option<(&SnapshotId, &FileMeta)>,
    new: Option<(&SnapshotId, &FileMeta)>,
    file: &FileId,
) -> Result<Picked, EngineError> {
    let meta = new.or(old).map(|(_, meta)| meta);
    if meta.is_some_and(|m| m.kind == FileKind::Book) {
        return Ok(Picked::NotCompared("books have no text yet".to_string()));
    }
    let mut old_kinds = match old {
        Some((snapshot, _)) => kinds(repo, snapshot, file)?,
        None => Vec::new(),
    };
    let mut new_kinds = match new {
        Some((snapshot, _)) => kinds(repo, snapshot, file)?,
        None => Vec::new(),
    };
    // A kind of extractor is usable when every version there is has it.
    let usable = |old_kinds: &[ExtractorKind], new_kinds: &[ExtractorKind], kind| {
        (old.is_none() || old_kinds.contains(&kind)) && (new.is_none() || new_kinds.contains(&kind))
    };
    if !usable(&old_kinds, &new_kinds, ExtractorKind::Plugin) {
        // The converter's text, made now where a version lacks it.
        for (side, kinds) in [(old, &mut old_kinds), (new, &mut new_kinds)] {
            if let Some((snapshot, meta)) = side
                && !kinds.contains(&ExtractorKind::Converter)
                && convert_on_demand(repo, snapshot, file, meta)?
            {
                kinds.push(ExtractorKind::Converter);
            }
        }
    }
    for kind in PREFERENCE {
        if usable(&old_kinds, &new_kinds, kind) {
            let text = |side: Option<(&SnapshotId, &FileMeta)>| -> Result<Option<TextModel>, StoreError> {
                match side {
                    Some((snapshot, _)) => repo.text_from(snapshot, file, kind),
                    None => Ok(None),
                }
            };
            return Ok(Picked::Texts(text(old)?, text(new)?));
        }
    }
    let reason = if old.is_some() && old_kinds.is_empty() {
        "the old version's text is pending"
    } else if new.is_some() && new_kinds.is_empty() {
        "the new version's text is pending"
    } else {
        "the two versions' texts come from different extractors, so a diff would mix their differences with edits"
    };
    Ok(Picked::NotCompared(reason.to_string()))
}

/// The kinds of extractor a version has text from.
fn kinds(repo: &ProjectRepo, snapshot: &SnapshotId, file: &FileId) -> Result<Vec<ExtractorKind>, EngineError> {
    Ok(repo
        .text_revisions(snapshot, file)?
        .into_iter()
        .map(|extractor| extractor.kind)
        .collect())
}

/// Runs the converter on a version's stored bytes and keeps the text as a
/// revision (ST-5). False when the converter cannot read them.
fn convert_on_demand(
    repo: &ProjectRepo,
    snapshot: &SnapshotId,
    file: &FileId,
    meta: &FileMeta,
) -> Result<bool, EngineError> {
    let mut bytes = Vec::with_capacity(usize::try_from(meta.size).unwrap_or(0));
    repo.write_file(snapshot, file, &mut bytes)?;
    let name = meta.path.rsplit('/').next().unwrap_or(&meta.path);
    let Ok(extracted) = ConverterSource.extract_bytes(&bytes, name) else {
        return Ok(false);
    };
    if extracted.model.extractor.kind != ExtractorKind::Converter {
        return Ok(false);
    }
    match repo.add_text_revision(snapshot, file, &extracted.model) {
        Ok(()) | Err(StoreError::RevisionExists { .. }) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

// ---------------------------------------------------------------------------
// Reports

struct Sides {
    old: Side,
    new: Side,
}

#[derive(Serialize)]
struct Side {
    snapshot: String,
    time: jiff::Timestamp,
    label: Option<String>,
}

impl Side {
    fn of(info: &SnapshotInfo, label: Option<&Label>) -> Self {
        Self {
            snapshot: info.id.to_string(),
            time: from_unix(info.time),
            label: label.and_then(|l| l.label.clone()),
        }
    }

    /// "snapshot 20261210T080000Z-a1b2c3 (2026-12-10T08:00:00Z, “Sent”)".
    fn describe(&self) -> String {
        match &self.label {
            Some(label) => format!("snapshot {} ({}, “{label}”)", self.snapshot, self.time),
            None => format!("snapshot {} ({})", self.snapshot, self.time),
        }
    }
}

fn markdown(
    entry: &ProjectEntry,
    sides: &Sides,
    ignore_punctuation: bool,
    total: &Summary,
    files: &[FileDiff],
) -> String {
    let mut out = format!("# Text changes in {}\n\n", escape_inline(&entry.name));
    out.push_str(&format!("- Old version: {}\n", escape_inline(&sides.old.describe())));
    out.push_str(&format!("- New version: {}\n", escape_inline(&sides.new.describe())));
    out.push_str(if ignore_punctuation {
        "- Changes to punctuation alone are hidden.\n"
    } else {
        "- Changes to punctuation are shown.\n"
    });
    out.push_str("\nInserted text is **bold**; deleted text is ~~struck through~~.\n\n");
    if files.is_empty() {
        out.push_str("No file changed.\n");
        return out;
    }
    out.push_str("## Summary\n\n");
    out.push_str(&format!(
        "- Paragraphs: {} inserted, {} deleted, {} changed, {} moved, {} split, {} joined\n",
        total.paragraphs_inserted,
        total.paragraphs_deleted,
        total.paragraphs_modified,
        total.paragraphs_moved,
        total.paragraphs_split,
        total.paragraphs_joined
    ));
    out.push_str(&format!(
        "- Words: {} inserted, {} deleted\n",
        total.words_inserted, total.words_deleted
    ));
    out.push_str(&format!(
        "- Sentences: {} inserted, {} deleted, {} changed\n",
        total.sentences_inserted, total.sentences_deleted, total.sentences_modified
    ));
    out.push_str("\n## Files\n\n");
    for file in files {
        let status = match file.status {
            FileStatus::Added => "added",
            FileStatus::Changed => "changed",
            FileStatus::Removed => "removed",
        };
        let detail = match (&file.diff, &file.reason) {
            (Some(diff), _) if diff.is_empty() => "no text changes".to_string(),
            (Some(diff), _) => format!(
                "{} words inserted, {} deleted",
                diff.summary.words_inserted, diff.summary.words_deleted
            ),
            (None, Some(reason)) => format!("text not compared: {reason}"),
            (None, None) => "text not compared".to_string(),
        };
        out.push_str(&format!("- {}: {status}; {detail}\n", escape_inline(&file.path)));
    }
    for file in files {
        let Some(diff) = &file.diff else {
            continue;
        };
        if diff.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {}\n\n", escape_inline(&file.path)));
        out.push_str(&format!(
            "Old text from the {}, new text from the {}.\n",
            escape_inline(&diff.old_extractor.to_string()),
            escape_inline(&diff.new_extractor.to_string())
        ));
        out.push_str(&file_body(diff));
    }
    out
}

/// A file's changes as `bookworm_core::report::markdown` writes them,
/// without its header and with headings one level down, under the file's
/// own heading.
fn file_body(diff: &DocumentDiff) -> String {
    let labels = Labels { old: "old", new: "new" };
    let full = report::markdown(diff, labels);
    let mut body = String::new();
    let mut in_header = true;
    for line in full.lines() {
        if in_header {
            // The header ends with the line that explains bold and strike.
            if line.starts_with("Inserted text is") {
                in_header = false;
            }
            continue;
        }
        if line.starts_with("## ") {
            body.push('#');
        }
        body.push_str(line);
        body.push('\n');
    }
    body
}

#[derive(Serialize)]
struct JsonReport<'a> {
    format: &'static str,
    project: JsonProject<'a>,
    old: &'a Side,
    new: &'a Side,
    ignore_punctuation: bool,
    summary: &'a Summary,
    files: Vec<JsonFile<'a>>,
}

#[derive(Serialize)]
struct JsonProject<'a> {
    id: &'a str,
    name: &'a str,
}

#[derive(Serialize)]
struct JsonFile<'a> {
    id: &'a FileId,
    path: &'a str,
    status: FileStatus,
    /// The file's diff in format `bookworm.diff/1`, or null.
    diff: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
}

fn json(
    entry: &ProjectEntry,
    sides: &Sides,
    ignore_punctuation: bool,
    total: &Summary,
    files: &[FileDiff],
) -> Result<String, EngineError> {
    let mut json_files = Vec::with_capacity(files.len());
    for file in files {
        let diff = match &file.diff {
            Some(diff) => {
                let labels = Labels {
                    old: &sides.old.snapshot,
                    new: &sides.new.snapshot,
                };
                Some(
                    serde_json::from_str(&report::json(diff, labels))
                        .map_err(|e| EngineError::failed(format!("Cannot write the report: {e}")))?,
                )
            }
            None => None,
        };
        json_files.push(JsonFile {
            id: &file.id,
            path: &file.path,
            status: file.status,
            diff,
            reason: file.reason.as_deref(),
        });
    }
    let report = JsonReport {
        format: COMPARE_FORMAT,
        project: JsonProject {
            id: &entry.id,
            name: &entry.name,
        },
        old: &sides.old,
        new: &sides.new,
        ignore_punctuation,
        summary: total,
        files: json_files,
    };
    let mut text = serde_json::to_string_pretty(&report)
        .map_err(|e| EngineError::failed(format!("Cannot write the report: {e}")))?;
    text.push('\n');
    Ok(text)
}
