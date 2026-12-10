//! Text extraction behind one trait (engine protocol, "Text extraction";
//! FU-8, CV-8).
//!
//! A [`TextSource`] reads the text of one staged file. Sources chain with
//! [`TextChain`], so "plugin, else converter, else text pending" is one
//! value: the engine stores the file as text pending when the whole chain
//! fails.
//!
//! This crate provides the [`ConverterSource`]. The host provides the
//! plugin's source: its `extract` asks the plugin to export the staged copy
//! into the request's staging folder, blocks until the answer comes or 10
//! minutes pass, and reads the export with [`read_plugin_export`].

use std::fs;
use std::path::Path;
use std::sync::Arc;

use bookworm_core::pagemap::PageMap;
use bookworm_core::{Extractor, ExtractorKind, TextModel};
use bookworm_idml::{looks_like_idml, read_idml};
use bookworm_project::FileKind;

/// One staged file whose text is wanted.
#[derive(Debug, Clone, Copy)]
pub struct ExtractRequest<'a> {
    /// The staged copy of the file. Never the owner's file (AG-4).
    pub file: &'a Path,
    /// The file's own staging folder: it holds the staged copy and its
    /// Document fonts folder, and nothing else. The plugin writes its IDML
    /// and page map here.
    pub staging: &'a Path,
    /// The file's path in the project folder, with `/` between folders,
    /// for messages.
    pub path: &'a str,
    pub kind: FileKind,
}

/// Text read from a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Extracted {
    pub model: TextModel,
    /// What the source left out or could not read exactly, for the owner.
    pub warnings: Vec<String>,
}

/// Why a source gave no text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtractError {
    /// The source does not handle this file at all, as the plugin when it
    /// is not connected, or any source for a book. A chain moves on
    /// without a warning.
    #[error("{0}")]
    Unsupported(String),
    /// The source tried and failed. A chain moves on and keeps the message
    /// as a warning.
    #[error("{0}")]
    Failed(String),
}

/// Something that reads the text of a staged file.
///
/// The engine calls `extract` from the thread that runs the snapshot, one
/// file at a time, and waits for it. A source may block, for example on an
/// async call to the plugin run on the host's runtime: the snapshot runs
/// outside the runtime's own threads, so blocking there is safe.
pub trait TextSource: Send + Sync {
    /// A short name for messages, as "plugin" or "converter".
    fn name(&self) -> &str;

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError>;
}

impl<T: TextSource + ?Sized> TextSource for &T {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        (**self).extract(request)
    }
}

impl<T: TextSource + ?Sized> TextSource for Box<T> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        (**self).extract(request)
    }
}

impl<T: TextSource + ?Sized> TextSource for Arc<T> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        (**self).extract(request)
    }
}

/// Sources tried in order until one gives text.
///
/// A source that fails leaves a warning, "plugin: <why>", on the text the
/// next one gives, so the owner sees why the fallback was used. When every
/// source fails, the chain fails with all their messages.
#[derive(Default)]
pub struct TextChain {
    sources: Vec<Box<dyn TextSource>>,
}

impl TextChain {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a source after the ones already in the chain.
    pub fn then(mut self, source: impl TextSource + 'static) -> Self {
        self.sources.push(Box::new(source));
        self
    }

    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

impl TextSource for TextChain {
    fn name(&self) -> &str {
        "chain"
    }

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        let mut failures = Vec::new();
        for source in &self.sources {
            match source.extract(request) {
                Ok(mut extracted) => {
                    if !failures.is_empty() {
                        failures.append(&mut extracted.warnings);
                        extracted.warnings = failures;
                    }
                    return Ok(extracted);
                }
                Err(ExtractError::Unsupported(_)) => {}
                Err(ExtractError::Failed(message)) => failures.push(format!("{}: {message}", source.name())),
            }
        }
        if failures.is_empty() {
            Err(ExtractError::Unsupported(format!(
                "no text source reads {} files",
                kind_name(request.kind)
            )))
        } else {
            Err(ExtractError::Failed(failures.join("; ")))
        }
    }
}

/// A source that never gives text: every file is stored as text pending.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoText;

impl TextSource for NoText {
    fn name(&self) -> &str {
        "none"
    }

    fn extract(&self, _request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        Err(ExtractError::Unsupported("no text source is set up".to_string()))
    }
}

/// BookWorm's converter, without InDesign: it reads `.indd` and `.indt`
/// files (extractor `converter`). An IDML package is read directly
/// (extractor `idml`). Books are not read.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConverterSource;

impl ConverterSource {
    /// Reads the text of a document's bytes, judged by their content.
    /// `name` is the document's file name, which the converter records.
    pub fn extract_bytes(&self, bytes: &[u8], name: &str) -> Result<Extracted, ExtractError> {
        if looks_like_idml(bytes) {
            let model = read_idml(bytes, Extractor::new(ExtractorKind::Idml, ""))
                .map_err(|e| ExtractError::Failed(format!("cannot read the IDML package: {e}")))?;
            return Ok(Extracted {
                model,
                warnings: Vec::new(),
            });
        }
        if !bookworm_convert::looks_like_indd(bytes) {
            return Err(ExtractError::Failed(
                "neither an InDesign document nor an IDML package".to_string(),
            ));
        }
        let converted = bookworm_convert::convert(bytes, name).map_err(|e| ExtractError::Failed(e.to_string()))?;
        let model = read_idml(&converted.idml, bookworm_convert::extractor())
            .map_err(|e| ExtractError::Failed(format!("cannot read the converter's IDML: {e}")))?;
        Ok(Extracted {
            model,
            warnings: converted.warnings,
        })
    }
}

impl TextSource for ConverterSource {
    fn name(&self) -> &str {
        "converter"
    }

    fn extract(&self, request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
        if request.kind == FileKind::Book {
            return Err(ExtractError::Unsupported(
                "the converter does not read books yet".to_string(),
            ));
        }
        let bytes = fs::read(request.file)
            .map_err(|e| ExtractError::Failed(format!("cannot read {}: {e}", request.file.display())))?;
        let name = request
            .file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.extract_bytes(&bytes, &name)
    }
}

/// Reads what the plugin exported: its IDML package and, if it wrote one,
/// its page map (format `bookworm.pagemap/1`). `indesign` is InDesign's
/// version, which names the extractor.
pub fn read_plugin_export(idml: &Path, page_map: Option<&Path>, indesign: &str) -> Result<Extracted, ExtractError> {
    let bytes = fs::read(idml).map_err(|e| ExtractError::Failed(format!("cannot read the plugin's export: {e}")))?;
    let mut model = read_idml(&bytes, Extractor::new(ExtractorKind::Plugin, indesign))
        .map_err(|e| ExtractError::Failed(format!("cannot read the plugin's IDML: {e}")))?;
    if let Some(path) = page_map {
        let text = fs::read_to_string(path)
            .map_err(|e| ExtractError::Failed(format!("cannot read the plugin's page map: {e}")))?;
        let map = PageMap::from_json(&text)
            .map_err(|e| ExtractError::Failed(format!("bad page map from the plugin: {e}")))?;
        map.apply(&mut model);
    }
    Ok(Extracted {
        model,
        warnings: Vec::new(),
    })
}

fn kind_name(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Document => "document",
        FileKind::Template => "template",
        FileKind::Book => "book",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookworm_idml::synthetic::IdmlBuilder;

    fn sample_idml() -> Vec<u8> {
        let mut builder = IdmlBuilder::new();
        let page = builder.page("1");
        builder
            .story("u100", &["Ala ma kota.", "Kot ma Alę."])
            .frame("u100", page, 50.0, 50.0);
        builder.build()
    }

    fn request<'a>(file: &'a Path, staging: &'a Path, kind: FileKind) -> ExtractRequest<'a> {
        ExtractRequest {
            file,
            staging,
            path: "Chapters/01.indd",
            kind,
        }
    }

    struct Fixed(&'static str, Result<&'static str, ExtractError>);

    impl TextSource for Fixed {
        fn name(&self) -> &str {
            self.0
        }

        fn extract(&self, _request: &ExtractRequest<'_>) -> Result<Extracted, ExtractError> {
            let text = self.1.clone()?;
            let model: TextModel = serde_json::from_value(serde_json::json!({
                "extractor": {"kind": "plugin", "version": "21.0"},
                "stories": [{"id": "u1", "paragraphs": [{"text": text, "source_index": 0}]}],
            }))
            .expect("model");
            Ok(Extracted {
                model,
                warnings: vec![format!("{} warning", self.0)],
            })
        }
    }

    #[test]
    fn the_converter_source_reads_idml_directly() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("chapter.indd");
        fs::write(&file, sample_idml()).expect("write");
        let extracted = ConverterSource
            .extract(&request(&file, dir.path(), FileKind::Document))
            .expect("text");
        assert_eq!(extracted.model.extractor.kind, ExtractorKind::Idml);
        assert_eq!(extracted.model.stories.len(), 1);
        let texts: Vec<&str> = extracted.model.stories[0]
            .paragraphs
            .iter()
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(texts, ["Ala ma kota.", "Kot ma Alę."]);
    }

    #[test]
    fn the_converter_source_fails_on_other_bytes_and_skips_books() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("chapter.indd");
        fs::write(&file, b"not a document").expect("write");
        let error = ConverterSource
            .extract(&request(&file, dir.path(), FileKind::Document))
            .expect_err("no text");
        assert!(matches!(error, ExtractError::Failed(_)), "{error}");
        let error = ConverterSource
            .extract(&request(&file, dir.path(), FileKind::Book))
            .expect_err("no text");
        assert!(matches!(error, ExtractError::Unsupported(_)), "{error}");
        let missing = dir.path().join("missing.indd");
        let error = ConverterSource
            .extract(&request(&missing, dir.path(), FileKind::Template))
            .expect_err("no file");
        assert!(matches!(error, ExtractError::Failed(_)), "{error}");
    }

    #[test]
    fn chains_fall_back_and_keep_the_reasons() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("a.indd");
        let req = request(&file, dir.path(), FileKind::Document);

        let chain = TextChain::new()
            .then(Fixed("plugin", Err(ExtractError::Unsupported("not connected".into()))))
            .then(Fixed("converter", Ok("Tekst.")));
        let extracted = chain.extract(&req).expect("text");
        assert_eq!(extracted.model.stories[0].paragraphs[0].text, "Tekst.");
        assert_eq!(extracted.warnings, ["converter warning"]);

        let chain = TextChain::new()
            .then(Fixed(
                "plugin",
                Err(ExtractError::Failed("InDesign did not answer".into())),
            ))
            .then(Fixed("converter", Ok("Tekst.")));
        let extracted = chain.extract(&req).expect("text");
        assert_eq!(
            extracted.warnings,
            ["plugin: InDesign did not answer", "converter warning"]
        );

        let chain = TextChain::new()
            .then(Fixed("plugin", Err(ExtractError::Failed("timed out".into()))))
            .then(Fixed("converter", Err(ExtractError::Failed("unknown format".into()))));
        assert_eq!(
            chain.extract(&req),
            Err(ExtractError::Failed(
                "plugin: timed out; converter: unknown format".into()
            ))
        );

        let chain = TextChain::new().then(NoText);
        assert!(matches!(chain.extract(&req), Err(ExtractError::Unsupported(_))));
        assert!(matches!(
            TextChain::new().extract(&req),
            Err(ExtractError::Unsupported(_))
        ));
        assert_eq!(TextChain::new().then(NoText).len(), 1);

        // Shared and borrowed sources chain too.
        let shared: Arc<dyn TextSource> = Arc::new(ConverterSource);
        let chain = TextChain::new()
            .then(shared)
            .then(Box::new(NoText) as Box<dyn TextSource>);
        assert_eq!(chain.len(), 2);
    }

    #[test]
    fn plugin_exports_carry_the_plugin_extractor_and_pages() {
        let dir = tempfile::tempdir().expect("temp dir");
        let idml = dir.path().join("export.idml");
        fs::write(&idml, sample_idml()).expect("write");
        let extracted = read_plugin_export(&idml, None, "21.2").expect("text");
        assert_eq!(extracted.model.extractor, Extractor::new(ExtractorKind::Plugin, "21.2"));
        let map = dir.path().join("pagemap.json");
        let page_map = serde_json::json!({
            "format": "bookworm.pagemap/1",
            "stories": {"u100": {
                "paragraphStarts": [0, 13],
                "frames": [
                    {"frame": "tf1", "page": "7", "start": 0, "end": 12},
                    {"frame": "tf2", "page": "8", "start": 13, "end": 24},
                ],
            }},
        });
        fs::write(&map, page_map.to_string()).expect("write");
        let extracted = read_plugin_export(&idml, Some(&map), "21.2").expect("text");
        let pages: Vec<Option<&str>> = extracted.model.stories[0]
            .paragraphs
            .iter()
            .map(|p| p.page.as_deref())
            .collect();
        assert_eq!(pages, [Some("7"), Some("8")]);
        fs::write(&map, "not json").expect("write");
        assert!(matches!(
            read_plugin_export(&idml, Some(&map), "21.2"),
            Err(ExtractError::Failed(_))
        ));
        assert!(read_plugin_export(&dir.path().join("missing.idml"), None, "21.2").is_err());
    }
}
