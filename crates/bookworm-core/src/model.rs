//! The text model: a version's canonical text in reading order (PRD §5,
//! "Text model").

use serde::{Deserialize, Serialize};

use crate::normalize;

/// What produced a text model (PRD §5, "Extractor").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractorKind {
    /// The InDesign plugin: IDML exported by InDesign, plus its page map.
    Plugin,
    /// BookWorm's converter, without InDesign.
    Converter,
    /// An IDML file given directly, for example to `bookworm diff`.
    Idml,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extractor {
    pub kind: ExtractorKind,
    /// The extractor's version: InDesign's for the plugin, BookWorm's and
    /// indd-utils' for the converter.
    pub version: String,
}

impl Extractor {
    pub fn new(kind: ExtractorKind, version: impl Into<String>) -> Self {
        Self {
            kind,
            version: version.into(),
        }
    }
}

impl std::fmt::Display for Extractor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.kind {
            ExtractorKind::Plugin => "InDesign plugin",
            ExtractorKind::Converter => "converter",
            ExtractorKind::Idml => "IDML file",
        };
        if self.version.is_empty() {
            f.write_str(kind)
        } else {
            write!(f, "{kind} {}", self.version)
        }
    }
}

/// Where a paragraph sits: in the story's own text, in a footnote, or in a
/// table cell anchored in the story.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParagraphKind {
    #[default]
    Body,
    Footnote,
    TableCell,
}

impl ParagraphKind {
    fn is_body(&self) -> bool {
        *self == ParagraphKind::Body
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paragraph {
    /// Canonical text: see [`normalize::canonical_paragraph`]. Never empty.
    pub text: String,
    /// The paragraph's index among the story's own paragraphs as InDesign
    /// counts them, empty ones included. Footnote and table paragraphs carry
    /// the index of the paragraph they are anchored in. The plugin's page map
    /// is keyed by this index.
    pub source_index: usize,
    /// Page name, when a page map is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    #[serde(default, skip_serializing_if = "ParagraphKind::is_body")]
    pub kind: ParagraphKind,
}

impl Paragraph {
    pub fn body(text: impl Into<String>, source_index: usize) -> Self {
        Self {
            text: text.into(),
            source_index,
            page: None,
            kind: ParagraphKind::Body,
        }
    }
}

/// One continuous text flow (PRD §5, "Story").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Story {
    /// InDesign's `Self` identifier, such as `u1a2`.
    pub id: String,
    /// Name of the page where the story starts, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_page: Option<String>,
    pub paragraphs: Vec<Paragraph>,
}

/// A version's text: its stories in reading order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextModel {
    pub extractor: Extractor,
    pub stories: Vec<Story>,
}

impl TextModel {
    /// The canonical text: each story starts with a `# Story <id>` line,
    /// followed by one paragraph per line.
    pub fn canonical_text(&self) -> String {
        let mut out = String::new();
        for story in &self.stories {
            out.push_str("# Story ");
            out.push_str(&story.id);
            if let Some(page) = &story.first_page {
                out.push_str(" (p. ");
                out.push_str(page);
                out.push(')');
            }
            out.push('\n');
            for paragraph in &story.paragraphs {
                out.push_str(&paragraph.text);
                out.push('\n');
            }
        }
        out
    }

    pub fn paragraph_count(&self) -> usize {
        self.stories.iter().map(|s| s.paragraphs.len()).sum()
    }

    pub fn word_count(&self) -> usize {
        self.stories
            .iter()
            .flat_map(|s| &s.paragraphs)
            .map(|p| normalize::word_count(&p.text))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_text_lists_stories_and_paragraphs() {
        let model = TextModel {
            extractor: Extractor::new(ExtractorKind::Idml, ""),
            stories: vec![Story {
                id: "u1a2".into(),
                first_page: Some("3".into()),
                paragraphs: vec![Paragraph::body("One.", 0), Paragraph::body("Two words.", 2)],
            }],
        };
        assert_eq!(model.canonical_text(), "# Story u1a2 (p. 3)\nOne.\nTwo words.\n");
        assert_eq!(model.paragraph_count(), 2);
        assert_eq!(model.word_count(), 3);
    }

    #[test]
    fn extractor_display() {
        assert_eq!(
            Extractor::new(ExtractorKind::Plugin, "21.2").to_string(),
            "InDesign plugin 21.2"
        );
        assert_eq!(Extractor::new(ExtractorKind::Idml, "").to_string(), "IDML file");
    }
}
