//! Reading a version's text from an IDML package or an InDesign document.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use bookworm_core::pagemap::PageMap;
use bookworm_core::{Extractor, ExtractorKind, TextModel};
use bookworm_idml::{looks_like_idml, read_idml};

pub struct Loaded {
    pub model: TextModel,
    /// Converter warnings, for InDesign documents.
    pub warnings: Vec<String>,
}

/// Reads the text of an .idml, .indd or .indt file, judged by its content.
pub fn load_text(path: &Path) -> Result<Loaded> {
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    text_from_bytes(&bytes, &file_name(path)).with_context(|| format!("cannot read the text of {}", path.display()))
}

pub fn text_from_bytes(bytes: &[u8], name: &str) -> Result<Loaded> {
    if looks_like_idml(bytes) {
        let model = read_idml(bytes, Extractor::new(ExtractorKind::Idml, ""))?;
        return Ok(Loaded {
            model,
            warnings: Vec::new(),
        });
    }
    if bookworm_convert::looks_like_indd(bytes) {
        let converted = bookworm_convert::convert(bytes, name)?;
        let model =
            read_idml(&converted.idml, bookworm_convert::extractor()).context("cannot read the converter's IDML")?;
        return Ok(Loaded {
            model,
            warnings: converted.warnings,
        });
    }
    bail!("neither an IDML package nor an InDesign document")
}

/// Gives the model's paragraphs pages from a page map file, if one is named.
pub fn apply_page_map(model: &mut TextModel, page_map: Option<&Path>) -> Result<()> {
    let Some(path) = page_map else {
        return Ok(());
    };
    let text = fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let map = PageMap::from_json(&text)
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("bad page map {}", path.display()))?;
    map.apply(model);
    Ok(())
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

pub fn print_warnings(warnings: &[String]) {
    const SHOWN: usize = 10;
    for warning in warnings.iter().take(SHOWN) {
        eprintln!("warning: {warning}");
    }
    if warnings.len() > SHOWN {
        eprintln!("… and {} more warnings", warnings.len() - SHOWN);
    }
}
