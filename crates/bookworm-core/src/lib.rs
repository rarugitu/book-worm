//! BookWorm core: the text model, canonical text, the text diff and its
//! reports (PRD §12.4, §8.8 and §8.9).
//!
//! Everything here works on extracted text only. Reading IDML lives in
//! `bookworm-idml`, and converting `.indd` files in `bookworm-convert`.

pub mod diff;
pub mod model;
pub mod normalize;
pub mod pagemap;
pub mod quality;
pub mod report;

pub use diff::{
    Change, ChangeClass, DiffOptions, DocumentDiff, Location, Place, Segment, StoryDiff, StoryStatus, Summary,
    diff_models,
};
pub use model::{Extractor, ExtractorKind, Paragraph, ParagraphKind, Story, TextModel};
pub use report::Labels;
