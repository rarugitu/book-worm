//! Builds small IDML packages for tests and spikes.
//!
//! The packages hold what BookWorm's reader looks at: the design map,
//! stories, spreads with pages and text frames, and master spreads.
//! InDesign needs more parts (styles, fonts, preferences) to open a file,
//! so these are test data, not documents.

use std::collections::HashMap;
use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const MIMETYPE: &str = "application/vnd.adobe.indesign-idml-package";
const PACKAGING_NS: &str = "http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging";
/// Page size: US Letter, in points.
const PAGE_WIDTH: f64 = 612.0;
const PAGE_HEIGHT: f64 = 792.0;
/// Text frame size, in points.
const FRAME_WIDTH: f64 = 200.0;
const FRAME_HEIGHT: f64 = 100.0;

#[derive(Debug, Default, Clone)]
pub struct IdmlBuilder {
    pages: Vec<String>,
    stories: Vec<(String, String)>,
    frames: Vec<Frame>,
}

#[derive(Debug, Clone)]
struct Frame {
    story: String,
    /// `None` for the master spread.
    page: Option<usize>,
    top: f64,
    left: f64,
}

impl IdmlBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a page on a spread of its own and returns its index.
    pub fn page(&mut self, name: &str) -> usize {
        self.pages.push(name.to_string());
        self.pages.len() - 1
    }

    /// Adds a story made of plain paragraphs.
    pub fn story(&mut self, id: &str, paragraphs: &[&str]) -> &mut Self {
        self.story_xml(id, &paragraphs_xml(paragraphs))
    }

    /// Adds a story from raw XML: the children of its `<Story>` element.
    pub fn story_xml(&mut self, id: &str, inner: &str) -> &mut Self {
        self.stories.push((id.to_string(), inner.to_string()));
        self
    }

    /// Adds a text frame for a story; a story's later frames continue its
    /// thread. `top` and `left` are in points from the page's corner.
    pub fn frame(&mut self, story: &str, page: usize, top: f64, left: f64) -> &mut Self {
        self.frames.push(Frame {
            story: story.to_string(),
            page: Some(page),
            top,
            left,
        });
        self
    }

    /// Adds a text frame for a story on the master spread.
    pub fn master_frame(&mut self, story: &str) -> &mut Self {
        self.frames.push(Frame {
            story: story.to_string(),
            page: None,
            top: 20.0,
            left: 20.0,
        });
        self
    }

    /// The IDML package.
    pub fn build(&self) -> Vec<u8> {
        let mut parts: Vec<(String, String)> = Vec::new();
        let story_list: Vec<&str> = self.stories.iter().map(|(id, _)| id.as_str()).collect();

        // Text frames, threaded per story.
        let mut previous: HashMap<&str, String> = HashMap::new();
        let mut page_frames: Vec<Vec<String>> = vec![Vec::new(); self.pages.len()];
        let mut master_frames: Vec<String> = Vec::new();
        for (index, frame) in self.frames.iter().enumerate() {
            let id = format!("tf{index}");
            let previous_frame = previous
                .insert(&frame.story, id.clone())
                .unwrap_or_else(|| "n".to_string());
            let xml = text_frame_xml(&id, &frame.story, &previous_frame, frame.top, frame.left);
            match frame.page.and_then(|p| page_frames.get_mut(p)) {
                Some(frames) => frames.push(xml),
                None => master_frames.push(xml),
            }
        }

        let mut designmap = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<?aid style="50" type="document" readerVersion="6.0" featureSet="257" product="20.0(32)" ?>
<Document xmlns:idPkg="{PACKAGING_NS}" DOMVersion="20.0" Self="d" StoryList="{}" Name="synthetic.indd">
"#,
            escape(&story_list.join(" "))
        );
        if !master_frames.is_empty() {
            designmap.push_str("<idPkg:MasterSpread src=\"MasterSpreads/MasterSpread_m1.xml\"/>\n");
            parts.push((
                "MasterSpreads/MasterSpread_m1.xml".to_string(),
                spread_xml("MasterSpread", "m1", "A", &master_frames),
            ));
        }
        for (index, name) in self.pages.iter().enumerate() {
            let path = format!("Spreads/Spread_s{index}.xml");
            designmap.push_str(&format!("<idPkg:Spread src=\"{path}\"/>\n"));
            parts.push((
                path,
                spread_xml("Spread", &format!("s{index}"), name, &page_frames[index]),
            ));
        }
        for (id, inner) in &self.stories {
            let path = format!("Stories/Story_{id}.xml");
            designmap.push_str(&format!("<idPkg:Story src=\"{}\"/>\n", escape(&path)));
            parts.push((path, story_xml(id, inner)));
        }
        designmap.push_str("</Document>\n");
        parts.insert(0, ("designmap.xml".to_string(), designmap));

        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("mimetype", stored).expect("in-memory ZIP");
        zip.write_all(MIMETYPE.as_bytes()).expect("in-memory ZIP");
        for (path, text) in parts {
            zip.start_file(path, deflated).expect("in-memory ZIP");
            zip.write_all(text.as_bytes()).expect("in-memory ZIP");
        }
        zip.finish().expect("in-memory ZIP").into_inner()
    }

    /// A ZIP file holding only the IDML mimetype: no design map.
    pub fn empty_zip() -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("mimetype", stored).expect("in-memory ZIP");
        zip.write_all(MIMETYPE.as_bytes()).expect("in-memory ZIP");
        zip.finish().expect("in-memory ZIP").into_inner()
    }
}

/// Story XML for plain paragraphs: one paragraph style range, with `<Br/>`
/// between paragraphs.
pub fn paragraphs_xml(paragraphs: &[&str]) -> String {
    let mut xml = String::from(
        "<ParagraphStyleRange AppliedParagraphStyle=\"ParagraphStyle/$ID/NormalParagraphStyle\">\n\
         <CharacterStyleRange AppliedCharacterStyle=\"CharacterStyle/$ID/[No character style]\">\n",
    );
    for (i, paragraph) in paragraphs.iter().enumerate() {
        if i > 0 {
            xml.push_str("<Br/>\n");
        }
        if !paragraph.is_empty() {
            xml.push_str(&format!("<Content>{}</Content>\n", escape(paragraph)));
        }
    }
    xml.push_str("</CharacterStyleRange>\n</ParagraphStyleRange>\n");
    xml
}

/// Escapes text for XML content and attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn story_xml(id: &str, inner: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Story xmlns:idPkg="{PACKAGING_NS}" DOMVersion="20.0">
<Story Self="{}" AppliedTOCStyle="n" TrackChanges="false" StoryTitle="$ID/" AppliedNamedGrid="n">
<StoryPreference OpticalMarginAlignment="false" OpticalMarginSize="12" FrameType="TextFrameType" StoryOrientation="Horizontal" StoryDirection="LeftToRightDirection"/>
{inner}</Story>
</idPkg:Story>
"#,
        escape(id)
    )
}

fn spread_xml(element: &str, id: &str, page_name: &str, frames: &[String]) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:{element} xmlns:idPkg="{PACKAGING_NS}" DOMVersion="20.0">
<{element} Self="{id}" PageCount="1" ItemTransform="1 0 0 1 0 0">
<Page Self="{id}p" Name="{}" GeometricBounds="0 0 {PAGE_HEIGHT} {PAGE_WIDTH}" ItemTransform="1 0 0 1 0 0"/>
{}</{element}>
</idPkg:{element}>
"#,
        escape(page_name),
        frames.concat()
    )
}

fn text_frame_xml(id: &str, story: &str, previous: &str, top: f64, left: f64) -> String {
    let anchors = [
        (0.0, 0.0),
        (0.0, FRAME_HEIGHT),
        (FRAME_WIDTH, FRAME_HEIGHT),
        (FRAME_WIDTH, 0.0),
    ]
    .iter()
    .map(|(x, y)| format!("<PathPointType Anchor=\"{x} {y}\" LeftDirection=\"{x} {y}\" RightDirection=\"{x} {y}\"/>\n"))
    .collect::<String>();
    format!(
        r#"<TextFrame Self="{id}" ParentStory="{}" PreviousTextFrame="{}" NextTextFrame="n" ContentType="TextType" ItemTransform="1 0 0 1 {left} {top}">
<Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray>
{anchors}</PathPointArray></GeometryPathType></PathGeometry></Properties>
</TextFrame>
"#,
        escape(story),
        escape(previous)
    )
}
