//! One story part: its paragraphs, with footnotes and table cells after
//! the paragraph they are anchored in.

use bookworm_core::normalize::canonical_paragraph;
use bookworm_core::{Paragraph, ParagraphKind};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::xml::{attr, reference};

pub(crate) struct StoryText {
    pub id: String,
    /// Canonical, non-empty paragraphs in reading order.
    pub paragraphs: Vec<Paragraph>,
    /// Stories of text frames anchored in this story's text.
    pub anchored: Vec<String>,
}

/// Parses a story part. Returns `None` when it holds no `<Story>`.
pub(crate) fn parse(xml: &str) -> Result<Option<StoryText>, String> {
    let mut reader = Reader::from_str(xml);
    let mut parser = Parser::default();
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => {
                let frame = parser.open(&e)?;
                parser.stack.push(frame);
            }
            Event::Empty(e) => {
                let frame = parser.open(&e)?;
                parser.close(frame);
            }
            Event::End(_) => {
                if let Some(frame) = parser.stack.pop() {
                    parser.close(frame);
                }
            }
            Event::Text(text) if parser.collecting() => {
                parser.push_text(&text.decode().map_err(|e| e.to_string())?);
            }
            Event::CData(text) if parser.collecting() => {
                parser.push_text(&text.decode().map_err(|e| e.to_string())?);
            }
            Event::GeneralRef(r) if parser.collecting() => {
                parser.push_text(&reference(&r)?);
            }
            Event::Eof => return Ok(parser.finish()),
            // Processing instructions are InDesign special characters, such
            // as <?ACE 18?> for the page number: layout, not text.
            _ => {}
        }
    }
}

/// What to undo when an element closes.
enum Frame {
    Plain,
    /// Content inside is left out (notes, deleted text, anchored frames).
    Skip,
    Content,
    Footnote,
    Table,
    Cell,
}

/// A footnote or table cell being read.
struct Container {
    kind: ParagraphKind,
    text: String,
    paragraphs: Vec<String>,
    /// Column and row, for table cells.
    cell: (usize, usize),
}

impl Container {
    fn new(kind: ParagraphKind, cell: (usize, usize)) -> Self {
        Self {
            kind,
            text: String::new(),
            paragraphs: Vec::new(),
            cell,
        }
    }

    fn into_paragraphs(mut self) -> Vec<String> {
        self.paragraphs.push(self.text);
        self.paragraphs
    }
}

struct Cell {
    column: usize,
    row: usize,
    paragraphs: Vec<String>,
}

#[derive(Default)]
struct Parser {
    id: Option<String>,
    paragraphs: Vec<Paragraph>,
    anchored: Vec<String>,
    /// Text of the body paragraph being read.
    body: String,
    /// InDesign's index of that paragraph in the story, counting empty ones.
    body_index: usize,
    /// Footnote and table paragraphs anchored in that paragraph.
    pending: Vec<Paragraph>,
    containers: Vec<Container>,
    tables: Vec<Vec<Cell>>,
    stack: Vec<Frame>,
    skip_depth: usize,
    content_depth: usize,
}

impl Parser {
    fn collecting(&self) -> bool {
        self.content_depth > 0 && self.skip_depth == 0
    }

    fn open(&mut self, e: &BytesStart<'_>) -> Result<Frame, String> {
        let frame = match e.name().as_ref() {
            b"Story" => {
                if self.id.is_none() {
                    self.id = attr(e, "Self")?;
                }
                Frame::Plain
            }
            b"Note" | b"Properties" | b"HiddenText" => Frame::Skip,
            b"Change" => {
                if attr(e, "ChangeType")?.as_deref() == Some("DeletedText") {
                    Frame::Skip
                } else {
                    Frame::Plain
                }
            }
            b"TextFrame" => {
                if self.skip_depth == 0 {
                    if let Some(story) = attr(e, "ParentStory")? {
                        self.anchored.push(story);
                    }
                }
                Frame::Skip
            }
            _ if self.skip_depth > 0 => Frame::Plain,
            b"Content" => Frame::Content,
            b"Br" => {
                self.paragraph_break();
                Frame::Plain
            }
            b"Footnote" => {
                self.containers.push(Container::new(ParagraphKind::Footnote, (0, 0)));
                Frame::Footnote
            }
            b"Table" => {
                self.tables.push(Vec::new());
                Frame::Table
            }
            b"Cell" => {
                let cell = cell_position(attr(e, "Name")?.as_deref());
                self.containers.push(Container::new(ParagraphKind::TableCell, cell));
                Frame::Cell
            }
            b"TextVariableInstance" => {
                if let Some(text) = attr(e, "ResultText")? {
                    self.push_text(&text);
                }
                Frame::Plain
            }
            _ => Frame::Plain,
        };
        match frame {
            Frame::Skip => self.skip_depth += 1,
            Frame::Content => self.content_depth += 1,
            _ => {}
        }
        Ok(frame)
    }

    fn close(&mut self, frame: Frame) {
        match frame {
            Frame::Plain => {}
            Frame::Skip => self.skip_depth -= 1,
            Frame::Content => self.content_depth -= 1,
            Frame::Footnote => {
                if let Some(container) = self.containers.pop() {
                    let kind = container.kind;
                    for text in container.into_paragraphs() {
                        self.add_pending(&text, kind);
                    }
                }
            }
            Frame::Cell => {
                if let Some(container) = self.containers.pop() {
                    let (column, row) = container.cell;
                    let paragraphs = container.into_paragraphs();
                    if let Some(table) = self.tables.last_mut() {
                        table.push(Cell {
                            column,
                            row,
                            paragraphs,
                        });
                    }
                }
            }
            Frame::Table => {
                if let Some(mut cells) = self.tables.pop() {
                    cells.sort_by_key(|cell| (cell.row, cell.column));
                    for cell in cells {
                        for text in cell.paragraphs {
                            self.add_pending(&text, ParagraphKind::TableCell);
                        }
                    }
                }
            }
        }
    }

    fn push_text(&mut self, text: &str) {
        if self.skip_depth > 0 {
            return;
        }
        match self.containers.last_mut() {
            Some(container) => container.text.push_str(text),
            None => self.body.push_str(text),
        }
    }

    fn paragraph_break(&mut self) {
        match self.containers.last_mut() {
            Some(container) => {
                let text = std::mem::take(&mut container.text);
                container.paragraphs.push(text);
            }
            None => self.finish_body_paragraph(),
        }
    }

    fn add_pending(&mut self, raw: &str, kind: ParagraphKind) {
        let text = canonical_paragraph(raw);
        if !text.is_empty() {
            self.pending.push(Paragraph {
                text,
                source_index: self.body_index,
                page: None,
                kind,
            });
        }
    }

    fn finish_body_paragraph(&mut self) {
        let text = canonical_paragraph(&std::mem::take(&mut self.body));
        if !text.is_empty() {
            self.paragraphs.push(Paragraph::body(text, self.body_index));
        }
        self.paragraphs.append(&mut self.pending);
        self.body_index += 1;
    }

    fn finish(mut self) -> Option<StoryText> {
        let id = self.id.take()?;
        // The story's last paragraph has no break after it.
        if !self.body.is_empty() || !self.pending.is_empty() {
            self.finish_body_paragraph();
        }
        Some(StoryText {
            id,
            paragraphs: self.paragraphs,
            anchored: self.anchored,
        })
    }
}

/// A cell's `Name`, "column:row", as (column, row).
fn cell_position(name: Option<&str>) -> (usize, usize) {
    let parse = |s: &str| s.trim().parse::<usize>().unwrap_or(0);
    match name.and_then(|n| n.split_once(':')) {
        Some((column, row)) => (parse(column), parse(row)),
        None => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn story(inner: &str) -> StoryText {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Story xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="20.0">
<Story Self="u1" TrackChanges="false"><StoryPreference OpticalMarginAlignment="false"/>{inner}</Story>
</idPkg:Story>"#
        );
        parse(&xml).unwrap().expect("a story")
    }

    fn texts(story: &StoryText) -> Vec<&str> {
        story.paragraphs.iter().map(|p| p.text.as_str()).collect()
    }

    #[test]
    fn reads_paragraphs_across_style_ranges() {
        let s = story(
            r#"<ParagraphStyleRange AppliedParagraphStyle="ParagraphStyle/Heading">
<CharacterStyleRange><Content>Rozdział </Content></CharacterStyleRange>
<CharacterStyleRange FontStyle="Bold"><Content>pierwszy</Content><Br/></CharacterStyleRange>
</ParagraphStyleRange>
<ParagraphStyleRange AppliedParagraphStyle="ParagraphStyle/Body">
<CharacterStyleRange><Properties><Leading type="unit">14</Leading></Properties>
<Content>Było to w</Content><Content>&#xA0;roku 1834.</Content></CharacterStyleRange>
</ParagraphStyleRange>"#,
        );
        assert_eq!(s.id, "u1");
        assert_eq!(texts(&s), ["Rozdział pierwszy", "Było to w roku 1834."]);
    }

    #[test]
    fn deleted_paragraph_break_joins_paragraphs() {
        let s = story(
            r#"<ParagraphStyleRange><CharacterStyleRange>
<Content>Jeden</Content><Change ChangeType="DeletedText"><Br/></Change><Content> akapit.</Content>
</CharacterStyleRange></ParagraphStyleRange>"#,
        );
        assert_eq!(texts(&s), ["Jeden akapit."]);
    }

    #[test]
    fn soft_hyphens_and_odd_spaces_disappear() {
        let s = story(
            "<ParagraphStyleRange><CharacterStyleRange><Content>roz\u{AD}dział\u{2003}\tdrugi\u{200B}</Content></CharacterStyleRange></ParagraphStyleRange>",
        );
        assert_eq!(texts(&s), ["rozdział drugi"]);
    }

    #[test]
    fn part_without_a_story_gives_none() {
        assert!(parse("<idPkg:Story/>").unwrap().is_none());
    }

    #[test]
    fn cell_names_are_column_then_row() {
        assert_eq!(cell_position(Some("3:7")), (3, 7));
        assert_eq!(cell_position(None), (0, 0));
    }
}
