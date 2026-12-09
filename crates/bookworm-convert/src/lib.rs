//! Converts InDesign documents (`.indd`) and templates (`.indt`) to IDML
//! without InDesign (PRD §8.6, CV-1 to CV-10), on the open-source
//! indd-utils library.
//!
//! BookWorm uses the converter when InDesign is not running, and to read
//! old versions again. The text it gives may differ from InDesign's own
//! export; spike S1 measures how much.

use std::panic::{AssertUnwindSafe, catch_unwind};

use bookworm_core::{Extractor, ExtractorKind};

/// The indd-utils commit BookWorm builds on. Keep in step with Cargo.toml.
pub const INDD_UTILS_REVISION: &str = "368a72e";

#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    #[error("not an InDesign document")]
    NotIndd,
    #[error("the converter could not read the document: {0}")]
    Failed(String),
    #[error("the converter stopped on an internal error: {0}")]
    Crashed(String),
}

/// A converted document.
#[derive(Debug, Clone)]
pub struct Converted {
    /// The IDML package.
    pub idml: Vec<u8>,
    /// Content the converter left out or could not convert exactly.
    pub warnings: Vec<String>,
    /// Version of the InDesign that last saved the document, such as "20.0".
    pub saved_by: Option<String>,
}

/// True when the bytes start like an InDesign document or template.
pub fn looks_like_indd(bytes: &[u8]) -> bool {
    bytes.starts_with(&indd::header::SIGNATURE)
}

/// Version of the InDesign that last saved the document, from its header.
pub fn saved_by(bytes: &[u8]) -> Option<String> {
    indd::Header::parse(bytes).ok().map(|header| header.version.to_string())
}

/// Converts an InDesign document to IDML. `name` is the document name the
/// package records, normally the file name.
///
/// A crash inside the converter becomes [`ConvertError::Crashed`] instead
/// of ending the program: BookWorm then falls back to other text sources.
pub fn convert(bytes: &[u8], name: &str) -> Result<Converted, ConvertError> {
    if !looks_like_indd(bytes) {
        return Err(ConvertError::NotIndd);
    }
    let result = catch_unwind(AssertUnwindSafe(|| indd::convert(bytes, name)));
    match result {
        Ok(Ok(conversion)) => Ok(Converted {
            idml: conversion.idml,
            warnings: conversion.warnings.iter().map(|w| w.message().to_string()).collect(),
            saved_by: saved_by(bytes),
        }),
        Ok(Err(indd::Error::NotIndd)) => Err(ConvertError::NotIndd),
        Ok(Err(error)) => Err(ConvertError::Failed(error.to_string())),
        Err(panic) => Err(ConvertError::Crashed(panic_message(panic.as_ref()))),
    }
}

/// The extractor recorded for text read from converted IDML.
pub fn extractor() -> Extractor {
    Extractor::new(
        ExtractorKind::Converter,
        format!(
            "bookworm {} + indd-utils {INDD_UTILS_REVISION}",
            env!("CARGO_PKG_VERSION")
        ),
    )
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        text.to_string()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_other_files() {
        assert!(!looks_like_indd(b"PK\x03\x04 a zip file"));
        assert!(matches!(convert(b"plain text", "x.indd"), Err(ConvertError::NotIndd)));
    }

    #[test]
    fn truncated_document_fails_cleanly() {
        let mut bytes = indd::header::SIGNATURE.to_vec();
        bytes.extend_from_slice(b"DOCUMENT");
        assert!(matches!(
            convert(&bytes, "short.indd"),
            Err(ConvertError::Failed(_) | ConvertError::NotIndd)
        ));
    }

    #[test]
    fn extractor_names_both_versions() {
        let extractor = extractor();
        assert_eq!(extractor.kind, ExtractorKind::Converter);
        assert!(extractor.version.contains(INDD_UTILS_REVISION));
    }
}
