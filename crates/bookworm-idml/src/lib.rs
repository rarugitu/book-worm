//! Reads the text of an IDML package into a [`TextModel`] (PRD §12.3, §12.4).
//!
//! - Stories come in reading order: by the spread and position of their
//!   first text frame, each followed by the stories anchored in it, then
//!   stories with no frame. Stories that appear only on master pages
//!   (running heads, folios) are left out.
//! - Paragraphs are split at `<Br/>`. Footnotes and table cells follow the
//!   paragraph they are anchored in.
//! - With tracked changes, deleted text is left out and inserted text kept:
//!   the text as if every change were accepted.
//! - Notes and special characters such as automatic page numbers are left
//!   out.
//!
//! IDML has no line or page breaks for text, so paragraphs get no page
//! here: only a story's first page is known, from its first frame. The
//! InDesign plugin adds paragraph pages from its page map.

mod designmap;
mod package;
mod spread;
mod story;
pub mod synthetic;
mod xml;

use std::collections::{HashMap, HashSet};

use bookworm_core::{Extractor, Story, TextModel};

use crate::package::Package;
use crate::story::StoryText;

#[derive(Debug, thiserror::Error)]
pub enum IdmlError {
    #[error("not an IDML package: {0}")]
    NotIdml(String),
    #[error("the package has no {0}")]
    MissingPart(String),
    #[error("{0} is larger than BookWorm accepts")]
    PartTooLarge(String),
    #[error("cannot read {part}: {message}")]
    Read { part: String, message: String },
    #[error("bad XML in {part}: {message}")]
    Xml { part: String, message: String },
}

impl IdmlError {
    fn xml(part: &str, message: String) -> Self {
        IdmlError::Xml {
            part: part.to_string(),
            message,
        }
    }
}

/// True when the bytes start like a ZIP file, as every IDML package does.
pub fn looks_like_idml(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// Reads the text of an IDML package.
pub fn read_idml(bytes: &[u8], extractor: Extractor) -> Result<TextModel, IdmlError> {
    let mut package = Package::open(bytes)?;
    let map = designmap::parse(&package.read_text("designmap.xml")?).map_err(|m| IdmlError::xml("designmap.xml", m))?;

    let mut stories: HashMap<String, StoryText> = HashMap::new();
    let mut file_order: Vec<String> = Vec::new();
    for src in &map.stories {
        let xml = package.read_text(src)?;
        if let Some(story) = story::parse(&xml).map_err(|m| IdmlError::xml(src, m))? {
            file_order.push(story.id.clone());
            stories.insert(story.id.clone(), story);
        }
    }

    let mut first_frames: Vec<FirstFrame> = Vec::new();
    let mut on_pages: HashSet<String> = HashSet::new();
    for (spread_index, src) in map.spreads.iter().enumerate() {
        let layout = spread::parse(&package.read_text(src)?).map_err(|m| IdmlError::xml(src, m))?;
        for frame in &layout.frames {
            on_pages.insert(frame.story.clone());
            if frame.starts_thread {
                first_frames.push(FirstFrame {
                    spread: spread_index,
                    top: frame.rect.top,
                    left: frame.rect.left,
                    story: frame.story.clone(),
                    page: layout.page_at(frame.rect.center()).map(str::to_string),
                });
            }
        }
    }
    let mut on_masters: HashSet<String> = HashSet::new();
    for src in &map.master_spreads {
        let layout = spread::parse(&package.read_text(src)?).map_err(|m| IdmlError::xml(src, m))?;
        on_masters.extend(layout.frames.into_iter().map(|f| f.story));
    }

    // Frames whose tops differ by less than a point count as level.
    first_frames.sort_by(|a, b| {
        a.spread
            .cmp(&b.spread)
            .then(a.top.round().total_cmp(&b.top.round()))
            .then(a.left.total_cmp(&b.left))
    });

    let mut order = Order::default();
    for frame in &first_frames {
        order.visit(&frame.story, frame.page.clone(), &stories);
    }
    let anchored: HashSet<&str> = stories
        .values()
        .flat_map(|s| s.anchored.iter().map(String::as_str))
        .collect();
    for id in map.story_list.iter().chain(&file_order) {
        let master_only = on_masters.contains(id) && !on_pages.contains(id);
        if !master_only && !anchored.contains(id.as_str()) {
            order.visit(id, None, &stories);
        }
    }

    let mut model = TextModel {
        extractor,
        stories: Vec::new(),
    };
    for (id, first_page) in order.entries {
        if let Some(story) = stories.remove(&id) {
            if !story.paragraphs.is_empty() {
                model.stories.push(Story {
                    id,
                    first_page,
                    paragraphs: story.paragraphs,
                });
            }
        }
    }
    Ok(model)
}

struct FirstFrame {
    spread: usize,
    top: f64,
    left: f64,
    story: String,
    page: Option<String>,
}

#[derive(Default)]
struct Order {
    entries: Vec<(String, Option<String>)>,
    seen: HashSet<String>,
}

impl Order {
    /// Adds a story, then the stories anchored in it, depth first.
    fn visit(&mut self, id: &str, page: Option<String>, stories: &HashMap<String, StoryText>) {
        let mut stack = vec![(id.to_string(), page)];
        while let Some((id, page)) = stack.pop() {
            if !self.seen.insert(id.clone()) {
                continue;
            }
            let Some(story) = stories.get(&id) else {
                continue;
            };
            for child in story.anchored.iter().rev() {
                stack.push((child.clone(), None));
            }
            self.entries.push((id, page));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::IdmlBuilder;
    use bookworm_core::{ExtractorKind, ParagraphKind};

    fn read(bytes: &[u8]) -> TextModel {
        read_idml(bytes, Extractor::new(ExtractorKind::Idml, "")).expect("readable IDML")
    }

    fn texts(model: &TextModel) -> Vec<Vec<&str>> {
        model
            .stories
            .iter()
            .map(|s| s.paragraphs.iter().map(|p| p.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn stories_follow_page_order_then_position() {
        let mut b = IdmlBuilder::new();
        let p1 = b.page("1");
        let p2 = b.page("2");
        b.story("u_late", &["Second page."]).frame("u_late", p2, 50.0, 50.0);
        b.story("u_right", &["Top right."]).frame("u_right", p1, 50.0, 300.0);
        b.story("u_left", &["Top left."]).frame("u_left", p1, 50.0, 40.0);
        b.story("u_low", &["Lower down."]).frame("u_low", p1, 400.0, 40.0);
        let model = read(&b.build());
        let ids: Vec<&str> = model.stories.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["u_left", "u_right", "u_low", "u_late"]);
        assert_eq!(model.stories[3].first_page.as_deref(), Some("2"));
    }

    #[test]
    fn master_only_stories_are_left_out_and_unplaced_come_last() {
        let mut b = IdmlBuilder::new();
        let p1 = b.page("1");
        b.story("u_folio", &["Running head"]).master_frame("u_folio");
        b.story("u_spare", &["Not placed anywhere."]);
        b.story("u_body", &["Body text."]).frame("u_body", p1, 50.0, 50.0);
        let model = read(&b.build());
        let ids: Vec<&str> = model.stories.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["u_body", "u_spare"]);
        assert_eq!(model.stories[1].first_page, None);
    }

    #[test]
    fn paragraphs_split_at_breaks_and_keep_source_index() {
        let mut b = IdmlBuilder::new();
        let p1 = b.page("1");
        b.story("u1", &["First.", "", "Third after an empty one."])
            .frame("u1", p1, 50.0, 50.0);
        let model = read(&b.build());
        let story = &model.stories[0];
        assert_eq!(texts(&model), [["First.", "Third after an empty one."]]);
        assert_eq!(story.paragraphs[1].source_index, 2);
    }

    #[test]
    fn footnotes_and_tables_follow_their_paragraph() {
        let mut b = IdmlBuilder::new();
        let p1 = b.page("1");
        b.story_xml(
            "u1",
            r#"<ParagraphStyleRange><CharacterStyleRange>
<Content>Main text</Content>
<Footnote><ParagraphStyleRange><CharacterStyleRange><Content><?ACE 4?></Content><Content> A footnote.</Content></CharacterStyleRange></ParagraphStyleRange></Footnote>
<Content> continues.</Content><Br/>
<Table Self="t1"><Row Self="t1r0" Name="0"/><Column Self="t1c0" Name="0"/>
<Cell Self="t1i1" Name="1:0"><ParagraphStyleRange><CharacterStyleRange><Content>Right cell</Content></CharacterStyleRange></ParagraphStyleRange></Cell>
<Cell Self="t1i0" Name="0:0"><ParagraphStyleRange><CharacterStyleRange><Content>Left cell</Content></CharacterStyleRange></ParagraphStyleRange></Cell>
<Cell Self="t1i2" Name="0:1"><ParagraphStyleRange><CharacterStyleRange><Content>Second row</Content></CharacterStyleRange></ParagraphStyleRange></Cell>
</Table><Br/>
<Content>After the table.</Content>
</CharacterStyleRange></ParagraphStyleRange>"#,
        )
        .frame("u1", p1, 50.0, 50.0);
        let model = read(&b.build());
        let story = &model.stories[0];
        let got: Vec<(&str, ParagraphKind, usize)> = story
            .paragraphs
            .iter()
            .map(|p| (p.text.as_str(), p.kind, p.source_index))
            .collect();
        assert_eq!(
            got,
            [
                ("Main text continues.", ParagraphKind::Body, 0),
                ("A footnote.", ParagraphKind::Footnote, 0),
                ("Left cell", ParagraphKind::TableCell, 1),
                ("Right cell", ParagraphKind::TableCell, 1),
                ("Second row", ParagraphKind::TableCell, 1),
                ("After the table.", ParagraphKind::Body, 2),
            ]
        );
    }

    #[test]
    fn tracked_changes_notes_and_special_characters() {
        let mut b = IdmlBuilder::new();
        let p1 = b.page("1");
        b.story_xml(
            "u1",
            r#"<ParagraphStyleRange><CharacterStyleRange>
<Content>Ala ma </Content>
<Change ChangeType="DeletedText"><Content>starego </Content></Change>
<Change ChangeType="InsertedText"><Content>młodego </Content></Change>
<Content>kota&#x2028;i&#xA0;psa &amp; rybki.</Content>
<Note><ParagraphStyleRange><CharacterStyleRange><Content>Editor's note</Content></CharacterStyleRange></ParagraphStyleRange></Note>
<Content> Strona </Content><Content><?ACE 18?></Content><Content>.</Content>
<TextVariableInstance Self="v1" ResultText=" (wersja 2)" AssociatedTextVariable="tv1"/>
</CharacterStyleRange></ParagraphStyleRange>"#,
        )
        .frame("u1", p1, 50.0, 50.0);
        let model = read(&b.build());
        assert_eq!(
            texts(&model),
            [["Ala ma młodego kota i psa & rybki. Strona . (wersja 2)"]]
        );
    }

    #[test]
    fn anchored_frames_follow_their_host_story() {
        let mut b = IdmlBuilder::new();
        let p1 = b.page("1");
        b.story_xml(
            "u_host",
            r#"<ParagraphStyleRange><CharacterStyleRange><Content>Host text.</Content>
<TextFrame Self="af1" ParentStory="u_box" PreviousTextFrame="n" NextTextFrame="n" ItemTransform="1 0 0 1 0 0"/>
</CharacterStyleRange></ParagraphStyleRange>"#,
        )
        .frame("u_host", p1, 300.0, 50.0);
        b.story("u_box", &["Anchored box."]);
        b.story("u_top", &["Top of the page."]).frame("u_top", p1, 20.0, 50.0);
        let model = read(&b.build());
        let ids: Vec<&str> = model.stories.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["u_top", "u_host", "u_box"]);
    }

    #[test]
    fn rejects_files_that_are_not_idml() {
        assert!(matches!(
            read_idml(b"not a zip", Extractor::new(ExtractorKind::Idml, "")),
            Err(IdmlError::NotIdml(_))
        ));
        let empty_zip = IdmlBuilder::empty_zip();
        assert!(matches!(
            read_idml(&empty_zip, Extractor::new(ExtractorKind::Idml, "")),
            Err(IdmlError::MissingPart(_))
        ));
    }
}
