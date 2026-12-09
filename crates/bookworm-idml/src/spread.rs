//! Spread and master spread parts: where pages and text frames sit.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::xml::attr;

/// An affine transform as IDML writes it, "a b c d tx ty": a point (x, y)
/// maps to (a·x + c·y + tx, b·x + d·y + ty).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Transform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl Transform {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    pub fn parse(text: &str) -> Option<Self> {
        let values: Vec<f64> = text.split_whitespace().map(|v| v.parse().ok()).collect::<Option<_>>()?;
        match values.as_slice() {
            &[a, b, c, d, tx, ty] => Some(Self { a, b, c, d, tx, ty }),
            _ => None,
        }
    }

    /// This transform followed by `outer`.
    pub fn then(self, outer: Self) -> Self {
        Self {
            a: outer.a * self.a + outer.c * self.b,
            b: outer.b * self.a + outer.d * self.b,
            c: outer.a * self.c + outer.c * self.d,
            d: outer.b * self.c + outer.d * self.d,
            tx: outer.a * self.tx + outer.c * self.ty + outer.tx,
            ty: outer.b * self.tx + outer.d * self.ty + outer.ty,
        }
    }

    pub fn apply(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (self.a * x + self.c * y + self.tx, self.b * x + self.d * y + self.ty)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Rect {
    fn around(points: &[(f64, f64)]) -> Option<Self> {
        let (&(x, y), rest) = points.split_first()?;
        let mut rect = Rect {
            left: x,
            top: y,
            right: x,
            bottom: y,
        };
        for &(x, y) in rest {
            rect.left = rect.left.min(x);
            rect.right = rect.right.max(x);
            rect.top = rect.top.min(y);
            rect.bottom = rect.bottom.max(y);
        }
        Some(rect)
    }

    pub fn center(&self) -> (f64, f64) {
        ((self.left + self.right) / 2.0, (self.top + self.bottom) / 2.0)
    }

    /// Distance from a point to the rectangle; 0 inside it.
    fn distance(&self, (x, y): (f64, f64)) -> f64 {
        let dx = (self.left - x).max(0.0).max(x - self.right);
        let dy = (self.top - y).max(0.0).max(y - self.bottom);
        dx.hypot(dy)
    }
}

#[derive(Debug)]
pub(crate) struct PageBox {
    pub name: String,
    pub rect: Rect,
}

#[derive(Debug)]
pub(crate) struct FrameBox {
    pub story: String,
    /// The first frame of its story's thread.
    pub starts_thread: bool,
    /// Bounds in spread coordinates.
    pub rect: Rect,
}

#[derive(Debug, Default)]
pub(crate) struct Layout {
    pub pages: Vec<PageBox>,
    pub frames: Vec<FrameBox>,
}

impl Layout {
    /// The page holding a point, or the nearest page.
    pub fn page_at(&self, point: (f64, f64)) -> Option<&str> {
        self.pages
            .iter()
            .min_by(|a, b| a.rect.distance(point).total_cmp(&b.rect.distance(point)))
            .map(|page| page.name.as_str())
    }
}

/// A text frame being read: its story, transform and outline points.
struct OpenFrame {
    depth: usize,
    story: String,
    starts_thread: bool,
    transform: Transform,
    points: Vec<(f64, f64)>,
}

/// Where a text frame's own outline points sit below the frame element.
const OUTLINE_PATH: [&[u8]; 4] = [b"Properties", b"PathGeometry", b"GeometryPathType", b"PathPointArray"];

pub(crate) fn parse(xml: &str) -> Result<Layout, String> {
    let mut reader = Reader::from_str(xml);
    let mut layout = Layout::default();
    // Name and composed transform of every open element.
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut transforms: Vec<Transform> = Vec::new();
    let mut frame: Option<OpenFrame> = None;

    loop {
        let (element, empty) = match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(_) => {
                names.pop();
                transforms.pop();
                if frame.as_ref().is_some_and(|f| f.depth == names.len()) {
                    finish_frame(&mut layout, frame.take());
                }
                continue;
            }
            Event::Eof => return Ok(layout),
            _ => continue,
        };

        let outer = transforms.last().copied().unwrap_or(Transform::IDENTITY);
        let transform = match attr(&element, "ItemTransform")? {
            Some(text) => Transform::parse(&text).unwrap_or(Transform::IDENTITY).then(outer),
            None => outer,
        };
        let depth = names.len();
        match element.name().as_ref() {
            b"Page" => add_page(&mut layout, &element, transform)?,
            b"TextFrame" | b"TextPath" => {
                if let Some(story) = attr(&element, "ParentStory")? {
                    finish_frame(&mut layout, frame.take());
                    frame = Some(OpenFrame {
                        depth,
                        story,
                        starts_thread: attr(&element, "PreviousTextFrame")?.is_none_or(|p| p == "n"),
                        transform,
                        points: Vec::new(),
                    });
                }
            }
            b"PathPointType" => {
                if let Some(open) = frame.as_mut() {
                    let below_frame = names.get(open.depth + 1..).unwrap_or_default();
                    if below_frame.iter().map(Vec::as_slice).eq(OUTLINE_PATH) {
                        if let Some(anchor) = attr(&element, "Anchor")?.as_deref().and_then(point) {
                            open.points.push(open.transform.apply(anchor));
                        }
                    }
                }
            }
            _ => {}
        }

        if empty {
            if frame.as_ref().is_some_and(|f| f.depth == depth) {
                finish_frame(&mut layout, frame.take());
            }
        } else {
            names.push(element.name().as_ref().to_vec());
            transforms.push(transform);
        }
    }
}

fn add_page(layout: &mut Layout, element: &BytesStart<'_>, transform: Transform) -> Result<(), String> {
    let name = attr(element, "Name")?.unwrap_or_default();
    let bounds: Vec<f64> = attr(element, "GeometricBounds")?
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|v| v.parse().ok())
        .collect();
    if let &[top, left, bottom, right] = bounds.as_slice() {
        let corners = [(left, top), (right, top), (left, bottom), (right, bottom)].map(|p| transform.apply(p));
        if let Some(rect) = Rect::around(&corners) {
            layout.pages.push(PageBox { name, rect });
        }
    }
    Ok(())
}

fn finish_frame(layout: &mut Layout, frame: Option<OpenFrame>) {
    let Some(frame) = frame else {
        return;
    };
    let points = if frame.points.is_empty() {
        vec![frame.transform.apply((0.0, 0.0))]
    } else {
        frame.points
    };
    if let Some(rect) = Rect::around(&points) {
        layout.frames.push(FrameBox {
            story: frame.story,
            starts_thread: frame.starts_thread,
            rect,
        });
    }
}

fn point(text: &str) -> Option<(f64, f64)> {
    let mut parts = text.split_whitespace().map(|v| v.parse::<f64>());
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Ok(x)), Some(Ok(y)), None) => Some((x, y)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPREAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Spread xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="20.0">
<Spread Self="s1" PageCount="2" ItemTransform="1 0 0 1 0 0">
<Page Self="p1" Name="4" GeometricBounds="0 0 792 612" ItemTransform="1 0 0 1 -612 -396"><Properties/></Page>
<Page Self="p2" Name="5" GeometricBounds="0 0 792 612" ItemTransform="1 0 0 1 0 -396"/>
<Group Self="g1" ItemTransform="1 0 0 1 100 0">
<TextFrame Self="f1" ParentStory="u1" PreviousTextFrame="n" NextTextFrame="f2" ItemTransform="1 0 0 1 50 -300">
<Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray>
<PathPointType Anchor="0 0" LeftDirection="0 0" RightDirection="0 0"/>
<PathPointType Anchor="0 200" LeftDirection="0 200" RightDirection="0 200"/>
<PathPointType Anchor="150 200" LeftDirection="150 200" RightDirection="150 200"/>
<PathPointType Anchor="150 0" LeftDirection="150 0" RightDirection="150 0"/>
</PathPointArray></GeometryPathType></PathGeometry></Properties>
<TextWrapPreference><Properties><PathGeometry><GeometryPathType><PathPointArray>
<PathPointType Anchor="-999 -999"/>
</PathPointArray></GeometryPathType></PathGeometry></Properties></TextWrapPreference>
</TextFrame>
</Group>
<TextFrame Self="f2" ParentStory="u1" PreviousTextFrame="f1" NextTextFrame="n" ItemTransform="1 0 0 1 -500 -300"/>
</Spread>
</idPkg:Spread>"#;

    #[test]
    fn reads_pages_and_frames_in_spread_coordinates() {
        let layout = parse(SPREAD).unwrap();
        assert_eq!(layout.pages.len(), 2);
        assert_eq!(
            layout.pages[1].rect,
            Rect {
                left: 0.0,
                top: -396.0,
                right: 612.0,
                bottom: 396.0
            }
        );
        let first = &layout.frames[0];
        assert!(first.starts_thread);
        // Group (100, 0) + frame (50, -300) + outline 150 × 200, ignoring the
        // text wrap outline.
        assert_eq!(
            first.rect,
            Rect {
                left: 150.0,
                top: -300.0,
                right: 300.0,
                bottom: -100.0
            }
        );
        assert_eq!(layout.page_at(first.rect.center()), Some("5"));
        let second = &layout.frames[1];
        assert!(!second.starts_thread);
        assert_eq!(layout.page_at(second.rect.center()), Some("4"));
    }

    #[test]
    fn transforms_compose_inner_first() {
        let rotate = Transform::parse("0 1 -1 0 0 0").unwrap();
        let shift = Transform::parse("1 0 0 1 10 0").unwrap();
        assert_eq!(rotate.then(shift).apply((1.0, 0.0)), (10.0, 1.0));
        assert_eq!(shift.then(rotate).apply((1.0, 0.0)), (0.0, 11.0));
    }
}
