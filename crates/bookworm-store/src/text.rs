//! A text model as a git tree: `<story>.txt` per story, one paragraph per
//! line, and `order.json` for the reading order and pages (PRD §12.3).
//!
//! Plain text files keep the stored text readable and let git's delta
//! compression work line by line between versions.

use std::collections::HashSet;

use bookworm_core::{ExtractorKind, Paragraph, Story, TextModel};
use git2::{Oid, Repository, Tree};
use serde_json::json;

use crate::error::{Result, StoreError};
use crate::records::{ParagraphEntry, StoryEntry, TEXT_FORMAT, TextOrder};
use crate::repo::{BLOB_MODE, json_bytes, read_blob, read_json};

pub(crate) const ORDER_FILE: &str = "order.json";

/// Longest story file name, before the `.txt` and any `~n` suffix.
const MAX_NAME: usize = 100;

/// Writes the model's tree and returns its ID.
pub(crate) fn write_text_tree(repo: &Repository, model: &TextModel) -> Result<Oid> {
    let mut builder = repo.treebuilder(None)?;
    let mut used = HashSet::new();
    let mut stories = Vec::with_capacity(model.stories.len());
    for story in &model.stories {
        let file = story_file_name(&story.id, &mut used);
        let mut text = String::new();
        let mut paragraphs = Vec::with_capacity(story.paragraphs.len());
        for paragraph in &story.paragraphs {
            push_line(&mut text, &paragraph.text);
            paragraphs.push(ParagraphEntry {
                source_index: paragraph.source_index,
                page: paragraph.page.clone(),
                kind: paragraph.kind,
            });
        }
        builder.insert(&file, repo.blob(text.as_bytes())?, BLOB_MODE)?;
        stories.push(StoryEntry {
            id: story.id.clone(),
            file,
            first_page: story.first_page.clone(),
            paragraphs,
        });
    }
    let order = TextOrder {
        format: TEXT_FORMAT.to_string(),
        extractor: model.extractor.clone(),
        stories,
    };
    builder.insert(ORDER_FILE, repo.blob(&json_bytes(&order)?)?, BLOB_MODE)?;
    Ok(builder.write()?)
}

/// The extractor kind recorded in a text tree, without reading the text.
pub(crate) fn tree_extractor_kind(repo: &Repository, tree: &Tree<'_>) -> Result<ExtractorKind> {
    let order: TextOrder = read_json(repo, tree, ORDER_FILE)?;
    Ok(order.extractor.kind)
}

/// Rebuilds the model stored in a text tree.
///
/// The core types are built through serde rather than struct literals, so
/// fields added to them later take their serde defaults here.
pub(crate) fn read_text_tree(repo: &Repository, tree: &Tree<'_>) -> Result<TextModel> {
    let order: TextOrder = read_json(repo, tree, ORDER_FILE)?;
    if order.format != TEXT_FORMAT {
        return Err(StoreError::corrupt(format!("unknown text format {}", order.format)));
    }
    let mut model: TextModel = serde_json::from_value(json!({ "extractor": order.extractor, "stories": [] }))
        .map_err(|e| StoreError::Text(e.to_string()))?;
    for entry in order.stories {
        let bytes = read_blob(repo, tree, &entry.file)?;
        let text = String::from_utf8(bytes)
            .map_err(|_| StoreError::corrupt(format!("story file {} is not UTF-8", entry.file)))?;
        let lines = split_lines(&text);
        if lines.len() != entry.paragraphs.len() {
            return Err(StoreError::corrupt(format!(
                "story file {} has {} lines, order.json lists {} paragraphs",
                entry.file,
                lines.len(),
                entry.paragraphs.len()
            )));
        }
        let mut story: Story =
            serde_json::from_value(json!({ "id": entry.id, "first_page": entry.first_page, "paragraphs": [] }))
                .map_err(|e| StoreError::Text(e.to_string()))?;
        story.paragraphs = lines
            .into_iter()
            .zip(entry.paragraphs)
            .map(|(line, stored)| {
                let mut paragraph = Paragraph::body(line, stored.source_index);
                paragraph.page = stored.page;
                paragraph.kind = stored.kind;
                paragraph
            })
            .collect();
        model.stories.push(story);
    }
    Ok(model)
}

/// The serde name of an extractor kind, such as `plugin`: it names text
/// revision folders and appears in commit trailers.
pub(crate) fn kind_name(kind: ExtractorKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

/// A copy of the model with no stories: the other side of the diff for a
/// file that was added or removed.
pub(crate) fn empty_like(model: &TextModel) -> TextModel {
    let mut empty = model.clone();
    empty.stories.clear();
    empty
}

/// Canonical text has no line breaks inside a paragraph; should one slip
/// through, it becomes a space so that lines still match paragraphs.
fn push_line(text: &mut String, paragraph: &str) {
    if paragraph.contains(['\n', '\r']) {
        text.push_str(&paragraph.replace(['\n', '\r'], " "));
    } else {
        text.push_str(paragraph);
    }
    text.push('\n');
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.strip_suffix('\n').unwrap_or(text).split('\n').collect()
}

/// A file name for a story: its ID where that is safe, with other
/// characters escaped as `%XX`, and `~2`, `~3`… for repeated IDs.
fn story_file_name(id: &str, used: &mut HashSet<String>) -> String {
    let mut base = String::new();
    for c in id.chars() {
        if base.len() >= MAX_NAME {
            break;
        }
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            base.push(c);
        } else {
            let mut buffer = [0u8; 4];
            for byte in c.encode_utf8(&mut buffer).bytes() {
                base.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    if base.is_empty() {
        base.push_str("story");
    }
    let mut name = format!("{base}.txt");
    let mut n = 2;
    while !used.insert(name.clone()) {
        name = format!("{base}~{n}.txt");
        n += 1;
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn story_file_names_are_safe_and_unique() {
        let mut used = HashSet::new();
        assert_eq!(story_file_name("u1a2", &mut used), "u1a2.txt");
        assert_eq!(story_file_name("u1a2", &mut used), "u1a2~2.txt");
        assert_eq!(story_file_name("../x", &mut used), "%2E%2E%2Fx.txt");
        assert_eq!(story_file_name("", &mut used), "story.txt");
        assert_eq!(story_file_name("ą", &mut used), "%C4%85.txt");
        assert_eq!(story_file_name("order", &mut used), "order.txt");
        let long = story_file_name(&"x".repeat(300), &mut used);
        assert!(long.len() <= MAX_NAME + 4, "{long}");
    }

    #[test]
    fn lines_round_trip() {
        for paragraphs in [vec![], vec![""], vec!["a"], vec!["a", "", "b c"]] {
            let mut text = String::new();
            for p in &paragraphs {
                push_line(&mut text, p);
            }
            assert_eq!(split_lines(&text), paragraphs);
        }
        let mut text = String::new();
        push_line(&mut text, "a\nb");
        assert_eq!(split_lines(&text), ["a b"]);
    }
}
