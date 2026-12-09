//! Diff quality against annotated changes (spike S4): word-level precision
//! and recall.
//!
//! An annotation lists the words a proofreader would mark as inserted and
//! deleted. The diff's words come from inserted and deleted paragraphs
//! and from the changed runs of modified paragraphs; moved, split and
//! joined paragraphs change no words. Punctuation is not counted: S4
//! checks punctuation edits separately.
//!
//! An annotation can also give the sentences inserted, deleted and
//! modified (DF-7) and the number of punctuation changes (DF-13). These
//! must match exactly.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

use crate::diff::{Change, ChangeClass, DocumentDiff, Segment, Summary};

/// Words inserted and deleted, with how often each occurs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WordChanges {
    pub inserted: BTreeMap<String, usize>,
    pub deleted: BTreeMap<String, usize>,
}

impl WordChanges {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the words of `text` as inserted.
    pub fn insert(&mut self, text: &str) -> &mut Self {
        add_words(&mut self.inserted, text);
        self
    }

    /// Adds the words of `text` as deleted.
    pub fn delete(&mut self, text: &str) -> &mut Self {
        add_words(&mut self.deleted, text);
        self
    }

    /// The words a diff reports as inserted and deleted.
    pub fn from_diff(diff: &DocumentDiff) -> Self {
        let mut words = Self::new();
        for change in diff.stories.iter().flat_map(|s| &s.changes) {
            match change {
                Change::Inserted {
                    text, moved_from: None, ..
                } => {
                    words.insert(text);
                }
                Change::Deleted {
                    text, moved_to: None, ..
                } => {
                    words.delete(text);
                }
                Change::Modified { segments, .. } => {
                    for segment in segments {
                        match segment {
                            Segment::Insert(text) => words.insert(text),
                            Segment::Delete(text) => words.delete(text),
                            Segment::Equal(_) => &mut words,
                        };
                    }
                }
                _ => {}
            }
        }
        words
    }

    pub fn total(&self) -> usize {
        self.inserted.values().sum::<usize>() + self.deleted.values().sum::<usize>()
    }
}

fn add_words(counts: &mut BTreeMap<String, usize>, text: &str) {
    for word in text.unicode_words() {
        *counts.entry(word.to_string()).or_insert(0) += 1;
    }
}

/// Annotated changes, as written in an `expected.json` file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Annotation {
    /// Inserted text; only its words count.
    pub inserted: Vec<String>,
    /// Deleted text; only its words count.
    pub deleted: Vec<String>,
    pub moved: usize,
    pub split: usize,
    pub joined: usize,
    /// Sentences inserted, deleted and modified, when annotated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sentences: Option<SentenceCounts>,
    /// How many changes are punctuation changes, when annotated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub punctuation_changes: Option<usize>,
    /// Free text for people: what the edit was.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// Sentences inserted, deleted and modified (DF-7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SentenceCounts {
    pub inserted: usize,
    pub deleted: usize,
    pub modified: usize,
}

impl SentenceCounts {
    pub fn new(inserted: usize, deleted: usize, modified: usize) -> Self {
        Self {
            inserted,
            deleted,
            modified,
        }
    }
}

impl From<&Summary> for SentenceCounts {
    fn from(summary: &Summary) -> Self {
        Self::new(
            summary.sentences_inserted,
            summary.sentences_deleted,
            summary.sentences_modified,
        )
    }
}

/// How many of a diff's changes are punctuation changes (DF-13).
pub fn punctuation_changes(diff: &DocumentDiff) -> usize {
    diff.stories
        .iter()
        .flat_map(|s| &s.changes)
        .filter(|c| c.class() == ChangeClass::Punctuation)
        .count()
}

impl Annotation {
    pub fn words(&self) -> WordChanges {
        let mut words = WordChanges::new();
        for text in &self.inserted {
            words.insert(text);
        }
        for text in &self.deleted {
            words.delete(text);
        }
        words
    }
}

/// Matched, reported and expected word changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Score {
    pub expected: usize,
    pub reported: usize,
    pub matched: usize,
}

impl Score {
    /// Share of reported word changes that were expected; 1 when none
    /// were reported.
    pub fn precision(&self) -> f64 {
        ratio(self.matched, self.reported)
    }

    /// Share of expected word changes that were reported; 1 when none
    /// were expected.
    pub fn recall(&self) -> f64 {
        ratio(self.matched, self.expected)
    }
}

impl std::ops::Add for Score {
    type Output = Score;

    fn add(self, other: Score) -> Score {
        Score {
            expected: self.expected + other.expected,
            reported: self.reported + other.reported,
            matched: self.matched + other.matched,
        }
    }
}

fn ratio(part: usize, whole: usize) -> f64 {
    if whole == 0 { 1.0 } else { part as f64 / whole as f64 }
}

/// Scores reported word changes against expected ones.
pub fn score(reported: &WordChanges, expected: &WordChanges) -> Score {
    let matched = |a: &BTreeMap<String, usize>, b: &BTreeMap<String, usize>| -> usize {
        a.iter()
            .map(|(word, &n)| n.min(b.get(word).copied().unwrap_or(0)))
            .sum()
    };
    Score {
        expected: expected.total(),
        reported: reported.total(),
        matched: matched(&reported.inserted, &expected.inserted) + matched(&reported.deleted, &expected.deleted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_matching_words_by_side() {
        let mut expected = WordChanges::new();
        expected.insert("czarnego").delete("stary");
        let mut reported = WordChanges::new();
        reported.insert("czarnego kota").delete("stary");
        let s = score(&reported, &expected);
        assert_eq!((s.expected, s.reported, s.matched), (2, 3, 2));
        assert!((s.precision() - 2.0 / 3.0).abs() < 1e-9);
        assert_eq!(s.recall(), 1.0);
    }

    #[test]
    fn nothing_expected_and_nothing_reported_is_perfect() {
        let s = score(&WordChanges::new(), &WordChanges::new());
        assert_eq!((s.precision(), s.recall()), (1.0, 1.0));
    }

    #[test]
    fn annotation_reads_from_json() {
        let a: Annotation =
            serde_json::from_str(r#"{"inserted": ["kręta"], "deleted": ["niemal"], "moved": 1, "note": "x"}"#).unwrap();
        assert_eq!(a.words().total(), 2);
        assert_eq!(a.moved, 1);
        assert_eq!((a.sentences, a.punctuation_changes), (None, None));
        assert!(serde_json::from_str::<Annotation>(r#"{"inserts": []}"#).is_err());
    }

    #[test]
    fn annotation_can_give_sentences_and_punctuation_changes() {
        let a: Annotation =
            serde_json::from_str(r#"{"sentences": {"inserted": 1, "modified": 2}, "punctuation_changes": 0}"#).unwrap();
        assert_eq!(a.sentences, Some(SentenceCounts::new(1, 0, 2)));
        assert_eq!(a.punctuation_changes, Some(0));
        let written = serde_json::to_string(&Annotation::default()).unwrap();
        assert!(!written.contains("sentences") && !written.contains("punctuation_changes"));
    }
}
