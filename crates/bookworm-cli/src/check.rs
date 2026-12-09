//! Spike S1: how well does the converter read real documents?
//!
//! Converts every .indd and .indt file under a folder, reads the text of
//! the result and, where InDesign's own IDML export of the same document
//! sits next to it (same name, .idml), compares the two texts.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use bookworm_core::report::escape_inline;
use bookworm_core::{DiffOptions, Extractor, ExtractorKind, Summary, TextModel, diff_models};
use bookworm_idml::read_idml;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct FileCheck {
    /// Path relative to the checked folder.
    pub file: String,
    pub bytes: u64,
    pub saved_by: Option<String>,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub convert_ms: u128,
    pub read_ms: u128,
    pub warnings: usize,
    /// The first warnings, to see what kinds come up.
    pub warning_samples: Vec<String>,
    pub stories: usize,
    pub paragraphs: usize,
    pub words: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<ReferenceCheck>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Converted, and the IDML read back.
    Read,
    /// The converter refused or failed.
    ConvertFailed,
    /// The converter stopped on an internal error.
    ConvertCrashed,
    /// Converted, but the IDML could not be read.
    ReadFailed,
}

/// Comparison with InDesign's own IDML export of the same document.
#[derive(Debug, Serialize)]
pub struct ReferenceCheck {
    pub file: String,
    pub stories: usize,
    pub paragraphs: usize,
    pub words: usize,
    /// The canonical texts are identical.
    pub identical: bool,
    /// 1 − (words inserted + deleted) / (words in both): 1.0 is identical
    /// text, 0.0 nothing in common.
    pub word_agreement: f64,
    /// The diff from InDesign's text (old) to the converter's (new).
    pub summary: Summary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

const WARNING_SAMPLES: usize = 5;

pub fn check_folder(folder: &Path) -> Result<Vec<FileCheck>> {
    let mut files = Vec::new();
    collect_documents(folder, &mut files).with_context(|| format!("cannot list {}", folder.display()))?;
    files.sort();
    Ok(files.iter().map(|path| check_file(folder, path)).collect())
}

fn collect_documents(folder: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect_documents(&path, files)?;
        } else if kind.is_file() && has_extension(&path, &["indd", "indt"]) {
            files.push(path);
        }
    }
    Ok(())
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// InDesign's IDML export next to a document: same name, .idml.
fn reference_for(path: &Path) -> Option<PathBuf> {
    let folder = path.parent()?;
    let stem = path.file_stem()?;
    fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|candidate| {
            candidate.file_stem() == Some(stem) && has_extension(candidate, &["idml"]) && candidate.is_file()
        })
}

fn check_file(root: &Path, path: &Path) -> FileCheck {
    let relative = path.strip_prefix(root).unwrap_or(path).display().to_string();
    let mut check = FileCheck {
        file: relative,
        bytes: 0,
        saved_by: None,
        outcome: Outcome::ConvertFailed,
        error: None,
        convert_ms: 0,
        read_ms: 0,
        warnings: 0,
        warning_samples: Vec::new(),
        stories: 0,
        paragraphs: 0,
        words: 0,
        reference: None,
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            check.error = Some(e.to_string());
            return check;
        }
    };
    check.bytes = bytes.len() as u64;
    check.saved_by = bookworm_convert::saved_by(&bytes);

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let started = Instant::now();
    let converted = bookworm_convert::convert(&bytes, &name);
    check.convert_ms = started.elapsed().as_millis();
    let converted = match converted {
        Ok(converted) => converted,
        Err(e) => {
            check.outcome = match e {
                bookworm_convert::ConvertError::Crashed(_) => Outcome::ConvertCrashed,
                _ => Outcome::ConvertFailed,
            };
            check.error = Some(e.to_string());
            return check;
        }
    };
    check.warnings = converted.warnings.len();
    check.warning_samples = converted.warnings.iter().take(WARNING_SAMPLES).cloned().collect();

    let started = Instant::now();
    let model = read_idml(&converted.idml, bookworm_convert::extractor());
    check.read_ms = started.elapsed().as_millis();
    let model = match model {
        Ok(model) => model,
        Err(e) => {
            check.outcome = Outcome::ReadFailed;
            check.error = Some(e.to_string());
            return check;
        }
    };
    check.outcome = Outcome::Read;
    check.stories = model.stories.len();
    check.paragraphs = model.paragraph_count();
    check.words = model.word_count();
    check.reference = reference_for(path).map(|reference| compare_with_reference(&reference, &model));
    check
}

fn compare_with_reference(reference: &Path, converted: &TextModel) -> ReferenceCheck {
    let file = reference
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut result = ReferenceCheck {
        file,
        stories: 0,
        paragraphs: 0,
        words: 0,
        identical: false,
        word_agreement: 0.0,
        summary: Summary::default(),
        error: None,
    };
    let model = fs::read(reference).map_err(|e| e.to_string()).and_then(|bytes| {
        read_idml(&bytes, Extractor::new(ExtractorKind::Plugin, "InDesign export")).map_err(|e| e.to_string())
    });
    let model = match model {
        Ok(model) => model,
        Err(e) => {
            result.error = Some(e);
            return result;
        }
    };
    result.stories = model.stories.len();
    result.paragraphs = model.paragraph_count();
    result.words = model.word_count();
    result.identical = model.canonical_text() == converted.canonical_text();
    let diff = diff_models(&model, converted, DiffOptions::default());
    result.summary = diff.summary;
    let total = result.words + converted.word_count();
    let changed = diff.summary.words_inserted + diff.summary.words_deleted;
    result.word_agreement = if total == 0 {
        1.0
    } else {
        1.0 - (changed as f64 / total as f64).min(1.0)
    };
    result
}

/// The results as a Markdown report.
pub fn markdown(results: &[FileCheck]) -> String {
    let mut out = String::from("# Converter check (spike S1)\n\n");
    let read = results.iter().filter(|r| r.outcome == Outcome::Read).count();
    out.push_str(&format!(
        "{} documents, {} converted and read.\n\n",
        results.len(),
        read
    ));
    if results.is_empty() {
        return out;
    }
    out.push_str("| File | Size | Saved by | Result | Convert | Warnings | Stories | Paragraphs | Words | InDesign IDML | Word agreement |\n");
    out.push_str("|---|---:|---|---|---:|---:|---:|---:|---:|---|---:|\n");
    for r in results {
        let (reference, agreement) = match &r.reference {
            None => ("none".to_string(), "".to_string()),
            Some(reference) if reference.error.is_some() => ("unreadable".to_string(), "".to_string()),
            Some(reference) => (
                format!(
                    "{} stories, {} words{}",
                    reference.stories,
                    reference.words,
                    if reference.identical { ", identical" } else { "" }
                ),
                format!("{:.1}%", reference.word_agreement * 100.0),
            ),
        };
        let result = match r.outcome {
            Outcome::Read => "read",
            Outcome::ConvertFailed => "convert failed",
            Outcome::ConvertCrashed => "convert crashed",
            Outcome::ReadFailed => "IDML unreadable",
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} ms | {} | {} | {} | {} | {} | {} |\n",
            escape_inline(&r.file),
            human_size(r.bytes),
            r.saved_by.as_deref().unwrap_or("?"),
            result,
            r.convert_ms,
            r.warnings,
            r.stories,
            r.paragraphs,
            r.words,
            reference,
            agreement
        ));
    }

    let problems: Vec<&FileCheck> = results.iter().filter(|r| r.error.is_some() || r.warnings > 0).collect();
    if !problems.is_empty() {
        out.push_str("\n## Errors and warnings\n");
        for r in problems {
            out.push_str(&format!("\n### {}\n\n", escape_inline(&r.file)));
            if let Some(error) = &r.error {
                out.push_str(&format!("- Error: {}\n", escape_inline(error)));
            }
            for warning in &r.warning_samples {
                out.push_str(&format!("- Warning: {}\n", escape_inline(warning)));
            }
            if r.warnings > r.warning_samples.len() {
                out.push_str(&format!("- … {} more warnings\n", r.warnings - r.warning_samples.len()));
            }
        }
    }
    out
}

fn human_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KIB * KIB {
        format!("{:.1} MiB", b / KIB / KIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}
