//! Compare reports (PRD §8.9, RP-1 to RP-4): Markdown for people, JSON for
//! programs. In Markdown, inserted text is **bold** and deleted text is
//! ~~struck through~~.

use serde::Serialize;

use crate::diff::{Change, ChangeClass, DocumentDiff, Location, Place, Segment, StoryDiff, StoryStatus, Summary};
use crate::model::{Extractor, ParagraphKind};

/// Format identifier written into JSON reports. A format can gain fields,
/// such as `class` and the sentence counts, so readers must skip fields
/// they do not know. A breaking change gets a new number (plan decision 7).
pub const JSON_FORMAT: &str = "bookworm.diff/1";

/// Names shown for the two versions, such as file names or version labels.
#[derive(Debug, Clone, Copy)]
pub struct Labels<'a> {
    pub old: &'a str,
    pub new: &'a str,
}

#[derive(Serialize)]
struct JsonReport<'a> {
    format: &'static str,
    old: JsonSide<'a>,
    new: JsonSide<'a>,
    ignore_punctuation: bool,
    summary: &'a Summary,
    stories: &'a [StoryDiff],
}

#[derive(Serialize)]
struct JsonSide<'a> {
    label: &'a str,
    extractor: &'a Extractor,
}

/// The JSON report, pretty-printed.
pub fn json(diff: &DocumentDiff, labels: Labels<'_>) -> String {
    let report = JsonReport {
        format: JSON_FORMAT,
        old: JsonSide {
            label: labels.old,
            extractor: &diff.old_extractor,
        },
        new: JsonSide {
            label: labels.new,
            extractor: &diff.new_extractor,
        },
        ignore_punctuation: diff.ignore_punctuation,
        summary: &diff.summary,
        stories: &diff.stories,
    };
    // Plain structs, strings and numbers: serialization cannot fail.
    serde_json::to_string_pretty(&report).expect("a diff report always serializes")
}

/// The Markdown report.
pub fn markdown(diff: &DocumentDiff, labels: Labels<'_>) -> String {
    let mut out = String::from("# Text changes\n\n");
    out.push_str(&format!(
        "- Old version: {} ({})\n",
        escape_inline(labels.old),
        escape_inline(&diff.old_extractor.to_string())
    ));
    out.push_str(&format!(
        "- New version: {} ({})\n",
        escape_inline(labels.new),
        escape_inline(&diff.new_extractor.to_string())
    ));
    out.push_str(if diff.ignore_punctuation {
        "- Changes to punctuation alone are hidden.\n"
    } else {
        "- Changes to punctuation are shown.\n"
    });
    out.push_str("\nInserted text is **bold**; deleted text is ~~struck through~~.\n\n");

    if diff.is_empty() {
        out.push_str("No text changes.\n");
        return out;
    }

    let s = &diff.summary;
    out.push_str("## Summary\n\n");
    out.push_str(&format!(
        "- Stories: {} changed, {} added, {} removed\n",
        s.stories_changed, s.stories_added, s.stories_removed
    ));
    out.push_str(&format!(
        "- Paragraphs: {} inserted, {} deleted, {} changed, {} moved, {} split, {} joined\n",
        s.paragraphs_inserted,
        s.paragraphs_deleted,
        s.paragraphs_modified,
        s.paragraphs_moved,
        s.paragraphs_split,
        s.paragraphs_joined
    ));
    out.push_str(&format!(
        "- Words: {} inserted, {} deleted\n",
        s.words_inserted, s.words_deleted
    ));
    out.push_str(&format!(
        "- Sentences: {} inserted, {} deleted, {} changed\n",
        s.sentences_inserted, s.sentences_deleted, s.sentences_modified
    ));

    for story in &diff.stories {
        out.push('\n');
        out.push_str(&story_heading(story));
        out.push('\n');
        for change in &story.changes {
            let (label, body) = change_lines(story, change);
            out.push_str(&format!("\n_{label}_\n"));
            if let Some(body) = body {
                out.push('\n');
                out.push_str(&body);
                out.push('\n');
            }
        }
    }
    out
}

fn story_heading(story: &StoryDiff) -> String {
    let title = if story.excerpt.is_empty() {
        format!("Story {}", escape_inline(&story.id))
    } else {
        format!("“{}”", escape_inline(&story.excerpt))
    };
    let prefix = match story.status {
        StoryStatus::Changed => "",
        StoryStatus::Added => "New story: ",
        StoryStatus::Removed => "Removed story: ",
    };
    let mut details = format!("story {}", escape_inline(&story.id));
    if let Some(old_id) = &story.old_id {
        details.push_str(&format!(", was {}", escape_inline(old_id)));
    }
    if let Some(page) = &story.first_page {
        details.push_str(&format!(", starts on page {}", escape_inline(page)));
    }
    format!("## {prefix}{title} ({details})")
}

/// The italic label line and the body line of one change.
fn change_lines(story: &StoryDiff, change: &Change) -> (String, Option<String>) {
    // Wording is the usual class, so only punctuation changes say theirs:
    // "Paragraph 3 · punctuation changed".
    let class = match change.class() {
        ChangeClass::Wording => "",
        ChangeClass::Punctuation => "punctuation ",
    };
    match change {
        Change::Inserted {
            place,
            text,
            page,
            moved_from,
            ..
        } => {
            let at = position(*place, page.as_deref(), false);
            match moved_from {
                None => (
                    format!("{at} · {class}inserted"),
                    Some(format!("**{}**", escape_inline(text))),
                ),
                Some(from) => (
                    format!("{at} · moved here from {}", location(story, from)),
                    Some(escape_line_start(escape_inline(text))),
                ),
            }
        }
        Change::Deleted {
            place,
            text,
            page,
            moved_to,
            ..
        } => {
            let at = position(*place, page.as_deref(), true);
            match moved_to {
                None => (
                    format!("{at} · {class}deleted"),
                    Some(format!("~~{}~~", escape_inline(text))),
                ),
                Some(to) => (format!("{at} · moved to {}", location(story, to)), None),
            }
        }
        Change::Modified {
            place, page, segments, ..
        } => (
            format!("{} · {class}changed", position(*place, page.as_deref(), false)),
            Some(markdown_segments(segments)),
        ),
        Change::Split {
            place,
            paragraphs,
            texts,
            page,
            ..
        } => (
            format!(
                "{} · split into {} paragraphs",
                position(*place, page.as_deref(), false),
                paragraphs.len()
            ),
            Some(joined_texts(texts, " **¶** ")),
        ),
        Change::Joined {
            place,
            old_paragraphs,
            texts,
            page,
            ..
        } => (
            format!(
                "{} · joined from {} paragraphs",
                position(*place, page.as_deref(), false),
                old_paragraphs.len()
            ),
            Some(joined_texts(texts, " ~~¶~~ ")),
        ),
    }
}

/// Paragraph texts on one line, with a marker where the breaks were
/// added or removed.
fn joined_texts(texts: &[String], marker: &str) -> String {
    let line = texts.iter().map(|t| escape_inline(t)).collect::<Vec<_>>().join(marker);
    escape_line_start(line)
}

/// "Paragraph 4", "Footnote in paragraph 4" or "Table cell in paragraph
/// 4", and the page when known. Deleted paragraphs are counted in the old
/// version.
fn position(place: Place, page: Option<&str>, old: bool) -> String {
    let version = if old { "old " } else { "" };
    let mut text = match place.kind {
        ParagraphKind::Body if old => format!("Old paragraph {}", place.number),
        ParagraphKind::Body => format!("Paragraph {}", place.number),
        ParagraphKind::Footnote => format!("Footnote in {version}paragraph {}", place.number),
        ParagraphKind::TableCell => format!("Table cell in {version}paragraph {}", place.number),
    };
    if let Some(page) = page {
        text.push_str(&format!(" · page {}", escape_inline(page)));
    }
    text
}

fn location(story: &StoryDiff, at: &Location) -> String {
    let same_story = at.story == story.id || Some(&at.story) == story.old_id.as_ref();
    if same_story {
        format!("paragraph {}", at.place.number)
    } else {
        format!("story {}, paragraph {}", escape_inline(&at.story), at.place.number)
    }
}

// ---------------------------------------------------------------------------
// Modified paragraphs

/// A stretch of the rendered paragraph: unchanged text, or a change.
enum Piece {
    Same(String),
    Change {
        old: String,
        new: String,
        /// The change only adds or removes spaces.
        spacing_only: bool,
    },
}

fn starts_solid(text: &str) -> bool {
    text.chars().next().is_some_and(|c| !c.is_whitespace())
}

fn ends_solid(text: &str) -> bool {
    text.chars().next_back().is_some_and(|c| !c.is_whitespace())
}

/// Renders a modified paragraph on one line.
///
/// CommonMark only treats `**` and `~~` as markers next to the right kind
/// of character: "Tak**,** rzekł" shows the asterisks literally. So every
/// change is widened to whole space-separated words first: "Tak, rzekł"
/// against "Tak rzekł" renders as "~~Tak~~ **Tak,** rzekł".
pub fn markdown_segments(segments: &[Segment]) -> String {
    let mut grouped: Vec<Piece> = Vec::new();
    for segment in segments {
        match segment {
            Segment::Equal(t) => grouped.push(Piece::Same(t.clone())),
            Segment::Delete(t) | Segment::Insert(t) => {
                let is_delete = matches!(segment, Segment::Delete(_));
                if !matches!(grouped.last(), Some(Piece::Change { .. })) {
                    grouped.push(Piece::Change {
                        old: String::new(),
                        new: String::new(),
                        spacing_only: false,
                    });
                }
                if let Some(Piece::Change { old, new, .. }) = grouped.last_mut() {
                    if is_delete {
                        old.push_str(t);
                    } else {
                        new.push_str(t);
                    }
                }
            }
        }
    }
    for piece in &mut grouped {
        if let Piece::Change { old, new, spacing_only } = piece {
            *spacing_only = old.trim().is_empty() && new.trim().is_empty();
        }
    }

    // Widen changes to word boundaries, merging changes that meet.
    let mut pieces: Vec<Piece> = Vec::new();
    for piece in grouped {
        match piece {
            Piece::Same(mut text) => {
                if let Some(Piece::Change { old, new, spacing_only }) = pieces.last_mut() {
                    if starts_solid(&text) && (*spacing_only || ends_solid(old) || ends_solid(new)) {
                        let cut = text.find(char::is_whitespace).unwrap_or(text.len());
                        let head: String = text.drain(..cut).collect();
                        old.push_str(&head);
                        new.push_str(&head);
                    }
                }
                if !text.is_empty() {
                    pieces.push(Piece::Same(text));
                }
            }
            Piece::Change {
                mut old,
                mut new,
                spacing_only,
            } => {
                if let Some(Piece::Same(previous)) = pieces.last_mut() {
                    if ends_solid(previous) && (spacing_only || starts_solid(&old) || starts_solid(&new)) {
                        let cut = previous
                            .char_indices()
                            .rev()
                            .find(|(_, c)| c.is_whitespace())
                            .map_or(0, |(i, c)| i + c.len_utf8());
                        let tail = previous.split_off(cut);
                        old.insert_str(0, &tail);
                        new.insert_str(0, &tail);
                        if previous.is_empty() {
                            pieces.pop();
                        }
                    }
                }
                match pieces.last_mut() {
                    Some(Piece::Change {
                        old: o,
                        new: n,
                        spacing_only: s,
                    }) => {
                        o.push_str(&old);
                        n.push_str(&new);
                        *s = *s && spacing_only;
                    }
                    _ => pieces.push(Piece::Change { old, new, spacing_only }),
                }
            }
        }
    }

    let mut line = String::new();
    for (i, piece) in pieces.iter().enumerate() {
        match piece {
            Piece::Same(text) => {
                let escaped = escape_inline(text);
                line.push_str(&if i == 0 { escape_line_start(escaped) } else { escaped });
            }
            Piece::Change { old, new, .. } => {
                let starts_space = |t: &str| t.starts_with(char::is_whitespace);
                let ends_space = |t: &str| t.ends_with(char::is_whitespace);
                if starts_space(old) || starts_space(new) {
                    line.push(' ');
                }
                let (old_core, new_core) = (old.trim(), new.trim());
                if !old_core.is_empty() {
                    line.push_str(&format!("~~{}~~", escape_inline(old_core)));
                }
                if !old_core.is_empty() && !new_core.is_empty() {
                    line.push(' ');
                }
                if !new_core.is_empty() {
                    line.push_str(&format!("**{}**", escape_inline(new_core)));
                }
                if ends_space(old) || ends_space(new) {
                    line.push(' ');
                }
            }
        }
    }
    // Paragraph text never holds two spaces in a row; only the spaces kept
    // around changes can meet.
    while line.contains("  ") {
        line = line.replace("  ", " ");
    }
    line.trim().to_string()
}

// ---------------------------------------------------------------------------
// Escaping

/// Escapes characters that Markdown (CommonMark with GitHub extensions)
/// could read as markup anywhere in a line.
pub fn escape_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '~' | '[' | ']' | '<' | '|' | '&' | '$') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Escapes what would start a heading, quote, list or rule at the start of
/// a line. Expects text already passed through [`escape_inline`].
fn escape_line_start(line: String) -> String {
    match line.chars().next() {
        Some('#' | '>' | '-' | '+' | '=') => format!("\\{line}"),
        Some(c) if c.is_ascii_digit() => {
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            if line[digits..].starts_with(['.', ')']) {
                format!("{}\\{}", &line[..digits], &line[digits..])
            } else {
                line
            }
        }
        _ => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{DiffOptions, diff_models};
    use crate::model::{Extractor, ExtractorKind, Paragraph, Story, TextModel};

    fn model(paragraphs: &[&str]) -> TextModel {
        TextModel {
            extractor: Extractor::new(ExtractorKind::Idml, ""),
            stories: vec![Story {
                id: "u1".into(),
                first_page: Some("3".into()),
                paragraphs: paragraphs
                    .iter()
                    .enumerate()
                    .map(|(i, t)| Paragraph::body(*t, i))
                    .collect(),
            }],
        }
    }

    fn modified_line(old: &str, new: &str) -> String {
        let d = diff_models(&model(&[old]), &model(&[new]), DiffOptions::default());
        let Change::Modified { segments, .. } = &d.stories[0].changes[0] else {
            panic!("expected a modified paragraph");
        };
        markdown_segments(segments)
    }

    #[test]
    fn inserted_word_is_bold_with_spaces_outside() {
        assert_eq!(
            modified_line("Ala ma kota i psa.", "Ala ma czarnego kota i psa."),
            "Ala ma **czarnego** kota i psa."
        );
    }

    #[test]
    fn replaced_words_render_as_deletion_then_insertion() {
        assert_eq!(
            modified_line("The quick brown fox jumps.", "The slow red fox jumps."),
            "The ~~quick brown~~ **slow red** fox jumps."
        );
    }

    #[test]
    fn punctuation_change_is_widened_to_the_word() {
        assert_eq!(
            modified_line("Tak rzekł stary.", "Tak, rzekł stary."),
            "~~Tak~~ **Tak,** rzekł stary."
        );
        assert_eq!(modified_line("Koniec.", "Koniec!"), "~~Koniec.~~ **Koniec!**");
    }

    #[test]
    fn spacing_change_is_visible() {
        assert_eq!(
            modified_line("Ala ma kota .", "Ala ma kota."),
            "Ala ma ~~kota .~~ **kota.**"
        );
    }

    #[test]
    fn markup_in_text_is_escaped() {
        assert_eq!(
            modified_line("Price *was* $5 [sic]", "Price *is* $5 [sic]"),
            "Price ~~\\*was\\*~~ **\\*is\\*** \\$5 \\[sic\\]"
        );
        assert_eq!(escape_line_start(escape_inline("1984. Rok")), "1984\\. Rok");
        assert_eq!(escape_line_start(escape_inline("# hash")), "\\# hash");
        assert_eq!(escape_line_start(escape_inline("- dash")), "\\- dash");
    }

    #[test]
    fn report_lists_changes_by_story() {
        let old = model(&["Pierwszy akapit.", "Ala ma kota.", "Usunięty akapit tekstu."]);
        let new = model(&["Pierwszy akapit.", "Ala ma psa.", "Nowy akapit."]);
        let d = diff_models(&old, &new, DiffOptions::default());
        let md = markdown(
            &d,
            Labels {
                old: "v1.idml",
                new: "v2.idml",
            },
        );
        assert!(md.contains("- Old version: v1.idml (IDML file)"));
        assert!(md.contains("## “Pierwszy akapit.” (story u1, starts on page 3)"));
        assert!(
            md.contains("_Paragraph 2 · changed_\n\nAla ma ~~kota.~~ **psa.**"),
            "{md}"
        );
        assert!(md.contains("~~Usunięty akapit tekstu.~~"));
        assert!(md.contains("**Nowy akapit.**"));
    }

    #[test]
    fn split_and_join_show_the_break() {
        let old = model(&["Jeden. Dwa.", "Trzy.", "Cztery."]);
        let new = model(&["Jeden.", "Dwa.", "Trzy. Cztery."]);
        let d = diff_models(&old, &new, DiffOptions::default());
        let md = markdown(&d, Labels { old: "a", new: "b" });
        assert!(
            md.contains("_Paragraph 1 · split into 2 paragraphs_\n\nJeden. **¶** Dwa."),
            "{md}"
        );
        assert!(
            md.contains("_Paragraph 3 · joined from 2 paragraphs_\n\nTrzy. ~~¶~~ Cztery."),
            "{md}"
        );
    }

    #[test]
    fn empty_diff_says_so() {
        let m = model(&["Bez zmian."]);
        let d = diff_models(&m, &m, DiffOptions::default());
        assert!(markdown(&d, Labels { old: "a", new: "b" }).ends_with("No text changes.\n"));
    }

    #[test]
    fn json_report_has_format_and_labels() {
        let d = diff_models(&model(&["Jeden."]), &model(&["Dwa."]), DiffOptions::default());
        let value: serde_json::Value = serde_json::from_str(&json(&d, Labels { old: "a", new: "b" })).unwrap();
        assert_eq!(value["format"], JSON_FORMAT);
        assert_eq!(value["old"]["label"], "a");
        assert_eq!(value["new"]["extractor"]["kind"], "idml");
    }

    #[test]
    fn summary_counts_sentences() {
        let old = model(&["Pierwszy akapit.", "Ala ma kota."]);
        let new = model(&["Pierwszy akapit.", "Ala ma psa. Zrobiło się zimno."]);
        let d = diff_models(&old, &new, DiffOptions::default());
        let md = markdown(&d, Labels { old: "a", new: "b" });
        assert!(
            md.contains("- Words: 4 inserted, 1 deleted\n- Sentences: 1 inserted, 0 deleted, 1 changed\n"),
            "{md}"
        );
    }

    #[test]
    fn punctuation_changes_say_so() {
        let old = model(&["Tak rzekł stary.", "Koniec."]);
        let new = model(&["Tak, rzekł stary.", "* * *", "Koniec."]);
        let d = diff_models(&old, &new, DiffOptions::default());
        let md = markdown(&d, Labels { old: "a", new: "b" });
        assert!(
            md.contains("_Paragraph 1 · punctuation changed_\n\n~~Tak~~ **Tak,** rzekł stary.\n"),
            "{md}"
        );
        assert!(
            md.contains("_Paragraph 2 · punctuation inserted_\n\n**\\* \\* \\***\n"),
            "{md}"
        );
    }

    #[test]
    fn json_report_only_adds_fields() {
        let old = model(&["Ala ma kota.", "Drugi akapit tutaj."]);
        let new = model(&["Ala, ma kota.", "Drugi akapit tutaj. Nowe zdanie."]);
        let d = diff_models(&old, &new, DiffOptions::default());
        let value: serde_json::Value = serde_json::from_str(&json(&d, Labels { old: "a", new: "b" })).unwrap();
        for key in [
            "stories_changed",
            "stories_added",
            "stories_removed",
            "paragraphs_inserted",
            "paragraphs_deleted",
            "paragraphs_modified",
            "paragraphs_moved",
            "paragraphs_split",
            "paragraphs_joined",
            "words_inserted",
            "words_deleted",
            "sentences_inserted",
            "sentences_deleted",
            "sentences_modified",
        ] {
            assert!(value["summary"][key].is_u64(), "summary.{key}");
            assert_eq!(value["stories"][0]["summary"][key], value["summary"][key], "{key}");
        }
        let story = &value["stories"][0];
        for key in ["id", "status", "excerpt", "first_page", "changes"] {
            assert!(!story[key].is_null(), "story.{key}");
        }
        let first = &story["changes"][0];
        for key in [
            "kind",
            "old_paragraph",
            "paragraph",
            "place",
            "segments",
            "words_inserted",
            "words_deleted",
        ] {
            assert!(!first[key].is_null(), "change.{key}");
        }
        assert_eq!(first["class"], "punctuation");
        assert_eq!(first["sentences_modified"], 1);
        let second = &story["changes"][1];
        assert_eq!(second["class"], "wording");
        assert_eq!(second["sentences_inserted"], 1);
        assert_eq!(second["sentences_modified"], 0);
    }
}
