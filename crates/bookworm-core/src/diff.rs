//! The text diff between two text models (PRD §8.8, §12.4).
//!
//! 1. Stories are matched by InDesign ID, then by word similarity for
//!    stories whose ID changed.
//! 2. Paragraphs are compared with a patience diff.
//! 3. A replaced block is aligned by paragraph similarity: similar pairs are
//!    *modified* paragraphs, the rest are deletions and insertions.
//! 4. Modified paragraphs get a word-level Myers diff on UAX #29 tokens.
//!    Short unchanged stretches between two changes are folded into one
//!    change, so a rewritten phrase reads as one deletion and one insertion.
//!    The same diff over whole sentences counts the sentences inserted,
//!    deleted and modified.
//! 5. A deleted paragraph whose exact text was inserted elsewhere is a move.
//! 6. Each change is classed as wording or punctuation, and each story and
//!    the whole diff get counts of paragraphs, words and sentences.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use serde::Serialize;
use similar::{Algorithm, DiffOp, capture_diff_slices};

use crate::model::{Extractor, Paragraph, ParagraphKind, Story, TextModel};
use crate::normalize::{is_punctuation, is_word, sentence_count, sentences, tokens, without_punctuation, word_count};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffOptions {
    /// Ignore changes that only add, remove or change punctuation (RP-4).
    /// Unchanged text is then shown as it is in the new version.
    pub ignore_punctuation: bool,
}

/// Lowest similarity at which two paragraphs count as one modified
/// paragraph instead of a deletion and an insertion.
const MODIFIED_THRESHOLD: f64 = 0.4;
/// Lowest similarity at which stories with different IDs are matched.
const STORY_MATCH_THRESHOLD: f64 = 0.5;
/// Moves are detected only for paragraphs of at least this many words.
const MOVE_MIN_WORDS: usize = 3;
/// Most neighbouring paragraphs looked at on each side when checking
/// whether a paragraph was split or joined.
const MAX_REBREAK: usize = 10;
/// Largest replaced block, in old × new paragraphs, aligned by similarity.
/// Bigger blocks are reported as deletions followed by insertions.
const MAX_ALIGN_CELLS: usize = 250_000;
/// Largest number of story pairs compared when matching by similarity.
const MAX_STORY_PAIRS: usize = 40_000;
/// Length of a story's excerpt, in characters.
const EXCERPT_CHARS: usize = 60;

#[derive(Debug, Clone, Serialize)]
pub struct DocumentDiff {
    pub old_extractor: Extractor,
    pub new_extractor: Extractor,
    pub ignore_punctuation: bool,
    pub summary: Summary,
    /// Changed and added stories in the new reading order, then removed
    /// stories in the old reading order. Unchanged stories are left out.
    pub stories: Vec<StoryDiff>,
}

impl DocumentDiff {
    pub fn is_empty(&self) -> bool {
        self.stories.is_empty()
    }
}

/// Counts of a diff's changes (DF-7), for the whole diff or one story.
///
/// Moved, split and joined paragraphs keep their text, so they count no
/// words and no sentences. Inserted and deleted paragraphs count all of
/// theirs. Modified paragraphs count the words and sentences their own
/// diff finds: see [`Change::Modified`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub stories_changed: usize,
    pub stories_added: usize,
    pub stories_removed: usize,
    pub paragraphs_inserted: usize,
    pub paragraphs_deleted: usize,
    pub paragraphs_modified: usize,
    pub paragraphs_moved: usize,
    pub paragraphs_split: usize,
    pub paragraphs_joined: usize,
    pub words_inserted: usize,
    pub words_deleted: usize,
    pub sentences_inserted: usize,
    pub sentences_deleted: usize,
    pub sentences_modified: usize,
}

impl std::ops::Add for Summary {
    type Output = Summary;

    fn add(self, other: Summary) -> Summary {
        Summary {
            stories_changed: self.stories_changed + other.stories_changed,
            stories_added: self.stories_added + other.stories_added,
            stories_removed: self.stories_removed + other.stories_removed,
            paragraphs_inserted: self.paragraphs_inserted + other.paragraphs_inserted,
            paragraphs_deleted: self.paragraphs_deleted + other.paragraphs_deleted,
            paragraphs_modified: self.paragraphs_modified + other.paragraphs_modified,
            paragraphs_moved: self.paragraphs_moved + other.paragraphs_moved,
            paragraphs_split: self.paragraphs_split + other.paragraphs_split,
            paragraphs_joined: self.paragraphs_joined + other.paragraphs_joined,
            words_inserted: self.words_inserted + other.words_inserted,
            words_deleted: self.words_deleted + other.words_deleted,
            sentences_inserted: self.sentences_inserted + other.sentences_inserted,
            sentences_deleted: self.sentences_deleted + other.sentences_deleted,
            sentences_modified: self.sentences_modified + other.sentences_modified,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoryStatus {
    Changed,
    Added,
    Removed,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoryDiff {
    /// The story's ID: the new one, or the old one for a removed story.
    pub id: String,
    /// The old ID, when the story was matched by similarity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_id: Option<String>,
    pub status: StoryStatus,
    /// The first words of the story, to tell stories apart in reports.
    pub excerpt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_page: Option<String>,
    /// This story's counts. Its `stories_*` counts hold its own status.
    /// The diff's summary is the sum of its stories' summaries.
    pub summary: Summary,
    pub changes: Vec<Change>,
}

/// Where a paragraph sits as a reader counts: body paragraphs are
/// numbered from 1; a footnote or table cell takes the number of the body
/// paragraph it is anchored in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Place {
    pub kind: ParagraphKind,
    pub number: usize,
}

/// The place of each paragraph of a story.
fn places(paragraphs: &[Paragraph]) -> Vec<Place> {
    let mut number = 0;
    paragraphs
        .iter()
        .map(|p| {
            if p.kind == ParagraphKind::Body {
                number += 1;
            }
            Place {
                kind: p.kind,
                number: number.max(1),
            }
        })
        .collect()
}

/// A paragraph position: story ID and paragraph index (from 0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Location {
    pub story: String,
    pub paragraph: usize,
    pub place: Place,
}

/// What a change is about (DF-13).
///
/// DF-13 also names a whitespace class, which cannot occur yet: canonical
/// text makes every run of whitespace one space (plan decision 3), so a
/// change in the kind or amount of spacing never reaches the diff. A space
/// added or removed next to a punctuation mark ("kota ." to "kota.") still
/// does; it changes no word, so it counts as punctuation. Add the class
/// when canonical text keeps spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeClass {
    /// Words inserted, deleted or replaced, and paragraphs moved, split or
    /// joined: everything that is not punctuation alone.
    Wording,
    /// Punctuation marks or symbols, and the spaces next to them, with no
    /// word inserted or deleted. [`DiffOptions::ignore_punctuation`] hides
    /// these changes.
    Punctuation,
}

impl ChangeClass {
    /// The class of a paragraph inserted, deleted, split or joined whole:
    /// punctuation when its texts hold no word at all, such as "* * *".
    fn of_texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Self {
        if texts.into_iter().all(|text| word_count(text) == 0) {
            ChangeClass::Punctuation
        } else {
            ChangeClass::Wording
        }
    }
}

/// One changed paragraph. Indexes count the story's paragraphs from 0:
/// `paragraph` in the new version, `old_paragraph` in the old one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Inserted {
        paragraph: usize,
        place: Place,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        moved_from: Option<Location>,
        class: ChangeClass,
    },
    Deleted {
        old_paragraph: usize,
        place: Place,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        moved_to: Option<Location>,
        class: ChangeClass,
    },
    /// A paragraph whose text changed.
    ///
    /// Its sentences are counted by diffing the two versions sentence by
    /// sentence, as words are diffed: a run of changed sentences, `d` old
    /// and `i` new, pairs them in order into `min(d, i)` modified
    /// sentences, and the rest count as deleted or inserted. With
    /// punctuation ignored, sentences are compared without it.
    ///
    /// It is a punctuation change when it inserts and deletes no word.
    Modified {
        old_paragraph: usize,
        paragraph: usize,
        /// The new paragraph's place.
        place: Place,
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        segments: Vec<Segment>,
        words_inserted: usize,
        words_deleted: usize,
        sentences_inserted: usize,
        sentences_deleted: usize,
        sentences_modified: usize,
        class: ChangeClass,
    },
    /// One paragraph broken into several; the text is unchanged.
    Split {
        old_paragraph: usize,
        /// The new paragraphs, in order.
        paragraphs: Vec<usize>,
        /// The first new paragraph's place.
        place: Place,
        /// Their texts.
        texts: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        class: ChangeClass,
    },
    /// Several paragraphs joined into one; the text is unchanged.
    Joined {
        /// The old paragraphs, in order.
        old_paragraphs: Vec<usize>,
        paragraph: usize,
        place: Place,
        /// The old paragraphs' texts.
        texts: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<String>,
        class: ChangeClass,
    },
}

impl Change {
    /// The change's class (DF-13).
    pub fn class(&self) -> ChangeClass {
        match self {
            Change::Inserted { class, .. }
            | Change::Deleted { class, .. }
            | Change::Modified { class, .. }
            | Change::Split { class, .. }
            | Change::Joined { class, .. } => *class,
        }
    }
}

/// A run of text in a modified paragraph. Concatenating the `Equal` and
/// `Delete` runs gives the old text; `Equal` and `Insert` give the new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", content = "text", rename_all = "snake_case")]
pub enum Segment {
    Equal(String),
    Insert(String),
    Delete(String),
}

impl Segment {
    pub fn text(&self) -> &str {
        match self {
            Segment::Equal(t) | Segment::Insert(t) | Segment::Delete(t) => t,
        }
    }
}

/// Compares two text models.
pub fn diff_models(old: &TextModel, new: &TextModel, options: DiffOptions) -> DocumentDiff {
    let pairs = match_stories(&old.stories, &new.stories);
    let mut stories = Vec::new();

    for (ni, new_story) in new.stories.iter().enumerate() {
        match pairs.new_to_old.get(&ni) {
            Some(&oi) => {
                let old_story = &old.stories[oi];
                let changes = diff_paragraphs(&old_story.paragraphs, &new_story.paragraphs, options);
                if !changes.is_empty() {
                    stories.push(StoryDiff {
                        id: new_story.id.clone(),
                        old_id: (old_story.id != new_story.id).then(|| old_story.id.clone()),
                        status: StoryStatus::Changed,
                        excerpt: excerpt(new_story),
                        first_page: new_story.first_page.clone(),
                        summary: Summary::default(),
                        changes,
                    });
                }
            }
            None => {
                let new_places = places(&new_story.paragraphs);
                let changes: Vec<Change> = new_story
                    .paragraphs
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| has_content(p, options))
                    .map(|(i, p)| inserted(i, p, new_places[i]))
                    .collect();
                if !changes.is_empty() {
                    stories.push(StoryDiff {
                        id: new_story.id.clone(),
                        old_id: None,
                        status: StoryStatus::Added,
                        excerpt: excerpt(new_story),
                        first_page: new_story.first_page.clone(),
                        summary: Summary::default(),
                        changes,
                    });
                }
            }
        }
    }
    for (oi, old_story) in old.stories.iter().enumerate() {
        if pairs.old_matched.contains(&oi) {
            continue;
        }
        let old_places = places(&old_story.paragraphs);
        let changes: Vec<Change> = old_story
            .paragraphs
            .iter()
            .enumerate()
            .filter(|(_, p)| has_content(p, options))
            .map(|(i, p)| deleted(i, p, old_places[i]))
            .collect();
        if !changes.is_empty() {
            stories.push(StoryDiff {
                id: old_story.id.clone(),
                old_id: None,
                status: StoryStatus::Removed,
                excerpt: excerpt(old_story),
                first_page: old_story.first_page.clone(),
                summary: Summary::default(),
                changes,
            });
        }
    }

    detect_moves(&mut stories);
    // Counted after moves are found: a moved paragraph counts as a move,
    // not as an insertion and a deletion.
    for story in &mut stories {
        story.summary = summarize(story);
    }
    let summary = stories
        .iter()
        .fold(Summary::default(), |total, story| total + story.summary);
    DocumentDiff {
        old_extractor: old.extractor.clone(),
        new_extractor: new.extractor.clone(),
        ignore_punctuation: options.ignore_punctuation,
        summary,
        stories,
    }
}

fn has_content(p: &Paragraph, options: DiffOptions) -> bool {
    !options.ignore_punctuation || !without_punctuation(&p.text).is_empty()
}

fn inserted(index: usize, p: &Paragraph, place: Place) -> Change {
    Change::Inserted {
        paragraph: index,
        place,
        text: p.text.clone(),
        page: p.page.clone(),
        moved_from: None,
        class: ChangeClass::of_texts([p.text.as_str()]),
    }
}

fn deleted(index: usize, p: &Paragraph, place: Place) -> Change {
    Change::Deleted {
        old_paragraph: index,
        place,
        text: p.text.clone(),
        page: p.page.clone(),
        moved_to: None,
        class: ChangeClass::of_texts([p.text.as_str()]),
    }
}

/// The story's first words, cut at a word boundary.
fn excerpt(story: &Story) -> String {
    let Some(first) = story.paragraphs.first() else {
        return String::new();
    };
    let mut out = String::new();
    let mut length = 0;
    for word in first.text.split(' ') {
        let word_length = word.chars().count();
        if !out.is_empty() && length + 1 + word_length > EXCERPT_CHARS {
            out.push('…');
            return out;
        }
        if !out.is_empty() {
            out.push(' ');
            length += 1;
        }
        out.push_str(word);
        length += word_length;
    }
    out
}

// ---------------------------------------------------------------------------
// Story matching

#[derive(Default)]
struct StoryPairs {
    new_to_old: HashMap<usize, usize>,
    old_matched: HashSet<usize>,
}

fn match_stories(old: &[Story], new: &[Story]) -> StoryPairs {
    let mut pairs = StoryPairs::default();
    let old_by_id: HashMap<&str, usize> = old.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
    for (ni, story) in new.iter().enumerate() {
        if let Some(&oi) = old_by_id.get(story.id.as_str()) {
            if pairs.old_matched.insert(oi) {
                pairs.new_to_old.insert(ni, oi);
            }
        }
    }

    let unmatched_old: Vec<usize> = (0..old.len()).filter(|i| !pairs.old_matched.contains(i)).collect();
    let unmatched_new: Vec<usize> = (0..new.len()).filter(|i| !pairs.new_to_old.contains_key(i)).collect();
    if unmatched_old.is_empty()
        || unmatched_new.is_empty()
        || unmatched_old.len() * unmatched_new.len() > MAX_STORY_PAIRS
    {
        return pairs;
    }

    let old_words: Vec<HashSet<String>> = unmatched_old.iter().map(|&i| story_words(&old[i])).collect();
    let new_words: Vec<HashSet<String>> = unmatched_new.iter().map(|&i| story_words(&new[i])).collect();
    let mut candidates = Vec::new();
    for (a, nw) in new_words.iter().enumerate() {
        for (b, ow) in old_words.iter().enumerate() {
            let score = jaccard(ow, nw);
            if score >= STORY_MATCH_THRESHOLD {
                candidates.push((score, unmatched_new[a], unmatched_old[b]));
            }
        }
    }
    candidates.sort_by(|x, y| y.0.total_cmp(&x.0));
    for (_, ni, oi) in candidates {
        if !pairs.new_to_old.contains_key(&ni) && !pairs.old_matched.contains(&oi) {
            pairs.new_to_old.insert(ni, oi);
            pairs.old_matched.insert(oi);
        }
    }
    pairs
}

fn story_words(story: &Story) -> HashSet<String> {
    story
        .paragraphs
        .iter()
        .flat_map(|p| tokens(&p.text))
        .filter(|t| is_word(t))
        .map(str::to_lowercase)
        .collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let common = a.intersection(b).count();
    common as f64 / (a.len() + b.len() - common) as f64
}

// ---------------------------------------------------------------------------
// Paragraphs

fn diff_paragraphs(old: &[Paragraph], new: &[Paragraph], options: DiffOptions) -> Vec<Change> {
    let old_places = places(old);
    let new_places = places(new);
    let key = |p: &Paragraph| {
        if options.ignore_punctuation {
            without_punctuation(&p.text)
        } else {
            p.text.clone()
        }
    };
    let old_keys: Vec<String> = old.iter().map(key).collect();
    let new_keys: Vec<String> = new.iter().map(key).collect();

    let mut changes = Vec::new();
    for op in capture_diff_slices(Algorithm::Patience, &old_keys, &new_keys) {
        let block = Block {
            old,
            new,
            old_places: &old_places,
            new_places: &new_places,
            old_keys: &old_keys,
            new_keys: &new_keys,
            old_start: op.old_range().start,
            new_start: op.new_range().start,
        };
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete { old_len, .. } => block.emit_deleted(0..old_len, &[], &mut changes),
            DiffOp::Insert { new_len, .. } => block.emit_inserted(0..new_len, &[], &mut changes),
            DiffOp::Replace { old_len, new_len, .. } => block.align(old_len, new_len, options, &mut changes),
        }
    }
    changes
}

/// A replaced block of paragraphs: `old[old_start..]` against `new[new_start..]`.
struct Block<'a> {
    old: &'a [Paragraph],
    new: &'a [Paragraph],
    old_places: &'a [Place],
    new_places: &'a [Place],
    old_keys: &'a [String],
    new_keys: &'a [String],
    old_start: usize,
    new_start: usize,
}

impl Block<'_> {
    /// Pairs similar paragraphs in order (maximum total similarity), then
    /// reports pairs as modified and the rest as deleted or inserted.
    ///
    /// A pair whose old paragraph equals the new one joined with its
    /// unpaired neighbours is a split; the reverse is a join.
    fn align(&self, n: usize, m: usize, options: DiffOptions, changes: &mut Vec<Change>) {
        let pairs = if n.saturating_mul(m) > MAX_ALIGN_CELLS {
            Vec::new()
        } else {
            self.similar_pairs(n, m)
        };
        let mut old_used = vec![false; n];
        let mut new_used = vec![false; m];
        for &(pi, pj) in &pairs {
            old_used[pi] = true;
            new_used[pj] = true;
        }
        let mut rebreaks = Vec::with_capacity(pairs.len());
        for &(pi, pj) in &pairs {
            let rebreak = match self.find_split(pi, pj, &new_used) {
                Some(window) => Some(Rebreak::Split(window)),
                None => self.find_join(pi, pj, &old_used).map(Rebreak::Join),
            };
            match &rebreak {
                Some(Rebreak::Split(window)) => window.clone().for_each(|k| new_used[k] = true),
                Some(Rebreak::Join(window)) => window.clone().for_each(|k| old_used[k] = true),
                None => {}
            }
            rebreaks.push(rebreak);
        }

        let (mut i, mut j) = (0, 0);
        for (&(pi, pj), rebreak) in pairs.iter().zip(rebreaks) {
            self.emit_deleted(i..pi, &old_used, changes);
            self.emit_inserted(j..pj, &new_used, changes);
            match rebreak {
                Some(Rebreak::Split(window)) => self.emit_split(pi, window, changes),
                Some(Rebreak::Join(window)) => self.emit_joined(window, pj, changes),
                None => self.emit_modified(pi, pj, options, changes),
            }
            i = pi + 1;
            j = pj + 1;
        }
        self.emit_deleted(i..n, &old_used, changes);
        self.emit_inserted(j..m, &new_used, changes);
    }

    /// New paragraphs around `pj` (unpaired, apart from `pj`) whose texts
    /// joined make old paragraph `pi`.
    fn find_split(&self, pi: usize, pj: usize, new_used: &[bool]) -> Option<Range<usize>> {
        let target = &self.old_keys[self.old_start + pi];
        let keys = &self.new_keys[self.new_start..self.new_start + new_used.len()];
        find_window(target, keys, pj, new_used)
    }

    /// Old paragraphs around `pi` (unpaired, apart from `pi`) whose texts
    /// joined make new paragraph `pj`.
    fn find_join(&self, pi: usize, pj: usize, old_used: &[bool]) -> Option<Range<usize>> {
        let target = &self.new_keys[self.new_start + pj];
        let keys = &self.old_keys[self.old_start..self.old_start + old_used.len()];
        find_window(target, keys, pi, old_used)
    }

    fn emit_split(&self, pi: usize, window: Range<usize>, changes: &mut Vec<Change>) {
        let indexes: Vec<usize> = window.map(|k| self.new_start + k).collect();
        let texts: Vec<String> = indexes.iter().map(|&j| self.new[j].text.clone()).collect();
        changes.push(Change::Split {
            old_paragraph: self.old_start + pi,
            class: ChangeClass::of_texts(texts.iter().map(String::as_str)),
            texts,
            page: self.new[indexes[0]].page.clone(),
            place: self.new_places[indexes[0]],
            paragraphs: indexes,
        });
    }

    fn emit_joined(&self, window: Range<usize>, pj: usize, changes: &mut Vec<Change>) {
        let indexes: Vec<usize> = window.map(|k| self.old_start + k).collect();
        let texts: Vec<String> = indexes.iter().map(|&i| self.old[i].text.clone()).collect();
        let j = self.new_start + pj;
        changes.push(Change::Joined {
            class: ChangeClass::of_texts(texts.iter().map(String::as_str)),
            texts,
            old_paragraphs: indexes,
            paragraph: j,
            place: self.new_places[j],
            page: self.new[j].page.clone(),
        });
    }

    fn similar_pairs(&self, n: usize, m: usize) -> Vec<(usize, usize)> {
        let old_bags: Vec<HashMap<&str, usize>> =
            (0..n).map(|i| word_bag(&self.old_keys[self.old_start + i])).collect();
        let new_bags: Vec<HashMap<&str, usize>> =
            (0..m).map(|j| word_bag(&self.new_keys[self.new_start + j])).collect();
        let sim: Vec<Vec<f64>> = old_bags
            .iter()
            .map(|a| new_bags.iter().map(|b| dice(a, b)).collect())
            .collect();

        let mut score = vec![vec![0.0f64; m + 1]; n + 1];
        for i in 1..=n {
            for j in 1..=m {
                let mut best = score[i - 1][j].max(score[i][j - 1]);
                let s = sim[i - 1][j - 1];
                if s >= MODIFIED_THRESHOLD {
                    best = best.max(score[i - 1][j - 1] + s);
                }
                score[i][j] = best;
            }
        }

        let mut pairs = Vec::new();
        let (mut i, mut j) = (n, m);
        while i > 0 && j > 0 {
            let s = sim[i - 1][j - 1];
            if s >= MODIFIED_THRESHOLD && (score[i][j] - (score[i - 1][j - 1] + s)).abs() < 1e-9 {
                pairs.push((i - 1, j - 1));
                i -= 1;
                j -= 1;
            } else if (score[i][j] - score[i - 1][j]).abs() < 1e-9 {
                i -= 1;
            } else {
                j -= 1;
            }
        }
        pairs.reverse();
        pairs
    }

    /// Reports old paragraphs as deleted, except those in `used`.
    fn emit_deleted(&self, range: Range<usize>, used: &[bool], changes: &mut Vec<Change>) {
        for k in range {
            let i = self.old_start + k;
            if !used.get(k).copied().unwrap_or(false) && !self.old_keys[i].is_empty() {
                changes.push(deleted(i, &self.old[i], self.old_places[i]));
            }
        }
    }

    /// Reports new paragraphs as inserted, except those in `used`.
    fn emit_inserted(&self, range: Range<usize>, used: &[bool], changes: &mut Vec<Change>) {
        for k in range {
            let j = self.new_start + k;
            if !used.get(k).copied().unwrap_or(false) && !self.new_keys[j].is_empty() {
                changes.push(inserted(j, &self.new[j], self.new_places[j]));
            }
        }
    }

    fn emit_modified(&self, pi: usize, pj: usize, options: DiffOptions, changes: &mut Vec<Change>) {
        let (i, j) = (self.old_start + pi, self.new_start + pj);
        let (old, new) = (&self.old[i].text, &self.new[j].text);
        let Some(words) = word_diff(old, new, options) else {
            return;
        };
        let sentences = sentence_diff(old, new, options);
        let class = if words.inserted + words.deleted == 0 {
            ChangeClass::Punctuation
        } else {
            ChangeClass::Wording
        };
        changes.push(Change::Modified {
            old_paragraph: i,
            paragraph: j,
            place: self.new_places[j],
            page: self.new[j].page.clone(),
            segments: words.segments,
            words_inserted: words.inserted,
            words_deleted: words.deleted,
            sentences_inserted: sentences.inserted,
            sentences_deleted: sentences.deleted,
            sentences_modified: sentences.modified,
            class,
        });
    }
}

enum Rebreak {
    /// New paragraphs (block-relative) that the old paragraph became.
    Split(Range<usize>),
    /// Old paragraphs (block-relative) that became the new paragraph.
    Join(Range<usize>),
}

/// The smallest window of `keys` around `center`, longer than one, whose
/// non-empty keys joined with spaces equal `target`. Keys outside `center`
/// must not be `used`.
fn find_window(target: &str, keys: &[String], center: usize, used: &[bool]) -> Option<Range<usize>> {
    let mut first = center;
    while first > 0 && !used[first - 1] && center - first < MAX_REBREAK {
        first -= 1;
    }
    let mut last = center;
    while last + 1 < keys.len() && !used[last + 1] && last - center < MAX_REBREAK {
        last += 1;
    }
    let mut best: Option<Range<usize>> = None;
    for start in first..=center {
        for end in center..=last {
            let window = start..end + 1;
            if window.len() < 2 || best.as_ref().is_some_and(|b| b.len() <= window.len()) {
                continue;
            }
            let joined: Vec<&str> = keys[window.clone()]
                .iter()
                .map(String::as_str)
                .filter(|k| !k.is_empty())
                .collect();
            if joined.join(" ") == target {
                best = Some(window);
            }
        }
    }
    best
}

fn word_bag(text: &str) -> HashMap<&str, usize> {
    let mut bag = HashMap::new();
    for token in tokens(text).into_iter().filter(|t| is_word(t)) {
        *bag.entry(token).or_insert(0) += 1;
    }
    bag
}

/// Dice similarity of two word multisets, from 0 to 1.
fn dice(a: &HashMap<&str, usize>, b: &HashMap<&str, usize>) -> f64 {
    let total: usize = a.values().sum::<usize>() + b.values().sum::<usize>();
    if total == 0 {
        return 1.0;
    }
    let common: usize = a
        .iter()
        .map(|(word, &count)| count.min(b.get(word).copied().unwrap_or(0)))
        .sum();
    2.0 * common as f64 / total as f64
}

// ---------------------------------------------------------------------------
// Words

struct WordDiff {
    segments: Vec<Segment>,
    inserted: usize,
    deleted: usize,
}

/// A paragraph cut into diff units. `keys` are compared; `shown[k]` is the
/// text shown for `keys[k]`: the unit plus any ignored punctuation after it
/// (and, for the first unit, before it).
struct Units<'a> {
    keys: Vec<&'a str>,
    shown: Vec<&'a str>,
}

impl<'a> Units<'a> {
    fn new(text: &'a str, ignore_punctuation: bool) -> Self {
        let all = tokens(text);
        let mut starts = Vec::with_capacity(all.len());
        let mut offset = 0;
        for token in &all {
            starts.push(offset);
            offset += token.len();
        }
        let mut kept: Vec<usize> = Vec::new();
        for (i, token) in all.iter().enumerate() {
            if ignore_punctuation && is_punctuation(token) {
                continue;
            }
            if is_space(token) && kept.last().is_none_or(|&j| is_space(all[j])) {
                continue;
            }
            kept.push(i);
        }
        while kept.last().is_some_and(|&j| is_space(all[j])) {
            kept.pop();
        }
        let keys = kept.iter().map(|&i| all[i]).collect();
        let shown = kept
            .iter()
            .enumerate()
            .map(|(k, &i)| {
                let start = if k == 0 { 0 } else { starts[i] };
                let end = kept.get(k + 1).map_or(text.len(), |&next| starts[next]);
                &text[start..end]
            })
            .collect();
        Self { keys, shown }
    }
}

fn is_space(token: &str) -> bool {
    token.chars().all(char::is_whitespace)
}

/// A stretch of a modified paragraph: unchanged, or old text replaced by
/// new text (either may be empty).
enum Part {
    Same(String),
    Changed { deleted: String, inserted: String },
}

impl Part {
    fn changed_len(&self) -> usize {
        match self {
            Part::Same(_) => 0,
            Part::Changed { deleted, inserted } => deleted.chars().count().max(inserted.chars().count()),
        }
    }
}

/// Word-level diff of a modified paragraph, or `None` when the two texts
/// compare equal.
fn word_diff(old: &str, new: &str, options: DiffOptions) -> Option<WordDiff> {
    let old_units = Units::new(old, options.ignore_punctuation);
    let new_units = Units::new(new, options.ignore_punctuation);
    let words = |keys: &[&str]| keys.iter().filter(|t| is_word(t)).count();

    let mut result = WordDiff {
        segments: Vec::new(),
        inserted: 0,
        deleted: 0,
    };
    let mut parts: Vec<Part> = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &old_units.keys, &new_units.keys) {
        let (old_range, new_range) = (op.old_range(), op.new_range());
        if let DiffOp::Equal { .. } = op {
            parts.push(Part::Same(new_units.shown[new_range].concat()));
            continue;
        }
        result.deleted += words(&old_units.keys[old_range.clone()]);
        result.inserted += words(&new_units.keys[new_range.clone()]);
        let deleted = old_units.shown[old_range].concat();
        let inserted = new_units.shown[new_range].concat();
        match parts.last_mut() {
            Some(Part::Changed {
                deleted: d,
                inserted: i,
            }) => {
                d.push_str(&deleted);
                i.push_str(&inserted);
            }
            _ => parts.push(Part::Changed { deleted, inserted }),
        }
    }
    if !parts.iter().any(|p| matches!(p, Part::Changed { .. })) {
        return None;
    }
    // With punctuation ignored, units are words and spaces. If no word
    // changed, only a space next to a dropped mark did ("Ala,ma" against
    // "Ala, ma"): a punctuation change, which the option hides.
    if options.ignore_punctuation && result.inserted + result.deleted == 0 {
        return None;
    }

    for part in absorb_short_equalities(parts) {
        match part {
            Part::Same(text) => result.segments.push(Segment::Equal(text)),
            Part::Changed { deleted, inserted } => {
                if !deleted.is_empty() {
                    result.segments.push(Segment::Delete(deleted));
                }
                if !inserted.is_empty() {
                    result.segments.push(Segment::Insert(inserted));
                }
            }
        }
    }
    Some(result)
}

/// Folds an unchanged stretch between two changes into one change when it
/// holds at most one word and is no longer than either change (after the
/// semantic clean-up of diff-match-patch). "~~quick~~ **slow** ~~brown~~
/// **red**" becomes "~~quick brown~~ **slow red**"; separate edits a few
/// words apart stay separate.
fn absorb_short_equalities(mut parts: Vec<Part>) -> Vec<Part> {
    loop {
        let before = parts.len();
        let mut out: Vec<Part> = Vec::with_capacity(parts.len());
        for part in parts {
            if let Part::Changed { deleted, inserted } = &part {
                let absorb = match out.as_slice() {
                    [.., previous @ Part::Changed { .. }, Part::Same(gap)] => {
                        let gap_len = gap.chars().count();
                        word_count(gap) <= 1 && gap_len <= previous.changed_len() && gap_len <= part.changed_len()
                    }
                    _ => false,
                };
                if absorb {
                    if let (
                        Some(Part::Same(gap)),
                        Some(Part::Changed {
                            deleted: d,
                            inserted: i,
                        }),
                    ) = (out.pop(), out.last_mut())
                    {
                        d.push_str(&gap);
                        d.push_str(deleted);
                        i.push_str(&gap);
                        i.push_str(inserted);
                    }
                    continue;
                }
            }
            out.push(part);
        }
        parts = out;
        if parts.len() == before {
            return parts;
        }
    }
}

// ---------------------------------------------------------------------------
// Sentences

/// Sentences inserted, deleted and modified in one modified paragraph.
#[derive(Default)]
struct SentenceDiff {
    inserted: usize,
    deleted: usize,
    modified: usize,
}

impl SentenceDiff {
    /// Counts a run of changed sentences, `old` of them replaced by `new`:
    /// they pair up in order, and the rest are deleted or inserted.
    fn add_run(&mut self, old: usize, new: usize) {
        let pairs = old.min(new);
        self.modified += pairs;
        self.deleted += old - pairs;
        self.inserted += new - pairs;
    }
}

/// Counts changed sentences with the Myers diff used for words, run on
/// whole sentences: see [`Change::Modified`]. A paragraph holds few
/// sentences, so this stays cheap.
fn sentence_diff(old: &str, new: &str, options: DiffOptions) -> SentenceDiff {
    let old_keys: Vec<Cow<str>> = sentences(old).into_iter().map(|s| sentence_key(s, options)).collect();
    let new_keys: Vec<Cow<str>> = sentences(new).into_iter().map(|s| sentence_key(s, options)).collect();

    let mut counts = SentenceDiff::default();
    let (mut run_old, mut run_new) = (0, 0);
    for op in capture_diff_slices(Algorithm::Myers, &old_keys, &new_keys) {
        if let DiffOp::Equal { .. } = op {
            counts.add_run(run_old, run_new);
            (run_old, run_new) = (0, 0);
        } else {
            run_old += op.old_range().len();
            run_new += op.new_range().len();
        }
    }
    counts.add_run(run_old, run_new);
    counts
}

/// What a sentence is compared by: its text without the trailing space, or
/// its words alone when punctuation is ignored.
fn sentence_key(sentence: &str, options: DiffOptions) -> Cow<'_, str> {
    if options.ignore_punctuation {
        Cow::Owned(without_punctuation(sentence))
    } else {
        Cow::Borrowed(sentence.trim_end())
    }
}

// ---------------------------------------------------------------------------
// Moves and summary

fn detect_moves(stories: &mut [StoryDiff]) {
    let mut inserted_at: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (si, story) in stories.iter().enumerate() {
        for (ci, change) in story.changes.iter().enumerate() {
            if let Change::Inserted { text, .. } = change {
                if word_count(text) >= MOVE_MIN_WORDS {
                    inserted_at.entry(text.clone()).or_default().push((si, ci));
                }
            }
        }
    }

    let mut links = Vec::new();
    for (si, story) in stories.iter().enumerate() {
        for (ci, change) in story.changes.iter().enumerate() {
            if let Change::Deleted { text, .. } = change {
                if let Some(targets) = inserted_at.get_mut(text) {
                    if !targets.is_empty() {
                        links.push(((si, ci), targets.remove(0)));
                    }
                }
            }
        }
    }

    for ((si, ci), (ti, tc)) in links {
        let to = match &stories[ti].changes[tc] {
            Change::Inserted { paragraph, place, .. } => Location {
                story: stories[ti].id.clone(),
                paragraph: *paragraph,
                place: *place,
            },
            _ => continue,
        };
        let from = match &stories[si].changes[ci] {
            Change::Deleted {
                old_paragraph, place, ..
            } => Location {
                story: stories[si].old_id.clone().unwrap_or_else(|| stories[si].id.clone()),
                paragraph: *old_paragraph,
                place: *place,
            },
            _ => continue,
        };
        if let Change::Deleted { moved_to, .. } = &mut stories[si].changes[ci] {
            *moved_to = Some(to);
        }
        if let Change::Inserted { moved_from, .. } = &mut stories[ti].changes[tc] {
            *moved_from = Some(from);
        }
    }
}

/// One story's counts. A move counts once, where the paragraph arrives.
fn summarize(story: &StoryDiff) -> Summary {
    let mut s = Summary::default();
    match story.status {
        StoryStatus::Changed => s.stories_changed += 1,
        StoryStatus::Added => s.stories_added += 1,
        StoryStatus::Removed => s.stories_removed += 1,
    }
    for change in &story.changes {
        match change {
            Change::Inserted {
                moved_from: Some(_), ..
            } => s.paragraphs_moved += 1,
            Change::Inserted { text, .. } => {
                s.paragraphs_inserted += 1;
                s.words_inserted += word_count(text);
                s.sentences_inserted += sentence_count(text);
            }
            Change::Deleted { moved_to: Some(_), .. } => {}
            Change::Deleted { text, .. } => {
                s.paragraphs_deleted += 1;
                s.words_deleted += word_count(text);
                s.sentences_deleted += sentence_count(text);
            }
            Change::Modified {
                words_inserted,
                words_deleted,
                sentences_inserted,
                sentences_deleted,
                sentences_modified,
                ..
            } => {
                s.paragraphs_modified += 1;
                s.words_inserted += words_inserted;
                s.words_deleted += words_deleted;
                s.sentences_inserted += sentences_inserted;
                s.sentences_deleted += sentences_deleted;
                s.sentences_modified += sentences_modified;
            }
            Change::Split { .. } => s.paragraphs_split += 1,
            Change::Joined { .. } => s.paragraphs_joined += 1,
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ExtractorKind, Paragraph};

    fn story(id: &str, paragraphs: &[&str]) -> Story {
        Story {
            id: id.into(),
            first_page: None,
            paragraphs: paragraphs
                .iter()
                .enumerate()
                .map(|(i, t)| Paragraph::body(*t, i))
                .collect(),
        }
    }

    fn model(stories: Vec<Story>) -> TextModel {
        TextModel {
            extractor: Extractor::new(ExtractorKind::Idml, ""),
            stories,
        }
    }

    fn diff(old: Vec<Story>, new: Vec<Story>) -> DocumentDiff {
        diff_models(&model(old), &model(new), DiffOptions::default())
    }

    /// The changed runs of a modified paragraph, trimmed: ("-", text) for
    /// deletions and ("+", text) for insertions.
    fn edits(change: &Change) -> Vec<(&'static str, String)> {
        let Change::Modified { segments, .. } = change else {
            panic!("expected a modified paragraph, got {change:?}");
        };
        segments
            .iter()
            .filter_map(|s| match s {
                Segment::Equal(_) => None,
                Segment::Delete(t) => Some(("-", t.trim().to_string())),
                Segment::Insert(t) => Some(("+", t.trim().to_string())),
            })
            .collect()
    }

    fn reassemble(change: &Change) -> (String, String) {
        let Change::Modified { segments, .. } = change else {
            panic!("expected a modified paragraph");
        };
        let mut old = String::new();
        let mut new = String::new();
        for s in segments {
            match s {
                Segment::Equal(t) => {
                    old.push_str(t);
                    new.push_str(t);
                }
                Segment::Delete(t) => old.push_str(t),
                Segment::Insert(t) => new.push_str(t),
            }
        }
        (old, new)
    }

    #[test]
    fn identical_models_have_no_changes() {
        let d = diff(
            vec![story("u1", &["A b c.", "D e."])],
            vec![story("u1", &["A b c.", "D e."])],
        );
        assert!(d.is_empty());
        assert_eq!(d.summary, Summary::default());
    }

    #[test]
    fn word_change_is_a_modified_paragraph() {
        let d = diff(
            vec![story("u1", &["Ala ma kota i psa."])],
            vec![story("u1", &["Ala ma czarnego kota i psa."])],
        );
        assert_eq!(d.summary.paragraphs_modified, 1);
        assert_eq!(d.summary.words_inserted, 1);
        assert_eq!(d.summary.words_deleted, 0);
        let change = &d.stories[0].changes[0];
        assert_eq!(edits(change), vec![("+", "czarnego".to_string())]);
        assert_eq!(
            reassemble(change),
            (
                "Ala ma kota i psa.".to_string(),
                "Ala ma czarnego kota i psa.".to_string()
            )
        );
    }

    #[test]
    fn replaced_words_are_grouped() {
        let d = diff(
            vec![story("u1", &["The quick brown fox jumps."])],
            vec![story("u1", &["The slow red fox jumps."])],
        );
        let change = &d.stories[0].changes[0];
        assert_eq!(
            edits(change),
            vec![("-", "quick brown".to_string()), ("+", "slow red".to_string())]
        );
        assert_eq!(
            reassemble(change),
            (
                "The quick brown fox jumps.".to_string(),
                "The slow red fox jumps.".to_string()
            )
        );
    }

    #[test]
    fn distant_changes_stay_apart() {
        let d = diff(
            vec![story("u1", &["Ala ma kota, a Ola ma psa i rybki."])],
            vec![story("u1", &["Ala ma kotka, a Ola ma psa i ptaszki."])],
        );
        assert_eq!(
            edits(&d.stories[0].changes[0]),
            vec![
                ("-", "kota".to_string()),
                ("+", "kotka".to_string()),
                ("-", "rybki".to_string()),
                ("+", "ptaszki".to_string()),
            ]
        );
    }

    #[test]
    fn new_paragraph_between_existing_ones_is_inserted() {
        let d = diff(
            vec![story("u1", &["First paragraph here.", "Third paragraph here."])],
            vec![story(
                "u1",
                &["First paragraph here.", "A brand new middle.", "Third paragraph here."],
            )],
        );
        assert_eq!(d.summary.paragraphs_inserted, 1);
        assert_eq!(d.summary.words_inserted, 4);
        assert!(matches!(
            &d.stories[0].changes[0],
            Change::Inserted { paragraph: 1, .. }
        ));
    }

    #[test]
    fn unrelated_replacement_is_delete_and_insert() {
        let d = diff(
            vec![story(
                "u1",
                &["Keep this.", "Completely different words entirely.", "End."],
            )],
            vec![story("u1", &["Keep this.", "Nothing alike remains here.", "End."])],
        );
        assert_eq!(d.summary.paragraphs_deleted, 1);
        assert_eq!(d.summary.paragraphs_inserted, 1);
        assert_eq!(d.summary.paragraphs_modified, 0);
    }

    #[test]
    fn moved_paragraph_is_detected_once() {
        let d = diff(
            vec![story(
                "u1",
                &[
                    "Alpha paragraph has words.",
                    "Beta paragraph has words.",
                    "Gamma paragraph has words.",
                ],
            )],
            vec![story(
                "u1",
                &[
                    "Beta paragraph has words.",
                    "Gamma paragraph has words.",
                    "Alpha paragraph has words.",
                ],
            )],
        );
        assert_eq!(d.summary.paragraphs_moved, 1);
        assert_eq!(d.summary.paragraphs_inserted, 0);
        assert_eq!(d.summary.paragraphs_deleted, 0);
    }

    #[test]
    fn split_paragraph_has_no_word_changes() {
        let d = diff(
            vec![story(
                "u1",
                &["Intro.", "Nikt na nią nie czekał. Wiatr niósł zapach żywicy.", "End."],
            )],
            vec![story(
                "u1",
                &[
                    "Intro.",
                    "Nikt na nią nie czekał.",
                    "Wiatr niósł zapach żywicy.",
                    "End.",
                ],
            )],
        );
        assert_eq!(d.summary.paragraphs_split, 1);
        assert_eq!(d.summary.words_inserted + d.summary.words_deleted, 0);
        let Change::Split {
            old_paragraph,
            paragraphs,
            ..
        } = &d.stories[0].changes[0]
        else {
            panic!("expected a split");
        };
        assert_eq!((*old_paragraph, paragraphs.as_slice()), (1, [1, 2].as_slice()));
    }

    #[test]
    fn short_first_half_of_a_split_is_found() {
        let d = diff(
            vec![story(
                "u1",
                &["Nie. Tego dnia nikt nie przyszedł na peron ani do poczekalni."],
            )],
            vec![story(
                "u1",
                &["Nie.", "Tego dnia nikt nie przyszedł na peron ani do poczekalni."],
            )],
        );
        assert_eq!(d.summary.paragraphs_split, 1);
        assert_eq!(d.stories[0].changes.len(), 1);
    }

    #[test]
    fn joined_paragraphs_have_no_word_changes() {
        let d = diff(
            vec![story(
                "u1",
                &["Pierwsze zdanie akapitu.", "Drugie zdanie tego akapitu.", "Koniec."],
            )],
            vec![story(
                "u1",
                &["Pierwsze zdanie akapitu. Drugie zdanie tego akapitu.", "Koniec."],
            )],
        );
        assert_eq!(d.summary.paragraphs_joined, 1);
        assert_eq!(d.stories[0].changes.len(), 1);
    }

    #[test]
    fn split_with_an_edit_is_a_change_and_an_insertion() {
        let d = diff(
            vec![story("u1", &["Nikt na nią nie czekał. Wiatr niósł zapach żywicy."])],
            vec![story("u1", &["Nikt na nią nie czekał.", "Wiatr niósł zapach dymu."])],
        );
        assert_eq!(d.summary.paragraphs_split, 0);
        assert_eq!(d.summary.paragraphs_modified + d.summary.paragraphs_inserted, 2);
    }

    #[test]
    fn stories_added_and_removed() {
        let d = diff(
            vec![story("u1", &["Same text."]), story("u2", &["Old sidebar text only."])],
            vec![
                story("u1", &["Same text."]),
                story("u9", &["A new caption, unrelated."]),
            ],
        );
        assert_eq!(d.summary.stories_added, 1);
        assert_eq!(d.summary.stories_removed, 1);
        assert_eq!(d.stories[0].status, StoryStatus::Added);
        assert_eq!(d.stories[0].excerpt, "A new caption, unrelated.");
        assert_eq!(d.stories[1].status, StoryStatus::Removed);
    }

    #[test]
    fn story_with_new_id_is_matched_by_similarity() {
        let d = diff(
            vec![story(
                "u1",
                &["Rozdział pierwszy opowiada o kocie.", "Drugi akapit tego rozdziału."],
            )],
            vec![story(
                "u7",
                &["Rozdział pierwszy opowiada o psie.", "Drugi akapit tego rozdziału."],
            )],
        );
        assert_eq!(d.summary.stories_changed, 1);
        assert_eq!(d.stories[0].old_id.as_deref(), Some("u1"));
        assert_eq!(d.summary.paragraphs_modified, 1);
    }

    #[test]
    fn punctuation_changes_can_be_ignored() {
        let old = model(vec![story("u1", &["Tak, rzekł on."])]);
        let new = model(vec![story("u1", &["Tak rzekł on!"])]);
        assert!(!diff_models(&old, &new, DiffOptions::default()).is_empty());
        let ignoring = DiffOptions {
            ignore_punctuation: true,
        };
        assert!(diff_models(&old, &new, ignoring).is_empty());
    }

    #[test]
    fn ignored_punctuation_still_shows_in_changed_paragraphs() {
        let old = model(vec![story("u1", &["— Tak, rzekł stary kowal."])]);
        let new = model(vec![story("u1", &["— Tak! rzekł młody kowal."])]);
        let options = DiffOptions {
            ignore_punctuation: true,
        };
        let d = diff_models(&old, &new, options);
        let change = &d.stories[0].changes[0];
        assert_eq!(
            edits(change),
            vec![("-", "stary".to_string()), ("+", "młody".to_string())]
        );
        assert_eq!(reassemble(change).1, "— Tak! rzekł młody kowal.");
    }

    #[test]
    fn ignored_punctuation_hides_the_spaces_next_to_it() {
        let ignoring = DiffOptions {
            ignore_punctuation: true,
        };
        let changes = |old: &str, new: &str| {
            let (old, new) = (model(vec![story("u1", &[old])]), model(vec![story("u1", &[new])]));
            diff_models(&old, &new, ignoring).summary
        };
        // Spacing around a mark is punctuation.
        assert_eq!(changes("Ala,ma", "Ala, ma"), Summary::default());
        assert_eq!(
            changes("Szedł tak—nie inaczej.", "Szedł tak — nie inaczej."),
            Summary::default()
        );
        assert_eq!(
            changes("Ala,ma kota i psa, a Ola nie ma.", "Ala, ma kota i psa, a Ola nie ma."),
            Summary::default()
        );
        // Words glued together or pulled apart are not.
        let joined = changes("Wysłał e-mail.", "Wysłał email.");
        assert_eq!((joined.words_inserted, joined.words_deleted), (1, 2));
    }

    #[test]
    fn excerpt_is_cut_at_a_word() {
        let long = "Litwo! Ojczyzno moja! ty jesteś jak zdrowie: Ile cię trzeba cenić, ten tylko się dowie";
        let e = excerpt(&story("u1", &[long]));
        assert!(e.ends_with('…'));
        assert!(e.chars().count() <= EXCERPT_CHARS + 1);
        assert!(long.starts_with(e.trim_end_matches('…')));
    }

    #[test]
    fn json_uses_tagged_changes() {
        let d = diff(
            vec![story("u1", &["One two three."])],
            vec![story("u1", &["One two four."])],
        );
        let json = serde_json::to_value(&d).unwrap();
        assert_eq!(json["stories"][0]["changes"][0]["kind"], "modified");
        assert_eq!(json["stories"][0]["changes"][0]["segments"][1]["op"], "delete");
    }

    /// (inserted, deleted, modified) sentences in a diff's summary.
    fn sentence_counts(d: &DocumentDiff) -> (usize, usize, usize) {
        let s = &d.summary;
        (s.sentences_inserted, s.sentences_deleted, s.sentences_modified)
    }

    /// Sentence counts of one paragraph changed from `old` to `new`.
    fn sentences_changed(old: &str, new: &str) -> (usize, usize, usize) {
        sentence_counts(&diff(vec![story("u1", &[old])], vec![story("u1", &[new])]))
    }

    #[test]
    fn modified_paragraphs_count_their_changed_sentences() {
        let two = "Nikt na nią nie czekał. Wiatr niósł zapach żywicy.";
        assert_eq!(
            sentences_changed(two, "Nikt na nią nie czekał. Wiatr niósł zapach dymu."),
            (0, 0, 1)
        );
        assert_eq!(sentences_changed(two, &format!("{two} Zrobiło się zimno.")), (1, 0, 0));
        assert_eq!(sentences_changed(two, "Wiatr niósł zapach żywicy."), (0, 1, 0));
        assert_eq!(
            sentences_changed(two, "Nikt nie czekał. Było późno. Wiatr niósł zapach żywicy."),
            (1, 0, 1)
        );
        assert_eq!(
            sentences_changed("— Nie wiem — odparła.", "— Nie wiem — odparła. — Może jutro."),
            (1, 0, 0)
        );
        assert_eq!(
            sentences_changed("Dr. Smith came. He sat.", "Dr. Smith came late. He sat."),
            (0, 0, 1)
        );
        let d = diff(
            vec![story("u1", &["Ala ma kota."])],
            vec![story("u1", &["Ala ma psa."])],
        );
        assert!(matches!(
            d.stories[0].changes[0],
            Change::Modified {
                sentences_modified: 1,
                sentences_inserted: 0,
                sentences_deleted: 0,
                ..
            }
        ));
    }

    #[test]
    fn inserted_and_deleted_paragraphs_count_all_their_sentences() {
        let d = diff(
            vec![story("u1", &["Keep this.", "Old text goes. All of it."])],
            vec![story(
                "u1",
                &["Keep this.", "Brand new words. Dr. Smith wrote them. Really!"],
            )],
        );
        assert_eq!(d.summary.paragraphs_inserted + d.summary.paragraphs_deleted, 2);
        assert_eq!(sentence_counts(&d), (3, 2, 0));
    }

    #[test]
    fn moves_splits_and_joins_count_no_sentences() {
        let paragraphs = [
            "Alpha paragraph has words. And a second sentence.",
            "Beta paragraph has words.",
            "Gamma paragraph has words.",
        ];
        let moved = diff(
            vec![story("u1", &paragraphs)],
            vec![story("u1", &[paragraphs[1], paragraphs[2], paragraphs[0]])],
        );
        assert_eq!(moved.summary.paragraphs_moved, 1);
        assert_eq!(sentence_counts(&moved), (0, 0, 0));

        let split = diff(
            vec![story(
                "u1",
                &["Intro.", "Nikt na nią nie czekał. Wiatr niósł zapach.", "End."],
            )],
            vec![story(
                "u1",
                &["Intro.", "Nikt na nią nie czekał.", "Wiatr niósł zapach.", "End."],
            )],
        );
        assert_eq!(split.summary.paragraphs_split, 1);
        assert_eq!(sentence_counts(&split), (0, 0, 0));

        let joined = diff(
            vec![story("u1", &["Pierwsze zdanie.", "Drugie zdanie.", "Koniec."])],
            vec![story("u1", &["Pierwsze zdanie. Drugie zdanie.", "Koniec."])],
        );
        assert_eq!(joined.summary.paragraphs_joined, 1);
        assert_eq!(sentence_counts(&joined), (0, 0, 0));
    }

    #[test]
    fn ignored_punctuation_is_ignored_in_sentences() {
        let old = model(vec![story("u1", &["Ala ma kota. Ola ma psa, i rybki."])]);
        let new = model(vec![story("u1", &["Ala ma kotka. Ola ma psa i rybki."])]);
        let shown = diff_models(&old, &new, DiffOptions::default());
        assert_eq!(sentence_counts(&shown), (0, 0, 2));
        let ignoring = diff_models(
            &old,
            &new,
            DiffOptions {
                ignore_punctuation: true,
            },
        );
        assert_eq!(sentence_counts(&ignoring), (0, 0, 1));
    }

    #[test]
    fn story_summaries_add_up_to_the_total() {
        let d = diff(
            vec![
                story("u1", &["Ala ma kota.", "Usunięty akapit tekstu."]),
                story("u2", &["Old sidebar text only."]),
            ],
            vec![
                story("u1", &["Ala ma psa. I rybki.", "Zupełnie nowe słowa tutaj."]),
                story("u9", &["A new caption, unrelated. Two sentences."]),
            ],
        );
        assert_eq!(d.stories.len(), 3);
        let total = d
            .stories
            .iter()
            .fold(Summary::default(), |sum, story| sum + story.summary);
        assert_eq!(total, d.summary);
        let changed = &d.stories[0].summary;
        assert_eq!((changed.stories_changed, changed.stories_added), (1, 0));
        assert_eq!(
            (
                changed.sentences_inserted,
                changed.sentences_deleted,
                changed.sentences_modified
            ),
            (2, 1, 1)
        );
        assert_eq!(d.stories[1].summary.sentences_inserted, 2);
        assert_eq!(d.stories[2].summary.sentences_deleted, 1);
    }

    /// The class of the only change between two one-paragraph versions.
    fn class_of(old: &[&str], new: &[&str]) -> ChangeClass {
        let d = diff(vec![story("u1", old)], vec![story("u1", new)]);
        let changes = &d.stories[0].changes;
        assert_eq!(changes.len(), 1, "{changes:?}");
        changes[0].class()
    }

    #[test]
    fn changes_are_classed_as_wording_or_punctuation() {
        use ChangeClass::{Punctuation, Wording};
        assert_eq!(class_of(&["Tak, rzekł on."], &["Tak rzekł on!"]), Punctuation);
        assert_eq!(
            class_of(&["Szedł tak—nie inaczej."], &["Szedł tak – nie inaczej."]),
            Punctuation
        );
        // A space next to a mark is the only spacing change canonical text keeps.
        assert_eq!(class_of(&["Ala ma kota ."], &["Ala ma kota."]), Punctuation);
        assert_eq!(
            class_of(&["Ala ma kota i psa."], &["Ala ma czarnego kota i psa."]),
            Wording
        );
        assert_eq!(class_of(&["Długa i stroma."], &["Długa, kręta i stroma."]), Wording);
        assert_eq!(class_of(&["Wysłał e-mail."], &["Wysłał email."]), Wording);
        assert_eq!(class_of(&["Ala ma kota."], &["ala ma kota."]), Wording);
        assert_eq!(
            class_of(&["Rozdział.", "Koniec."], &["Rozdział.", "* * *", "Koniec."]),
            Punctuation
        );
        assert_eq!(
            class_of(&["Rozdział.", "Koniec."], &["Rozdział.", "Nowe zdanie.", "Koniec."]),
            Wording
        );
        assert_eq!(
            class_of(&["Jeden. Dwa.", "Koniec."], &["Jeden.", "Dwa.", "Koniec."]),
            Wording
        );

        let d = diff(
            vec![story("u1", &["One two three."])],
            vec![story("u1", &["One, two three."])],
        );
        let json = serde_json::to_value(&d).unwrap();
        assert_eq!(json["stories"][0]["changes"][0]["class"], "punctuation");
        assert_eq!(json["stories"][0]["changes"][0]["sentences_modified"], 1);
        assert_eq!(json["stories"][0]["summary"]["sentences_modified"], 1);
        assert_eq!(json["summary"]["sentences_modified"], 1);
    }

    #[test]
    fn ignoring_punctuation_hides_exactly_the_punctuation_changes() {
        let pairs = [
            ("Tak, rzekł on.", "Tak rzekł on!"),
            ("Ala ma kota .", "Ala ma kota."),
            ("Szedł tak—nie inaczej.", "Szedł tak — nie inaczej."),
            ("Ala,ma", "Ala, ma"),
            ("Ala,ma kota i psa, a Ola nie ma.", "Ala, ma kota i psa, a Ola nie ma."),
            ("Wysłał e-mail.", "Wysłał email."),
            ("Ala ma kota i psa.", "Ala ma czarnego kota i psa."),
            ("Długa i stroma.", "Długa, kręta i stroma."),
        ];
        let ignoring = DiffOptions {
            ignore_punctuation: true,
        };
        for (old_text, new_text) in pairs {
            let old = model(vec![story("u1", &[old_text])]);
            let new = model(vec![story("u1", &[new_text])]);
            let shown = diff_models(&old, &new, DiffOptions::default());
            let punctuation = shown.stories[0]
                .changes
                .iter()
                .all(|c| c.class() == ChangeClass::Punctuation);
            let hidden = diff_models(&old, &new, ignoring);
            assert_eq!(
                hidden.is_empty(),
                punctuation,
                "{old_text:?} -> {new_text:?}: {hidden:?}"
            );
            let still_punctuation = hidden
                .stories
                .iter()
                .flat_map(|s| &s.changes)
                .any(|c| c.class() == ChangeClass::Punctuation);
            assert!(!still_punctuation, "{hidden:?}");
        }
    }
}
