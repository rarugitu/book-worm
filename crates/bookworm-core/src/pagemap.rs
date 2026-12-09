//! The plugin's page map (PRD §5, §12.4) and how it gives paragraphs
//! their pages.
//!
//! For each story the plugin records where each paragraph starts, in
//! InDesign's character count, and which characters each of the story's
//! frames shows on which page. A paragraph's page is the page of the frame
//! showing its first character. Footnotes and table cells take the page of
//! the paragraph they are anchored in.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::TextModel;

/// Format identifier written by the plugin.
pub const FORMAT: &str = "bookworm.pagemap/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMap {
    pub format: String,
    #[serde(default)]
    pub document: String,
    /// Number of pages in the document.
    #[serde(default)]
    pub pages: usize,
    /// By IDML story ID, such as `u1a2`.
    pub stories: HashMap<String, StoryPages>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryPages {
    /// Character index where each paragraph starts, empty paragraphs
    /// included.
    pub paragraph_starts: Vec<u64>,
    /// The story's frames in thread order.
    pub frames: Vec<FramePages>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramePages {
    pub frame: String,
    /// The page's name; none for a frame on the pasteboard.
    pub page: Option<String>,
    /// First and last character the frame shows; none when it is empty.
    pub start: Option<u64>,
    pub end: Option<u64>,
}

impl PageMap {
    /// Reads a page map written by the plugin.
    pub fn from_json(text: &str) -> Result<PageMap, String> {
        let map: PageMap = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if map.format != FORMAT {
            return Err(format!("unknown page map format: {}", map.format));
        }
        Ok(map)
    }

    /// Sets the page of every paragraph and the first page of every story
    /// the map knows. Paragraphs in overset text, which no frame shows,
    /// get no page.
    pub fn apply(&self, model: &mut TextModel) {
        for story in &mut model.stories {
            let Some(pages) = self.stories.get(&story.id) else {
                continue;
            };
            for paragraph in &mut story.paragraphs {
                paragraph.page = pages.paragraph_page(paragraph.source_index).map(str::to_string);
            }
            if let Some(first) = pages.frames.iter().find_map(|f| f.page.clone()) {
                story.first_page = Some(first);
            }
        }
    }
}

impl StoryPages {
    /// The page of the frame showing a character.
    pub fn page_of(&self, character: u64) -> Option<&str> {
        self.frames
            .iter()
            .find(|f| matches!((f.start, f.end), (Some(start), Some(end)) if start <= character && character <= end))
            .and_then(|f| f.page.as_deref())
    }

    /// The page where a paragraph starts, by InDesign's paragraph index.
    pub fn paragraph_page(&self, paragraph: usize) -> Option<&str> {
        self.page_of(*self.paragraph_starts.get(paragraph)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Extractor, ExtractorKind, Paragraph, ParagraphKind, Story};

    const MAP: &str = r#"{
      "format": "bookworm.pagemap/1",
      "document": "Rozdzial 1.indd",
      "pages": 3,
      "stories": {
        "u1a2": {
          "paragraphStarts": [0, 40, 95, 130],
          "frames": [
            {"frame": "u1c2", "page": "12", "start": 0, "end": 60},
            {"frame": "u1c5", "page": "13", "start": 61, "end": 120}
          ]
        }
      }
    }"#;

    #[test]
    fn paragraphs_get_the_page_where_they_start() {
        let mut model = TextModel {
            extractor: Extractor::new(ExtractorKind::Plugin, "21.0"),
            stories: vec![Story {
                id: "u1a2".into(),
                first_page: None,
                paragraphs: vec![
                    Paragraph::body("Starts on 12.", 0),
                    Paragraph::body("Starts on 12, ends on 13.", 1),
                    Paragraph {
                        kind: ParagraphKind::Footnote,
                        ..Paragraph::body("A footnote to paragraph 2.", 1)
                    },
                    Paragraph::body("Starts on 13.", 2),
                    Paragraph::body("Overset.", 3),
                ],
            }],
        };
        PageMap::from_json(MAP).unwrap().apply(&mut model);
        let pages: Vec<Option<&str>> = model.stories[0].paragraphs.iter().map(|p| p.page.as_deref()).collect();
        assert_eq!(pages, [Some("12"), Some("12"), Some("12"), Some("13"), None]);
        assert_eq!(model.stories[0].first_page.as_deref(), Some("12"));
    }

    #[test]
    fn other_formats_are_refused() {
        assert!(PageMap::from_json(r#"{"format": "x/9", "stories": {}}"#).is_err());
        assert!(PageMap::from_json("[]").is_err());
    }
}
