//! Spike S4: does the diff match what a proofreader sees?
//!
//! Scores the diff against annotated pairs: word-level precision and
//! recall, plus moved, split and joined paragraphs, and, where annotated,
//! sentence counts and punctuation changes. Pairs come from a folder (one
//! sub-folder per pair: `old.idml` or `old.indd`, `new.*` and
//! `expected.json`) or from the built-in synthetic scenarios, which edit a
//! generated chapter the way an editor would.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bookworm_core::quality::{Annotation, Score, SentenceCounts, WordChanges, punctuation_changes, score};
use bookworm_core::report::{self, Labels, escape_inline};
use bookworm_core::{DiffOptions, DocumentDiff, diff_models};
use bookworm_idml::synthetic::{IdmlBuilder, escape};
use serde::Serialize;

use crate::load;

/// Lowest precision and recall S4 accepts (PRD §16).
pub const TARGET: f64 = 0.98;

/// An annotated pair of versions.
pub struct Pair {
    pub name: String,
    pub old: Vec<u8>,
    pub new: Vec<u8>,
    pub expected: Annotation,
    /// The edit changes punctuation only: the diff must show it, and hide
    /// it when punctuation is ignored.
    pub punctuation_only: bool,
}

#[derive(Debug, Serialize)]
pub struct PairResult {
    pub name: String,
    pub note: String,
    pub score: Score,
    pub precision: f64,
    pub recall: f64,
    /// Moved, split and joined paragraphs as annotated.
    pub structure_ok: bool,
    /// Sentences inserted, deleted and modified, as reported.
    pub sentences: SentenceCounts,
    /// Changes classed as punctuation, as reported.
    pub punctuation_changes: usize,
    /// Sentence counts as annotated, when they are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sentences_ok: Option<bool>,
    /// Punctuation changes as annotated, when they are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classes_ok: Option<bool>,
    /// For punctuation-only pairs: shown by default, hidden on request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub punctuation_ok: Option<bool>,
    /// Nothing expected and nothing reported (reflow alone).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unchanged_ok: Option<bool>,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn evaluate(pair: &Pair) -> (PairResult, Option<DocumentDiff>) {
    let mut result = PairResult {
        name: pair.name.clone(),
        note: pair.expected.note.clone(),
        score: Score::default(),
        precision: 0.0,
        recall: 0.0,
        structure_ok: false,
        sentences: SentenceCounts::default(),
        punctuation_changes: 0,
        sentences_ok: None,
        classes_ok: None,
        punctuation_ok: None,
        unchanged_ok: None,
        passed: false,
        error: None,
    };
    let texts =
        load::text_from_bytes(&pair.old, "old").and_then(|old| Ok((old, load::text_from_bytes(&pair.new, "new")?)));
    let (old, new) = match texts {
        Ok(texts) => texts,
        Err(e) => {
            result.error = Some(format!("{e:#}"));
            return (result, None);
        }
    };
    let diff = diff_models(&old.model, &new.model, DiffOptions::default());
    let expected = pair.expected.words();
    result.score = score(&WordChanges::from_diff(&diff), &expected);
    result.precision = result.score.precision();
    result.recall = result.score.recall();
    let s = &diff.summary;
    result.structure_ok = s.paragraphs_moved == pair.expected.moved
        && s.paragraphs_split == pair.expected.split
        && s.paragraphs_joined == pair.expected.joined;
    result.sentences = SentenceCounts::from(s);
    result.punctuation_changes = punctuation_changes(&diff);
    result.sentences_ok = pair.expected.sentences.map(|expected| expected == result.sentences);
    result.classes_ok = pair
        .expected
        .punctuation_changes
        .map(|expected| expected == result.punctuation_changes);
    if pair.punctuation_only {
        let ignoring = diff_models(
            &old.model,
            &new.model,
            DiffOptions {
                ignore_punctuation: true,
            },
        );
        result.punctuation_ok = Some(!diff.is_empty() && ignoring.is_empty());
    }
    let nothing_expected = expected.total() == 0
        && pair.expected.moved + pair.expected.split + pair.expected.joined == 0
        && !pair.punctuation_only;
    if nothing_expected {
        result.unchanged_ok = Some(diff.is_empty());
    }
    result.passed = result.precision >= TARGET
        && result.recall >= TARGET
        && result.structure_ok
        && result.sentences_ok != Some(false)
        && result.classes_ok != Some(false)
        && result.punctuation_ok != Some(false)
        && result.unchanged_ok != Some(false);
    (result, Some(diff))
}

/// Pairs from a folder: each sub-folder holds `old.*`, `new.*` (.idml,
/// .indd or .indt) and `expected.json`.
pub fn pairs_from_folder(folder: &Path) -> Result<Vec<Pair>> {
    let mut folders: Vec<PathBuf> = fs::read_dir(folder)
        .with_context(|| format!("cannot list {}", folder.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    folders.sort();
    let mut pairs = Vec::new();
    for dir in folders {
        let (Some(old), Some(new)) = (find_version(&dir, "old"), find_version(&dir, "new")) else {
            continue;
        };
        let expected_path = dir.join("expected.json");
        let expected: Annotation = serde_json::from_str(
            &fs::read_to_string(&expected_path).with_context(|| format!("cannot read {}", expected_path.display()))?,
        )
        .with_context(|| format!("bad annotation in {}", expected_path.display()))?;
        pairs.push(Pair {
            name: load::file_name(&dir),
            old: fs::read(&old)?,
            new: fs::read(&new)?,
            punctuation_only: false,
            expected,
        });
    }
    if pairs.is_empty() {
        bail!(
            "no pairs under {}: expected sub-folders with old.*, new.* and expected.json",
            folder.display()
        );
    }
    Ok(pairs)
}

fn find_version(dir: &Path, stem: &str) -> Option<PathBuf> {
    ["idml", "indd", "indt"]
        .iter()
        .map(|ext| dir.join(format!("{stem}.{ext}")))
        .find(|p| p.is_file())
}

/// Writes each pair as a folder in the format [`pairs_from_folder`] reads,
/// with the Markdown report of its diff.
pub fn write_pairs(pairs: &[Pair], target: &Path) -> Result<()> {
    for pair in pairs {
        let dir = target.join(&pair.name);
        fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
        fs::write(dir.join("old.idml"), &pair.old)?;
        fs::write(dir.join("new.idml"), &pair.new)?;
        fs::write(
            dir.join("expected.json"),
            serde_json::to_string_pretty(&pair.expected)? + "\n",
        )?;
        if let (_, Some(diff)) = evaluate(pair) {
            let labels = Labels {
                old: "old.idml",
                new: "new.idml",
            };
            fs::write(dir.join("report.md"), report::markdown(&diff, labels))?;
        }
    }
    Ok(())
}

pub fn markdown(results: &[PairResult]) -> String {
    let mut out = String::from("# Diff quality check (spike S4)\n\n");
    let total = results.iter().fold(Score::default(), |acc, r| acc + r.score);
    let passed = results.iter().filter(|r| r.passed).count();
    out.push_str(&format!(
        "{passed} of {} pairs pass. All pairs: precision {:.1}%, recall {:.1}% ({} word changes expected, {} reported, {} matched). Target: {:.0}% each.\n\n",
        results.len(),
        total.precision() * 100.0,
        total.recall() * 100.0,
        total.expected,
        total.reported,
        total.matched,
        TARGET * 100.0
    ));
    out.push_str(concat!(
        "| Pair | Edit | Expected | Reported | Precision | Recall ",
        "| Moves, splits, joins | Sentences, classes | Other check | Result |\n",
    ));
    out.push_str("|---|---|---:|---:|---:|---:|---|---|---|---|\n");
    for r in results {
        let other = match (r.punctuation_ok, r.unchanged_ok, &r.error) {
            (_, _, Some(error)) => format!("error: {}", escape_inline(error)),
            (Some(ok), _, _) => format!("punctuation shown, then hidden: {}", yes_no(ok)),
            (_, Some(ok), _) => format!("no changes reported: {}", yes_no(ok)),
            _ => String::new(),
        };
        let counts = match (r.sentences_ok, r.classes_ok) {
            (None, None) => String::new(),
            (Some(false), _) | (_, Some(false)) => format!(
                "differs: sentences {} inserted, {} deleted, {} changed; {} punctuation changes",
                r.sentences.inserted, r.sentences.deleted, r.sentences.modified, r.punctuation_changes
            ),
            _ => "as annotated".to_string(),
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} | {:.1}% | {:.1}% | {} | {} | {} | {} |\n",
            escape_inline(&r.name),
            escape_inline(&r.note),
            r.score.expected,
            r.score.reported,
            r.precision * 100.0,
            r.recall * 100.0,
            if r.structure_ok { "as annotated" } else { "differs" },
            counts,
            other,
            if r.passed { "pass" } else { "**fail**" }
        ));
    }
    out
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

// ---------------------------------------------------------------------------
// Synthetic scenarios

/// A generated chapter: a Polish body story threaded over two pages, with
/// a footnote, an English sidebar, a caption and a running head on the
/// master page.
#[derive(Clone)]
struct Chapter {
    body_id: String,
    body: Vec<String>,
    footnote: String,
    /// The body paragraph holding the footnote.
    footnote_in: usize,
    sidebar: Option<Vec<String>>,
    caption: Option<String>,
    running_head: String,
    /// Layout-only differences: other frames, soft hyphens, no-break
    /// spaces, split style ranges, a trailing empty paragraph.
    reflow: bool,
    /// A tracked change: in body paragraph `.0`, text `.1` marked deleted
    /// and text `.2` marked inserted.
    tracked: Option<(usize, String, String)>,
}

impl Chapter {
    fn base() -> Self {
        let body = [
            "Rozdział pierwszy",
            "Pociąg przyjechał na stację w Zakopanem tuż po zmroku, a peron był niemal pusty.",
            "Anna zeszła po schodkach, poprawiła plecak i rozejrzała się za kimś znajomym.",
            "Nikt na nią nie czekał. Wiatr niósł zapach żywicy i dymu z pobliskich domów.",
            "Postanowiła iść pieszo, choć droga do schroniska była długa i stroma.",
            "Pod lasem minęła starą kapliczkę, przy której ktoś zostawił zapaloną świeczkę.",
        ];
        Chapter {
            body_id: "u_body".to_string(),
            body: body.iter().map(|p| p.to_string()).collect(),
            footnote: "Schronisko istnieje do dziś, choć pod inną nazwą.".to_string(),
            footnote_in: 3,
            sidebar: Some(vec![
                "About this edition".to_string(),
                "This chapter was first printed in a regional magazine and revised for the book.".to_string(),
            ]),
            caption: Some("Fig. 1. The railway station at dusk, around 1930.".to_string()),
            running_head: "Przyjazd".to_string(),
            reflow: false,
            tracked: None,
        }
    }

    fn edit(&mut self, paragraph: usize, from: &str, to: &str) {
        let text = &mut self.body[paragraph];
        assert!(text.contains(from), "scenario text not found: {from}");
        *text = text.replacen(from, to, 1);
    }

    fn build(&self) -> Vec<u8> {
        let mut b = IdmlBuilder::new();
        let first = b.page("1");
        let second = b.page("2");
        b.story_xml(&self.body_id, &self.body_xml());
        if self.reflow {
            b.frame(&self.body_id, first, 80.0, 40.0)
                .frame(&self.body_id, first, 420.0, 40.0)
                .frame(&self.body_id, second, 60.0, 40.0);
        } else {
            b.frame(&self.body_id, first, 100.0, 50.0)
                .frame(&self.body_id, second, 50.0, 50.0);
        }
        if let Some(sidebar) = &self.sidebar {
            let paragraphs: Vec<&str> = sidebar.iter().map(String::as_str).collect();
            let left = if self.reflow { 330.0 } else { 350.0 };
            b.story("u_side", &paragraphs).frame("u_side", first, 100.0, left);
        }
        if let Some(caption) = &self.caption {
            b.story("u_cap", &[caption]).frame("u_cap", second, 600.0, 50.0);
        }
        b.story("u_head", &[&self.running_head]).master_frame("u_head");
        b.build()
    }

    fn body_xml(&self) -> String {
        let mut xml = String::from("<ParagraphStyleRange><CharacterStyleRange>\n");
        for (i, paragraph) in self.body.iter().enumerate() {
            if i > 0 {
                xml.push_str("<Br/>\n");
            }
            match &self.tracked {
                Some((index, deleted, inserted)) if *index == i => {
                    let (before, after) = paragraph
                        .split_once(deleted.as_str())
                        .expect("tracked text in paragraph");
                    xml.push_str(&format!(
                        "<Content>{}</Content><Change ChangeType=\"DeletedText\"><Content>{}</Content></Change>\
                         <Change ChangeType=\"InsertedText\"><Content>{}</Content></Change><Content>{}</Content>\n",
                        escape(before),
                        escape(deleted),
                        escape(inserted),
                        escape(after)
                    ));
                }
                _ if self.reflow => xml.push_str(&reflowed(paragraph)),
                _ => xml.push_str(&format!("<Content>{}</Content>\n", escape(paragraph))),
            }
            if i == self.footnote_in {
                xml.push_str(&format!(
                    "<Footnote><ParagraphStyleRange><CharacterStyleRange><Content><?ACE 4?></Content>\
                     <Content> {}</Content></CharacterStyleRange></ParagraphStyleRange></Footnote>\n",
                    escape(&self.footnote)
                ));
            }
        }
        if self.reflow {
            xml.push_str("<Br/>\n");
        }
        xml.push_str("</CharacterStyleRange></ParagraphStyleRange>\n");
        xml
    }
}

/// The same text as InDesign might store it after layout work: soft
/// hyphens in long words, a no-break space after one-letter words, and the
/// paragraph split across two character style ranges.
fn reflowed(paragraph: &str) -> String {
    let words: Vec<String> = paragraph
        .split(' ')
        .map(|word| {
            let chars: Vec<char> = word.chars().collect();
            if chars.len() >= 8 {
                let (head, tail) = chars.split_at(4);
                format!(
                    "{}\u{AD}{}",
                    head.iter().collect::<String>(),
                    tail.iter().collect::<String>()
                )
            } else {
                word.to_string()
            }
        })
        .collect();
    let mut text = String::new();
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            let one_letter = words[i - 1].chars().count() == 1;
            text.push(if one_letter { '\u{A0}' } else { ' ' });
        }
        text.push_str(word);
    }
    let middle = text.char_indices().nth(text.chars().count() / 2).map_or(0, |(i, _)| i);
    let (first, second) = text.split_at(middle);
    format!(
        "<Content>{}</Content></CharacterStyleRange><CharacterStyleRange FontStyle=\"Italic\"><Content>{}</Content>\n",
        escape(first),
        escape(second)
    )
}

/// The words a proofreader marks, and the sentences inserted, deleted and
/// modified. All synthetic edits but one change words, so no change is
/// expected to be punctuation alone.
fn annotation(note: &str, inserted: &[&str], deleted: &[&str], sentences: [usize; 3]) -> Annotation {
    let [sentences_inserted, sentences_deleted, sentences_modified] = sentences;
    Annotation {
        inserted: inserted.iter().map(|s| s.to_string()).collect(),
        deleted: deleted.iter().map(|s| s.to_string()).collect(),
        sentences: Some(SentenceCounts::new(
            sentences_inserted,
            sentences_deleted,
            sentences_modified,
        )),
        punctuation_changes: Some(0),
        note: note.to_string(),
        ..Annotation::default()
    }
}

fn pair(name: &str, old: &Chapter, new: &Chapter, expected: Annotation) -> Pair {
    Pair {
        name: name.to_string(),
        old: old.build(),
        new: new.build(),
        expected,
        punctuation_only: false,
    }
}

/// The built-in scenarios.
pub fn synthetic_pairs() -> Vec<Pair> {
    let base = Chapter::base();
    let mut pairs = Vec::new();

    let mut old = base.clone();
    old.edit(1, "stację", "stacje");
    pairs.push(pair(
        "01-typo",
        &old,
        &base,
        annotation("misspelt word corrected", &["stację"], &["stacje"], [0, 0, 1]),
    ));

    let mut new = base.clone();
    new.edit(4, "długa i", "długa, kręta i");
    pairs.push(pair(
        "02-word-inserted",
        &base,
        &new,
        annotation("word inserted", &["kręta"], &[], [0, 0, 1]),
    ));

    let mut new = base.clone();
    new.edit(1, "niemal ", "");
    pairs.push(pair(
        "03-word-deleted",
        &base,
        &new,
        annotation("word deleted", &[], &["niemal"], [0, 0, 1]),
    ));

    let mut new = base.clone();
    new.edit(3, "domów.", "domów. Zrobiło się zimno.");
    pairs.push(pair(
        "04-sentence-added",
        &base,
        &new,
        annotation("sentence added", &["Zrobiło się zimno"], &[], [1, 0, 0]),
    ));

    let mut new = base.clone();
    new.body[2] = "Anna zeszła po schodkach i rozejrzała się, szukając znajomej twarzy.".to_string();
    pairs.push(pair(
        "05-sentence-rewritten",
        &base,
        &new,
        annotation(
            "half a sentence rewritten",
            &["szukając znajomej twarzy"],
            &["poprawiła plecak", "za kimś znajomym"],
            [0, 0, 1],
        ),
    ));

    let mut new = base.clone();
    new.body.swap(4, 5);
    let mut expected = annotation("paragraph moved", &[], &[], [0, 0, 0]);
    expected.moved = 1;
    pairs.push(pair("06-paragraph-moved", &base, &new, expected));

    let mut new = base.clone();
    new.body[3] = "Nikt na nią nie czekał.".to_string();
    new.body
        .insert(4, "Wiatr niósł zapach żywicy i dymu z pobliskich domów.".to_string());
    new.footnote_in = 4;
    let mut expected = annotation("paragraph split in two", &[], &[], [0, 0, 0]);
    expected.split = 1;
    pairs.push(pair("07-paragraph-split", &base, &new, expected));

    let mut new = base.clone();
    let last = new.body.pop().expect("body paragraphs");
    new.body[4] = format!("{} {last}", new.body[4]);
    let mut expected = annotation("two paragraphs joined", &[], &[], [0, 0, 0]);
    expected.joined = 1;
    pairs.push(pair("08-paragraphs-joined", &base, &new, expected));

    let mut new = base.clone();
    new.footnote = new.footnote.replace("istnieje", "działa");
    pairs.push(pair(
        "09-footnote-edited",
        &base,
        &new,
        annotation("word changed in a footnote", &["działa"], &["istnieje"], [0, 0, 1]),
    ));

    let mut old = base.clone();
    old.sidebar = None;
    pairs.push(pair(
        "10-sidebar-added",
        &old,
        &base,
        annotation(
            "English sidebar added",
            &[
                "About this edition",
                "This chapter was first printed in a regional magazine and revised for the book.",
            ],
            &[],
            [2, 0, 0],
        ),
    ));

    let mut new = base.clone();
    new.caption = None;
    pairs.push(pair(
        "11-caption-removed",
        &base,
        &new,
        annotation(
            "caption removed",
            &[],
            &["Fig. 1. The railway station at dusk, around 1930."],
            // The figure label "Fig. 1." counts as a sentence of its own.
            [0, 2, 0],
        ),
    ));

    let mut new = base.clone();
    new.sidebar = Some(vec![
        "About this edition".to_string(),
        "This chapter first appeared in a regional magazine and was revised for this book.".to_string(),
    ]);
    pairs.push(pair(
        "12-english-revision",
        &base,
        &new,
        annotation(
            "English sentence revised",
            &["appeared", "was", "this"],
            &["was", "printed", "the"],
            [0, 0, 1],
        ),
    ));

    let mut new = base.clone();
    new.edit(1, "zmroku, a", "zmroku; a");
    new.edit(4, "pieszo, choć", "pieszo — choć");
    let mut punctuation = pair(
        "13-punctuation-only",
        &base,
        &new,
        annotation("comma to semicolon, comma to dash", &[], &[], [0, 0, 2]),
    );
    punctuation.punctuation_only = true;
    punctuation.expected.punctuation_changes = Some(2);
    pairs.push(punctuation);

    let mut new = base.clone();
    new.tracked = Some((4, "stroma".to_string(), "kamienista".to_string()));
    pairs.push(pair(
        "14-tracked-change",
        &base,
        &new,
        annotation(
            "word replaced with Track Changes on",
            &["kamienista"],
            &["stroma"],
            [0, 0, 1],
        ),
    ));

    let mut new = base.clone();
    new.body_id = "u_body_copy".to_string();
    new.edit(1, "tuż po zmroku", "późnym wieczorem");
    pairs.push(pair(
        "15-story-recreated",
        &base,
        &new,
        annotation(
            "text moved to a new frame (new story ID) and edited",
            &["późnym wieczorem"],
            &["tuż po zmroku"],
            [0, 0, 1],
        ),
    ));

    let mut new = base.clone();
    new.reflow = true;
    new.running_head = "Przyjazd do Zakopanego".to_string();
    pairs.push(pair(
        "16-reflow-only",
        &base,
        &new,
        annotation(
            "layout only: frames, threads, soft hyphens, no-break spaces, style ranges, master page",
            &[],
            &[],
            [0, 0, 0],
        ),
    ));

    let mut old = base.clone();
    old.edit(1, "stację", "stacje");
    let mut new = base.clone();
    new.edit(1, "niemal ", "");
    new.edit(4, "długa i", "długa, kręta i");
    new.edit(3, "domów.", "domów. Zrobiło się zimno.");
    new.footnote = new.footnote.replace("istnieje", "działa");
    new.sidebar = Some(vec![
        "About this edition".to_string(),
        "This chapter first appeared in a regional magazine and was revised for this book.".to_string(),
    ]);
    pairs.push(pair(
        "17-many-edits",
        &old,
        &new,
        annotation(
            "edits 01, 02, 03, 04, 09 and 12 together",
            &[
                "stację",
                "kręta",
                "Zrobiło się zimno",
                "działa",
                "appeared",
                "was",
                "this",
            ],
            &["stacje", "niemal", "istnieje", "was", "printed", "the"],
            [1, 0, 4],
        ),
    ));

    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookworm_core::{Extractor, ExtractorKind, TextModel};
    use bookworm_idml::read_idml;

    fn text_of(bytes: &[u8]) -> TextModel {
        read_idml(bytes, Extractor::new(ExtractorKind::Idml, "")).expect("readable IDML")
    }

    #[test]
    fn footnote_changes_name_their_paragraph() {
        let pairs = synthetic_pairs();
        let footnote = pairs
            .iter()
            .find(|p| p.name == "09-footnote-edited")
            .expect("scenario 09");
        let (_, diff) = evaluate(footnote);
        let md = report::markdown(&diff.expect("a diff"), Labels { old: "a", new: "b" });
        assert!(md.contains("_Footnote in paragraph 4 · changed_"), "{md}");
    }

    #[test]
    fn synthetic_chapter_reads_in_order() {
        let model = text_of(&Chapter::base().build());
        let ids: Vec<&str> = model.stories.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["u_body", "u_side", "u_cap"]);
        assert_eq!(model.stories[0].paragraphs.len(), 7, "six paragraphs and a footnote");
    }

    #[test]
    fn reflow_alone_keeps_the_text() {
        let mut reflowed = Chapter::base();
        reflowed.reflow = true;
        assert_eq!(
            text_of(&Chapter::base().build()).canonical_text(),
            text_of(&reflowed.build()).canonical_text()
        );
    }

    #[test]
    fn every_synthetic_scenario_meets_the_target() {
        let results: Vec<PairResult> = synthetic_pairs().iter().map(|p| evaluate(p).0).collect();
        let table = markdown(&results);
        println!("{table}");
        for r in &results {
            assert!(r.passed, "{} failed:\n{table}", r.name);
        }
    }
}
