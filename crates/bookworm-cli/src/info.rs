//! `bookworm info`: what a file is, which InDesign saved it, and its XMP
//! metadata (PRD FU-7), without InDesign.

use std::collections::HashSet;
use std::fmt::{Display, Write as _};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use bookworm_xmp::{Source, Xmp};
use serde::Serialize;

use crate::load;

#[derive(Debug, Serialize)]
pub struct Info {
    pub file: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub bytes: u64,
    /// The InDesign version that last saved the file, from its header.
    pub saved_by: Option<String>,
    pub xmp: Option<Xmp>,
    /// Why the XMP could not be read, if it could not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xmp_error: Option<String>,
    /// The distinct paths of the placed files, as in [`Xmp::linked_files`].
    pub linked_files: Vec<String>,
}

/// The kind of file, judged by its content; `.indt` by its name too, since
/// templates are laid out like documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Indd,
    Indt,
    Idml,
    Unknown,
}

pub fn info(path: &Path) -> Result<Info> {
    let bytes = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(describe(&load::file_name(path), &bytes))
}

pub fn describe(name: &str, bytes: &[u8]) -> Info {
    let kind = if bookworm_convert::looks_like_indd(bytes) {
        let template = Path::new(name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("indt"));
        if template { Kind::Indt } else { Kind::Indd }
    } else if bookworm_idml::looks_like_idml(bytes) {
        Kind::Idml
    } else {
        Kind::Unknown
    };
    let saved_by = match kind {
        Kind::Indd | Kind::Indt => bookworm_convert::saved_by(bytes),
        Kind::Idml | Kind::Unknown => None,
    };
    let (xmp, xmp_error) = match bookworm_xmp::read(bytes) {
        Ok(xmp) => (xmp, None),
        Err(e) => (None, Some(e.to_string())),
    };
    let linked_files = xmp.as_ref().map_or_else(Vec::new, |xmp| {
        xmp.linked_files().into_iter().map(str::to_string).collect()
    });
    Info {
        file: name.to_string(),
        kind,
        bytes: bytes.len() as u64,
        saved_by,
        xmp,
        xmp_error,
        linked_files,
    }
}

/// The information as aligned lines for a terminal.
pub fn text(info: &Info) -> String {
    let mut out = String::new();
    let kind = match info.kind {
        Kind::Indd => "InDesign document (.indd)",
        Kind::Indt => "InDesign template (.indt)",
        Kind::Idml => "IDML package",
        Kind::Unknown => "not an InDesign file or IDML package",
    };
    row(&mut out, "File", &info.file);
    row(&mut out, "Type", kind);
    row(&mut out, "Size", format_args!("{} bytes", info.bytes));
    if let Some(version) = &info.saved_by {
        row(&mut out, "Saved by", format_args!("InDesign {version}"));
    }
    let xmp = match (&info.xmp, &info.xmp_error) {
        (Some(xmp), _) => xmp,
        (None, Some(error)) => {
            row(&mut out, "XMP", format_args!("unreadable: {error}"));
            return out;
        }
        (None, None) => {
            row(&mut out, "XMP", "none");
            return out;
        }
    };
    let source = match xmp.source {
        Source::Container { offset, length } => {
            format!("the document's packet, {length} bytes at byte {offset}")
        }
        Source::Idml => "META-INF/metadata.xml".to_string(),
        Source::Scan { offset, length } => {
            format!("{length} bytes at byte {offset}, a best guess: the file's structure is damaged or unknown")
        }
        Source::Packet => "the whole file".to_string(),
    };
    row(&mut out, "XMP", source);
    optional(&mut out, "Document ID", &xmp.document_id);
    optional(&mut out, "Instance ID", &xmp.instance_id);
    optional(&mut out, "Original document ID", &xmp.original_document_id);
    if let Some(derived) = &xmp.derived_from {
        let ids: Vec<String> = [("instance", &derived.instance_id), ("document", &derived.document_id)]
            .into_iter()
            .filter_map(|(what, id)| id.as_ref().map(|id| format!("{what} {id}")))
            .collect();
        if !ids.is_empty() {
            row(&mut out, "Derived from", ids.join(", "));
        }
    }
    optional(&mut out, "Created", &xmp.create_date);
    optional(&mut out, "Modified", &xmp.modify_date);
    optional(&mut out, "Metadata changed", &xmp.metadata_date);
    if let Some(tool) = &xmp.creator_tool {
        // Product names such as "CC 2014" get the version they stand for.
        let spelled_out = |version: &str| {
            tool.split(|c: char| c.is_whitespace() || c == '(' || c == ')')
                .any(|word| word == version)
        };
        match xmp.indesign_version.map(|v| v.to_string()) {
            Some(version) if !spelled_out(&version) => {
                row(&mut out, "Creator tool", format_args!("{tool}, version {version}"));
            }
            _ => row(&mut out, "Creator tool", tool),
        }
    }
    optional(&mut out, "Format", &xmp.format);
    if let Some(pages) = xmp.page_count {
        row(&mut out, "Pages", pages);
    }
    row(&mut out, "Linked files", info.linked_files.len());
    for path in &info.linked_files {
        row(&mut out, "", path);
    }
    // Entries that name a file only by its IDs, as InDesign CS did.
    let mut seen = HashSet::new();
    let unnamed: Vec<&str> = xmp
        .links
        .iter()
        .map(|link| &link.reference)
        .chain(&xmp.ingredients)
        .filter(|reference| reference.path().is_none())
        .filter_map(|reference| reference.document_id.as_deref().or(reference.instance_id.as_deref()))
        .filter(|id| seen.insert(*id))
        .collect();
    if !unnamed.is_empty() {
        row(&mut out, "Without a path", format_args!("{} (IDs only)", unnamed.len()));
        for id in unnamed {
            row(&mut out, "", id);
        }
    }
    if !xmp.links.is_empty() {
        row(&mut out, "Manifest", format_args!("{} entries", xmp.links.len()));
    }
    if !xmp.ingredients.is_empty() {
        row(
            &mut out,
            "Ingredients",
            format_args!("{} entries", xmp.ingredients.len()),
        );
    }
    out
}

fn row(out: &mut String, label: &str, value: impl Display) {
    // Writing to a String cannot fail.
    let _ = writeln!(out, "{label:<22}{value}");
}

fn optional(out: &mut String, label: &str, value: &Option<String>) {
    if let Some(value) = value {
        row(out, label, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookworm_xmp::synthetic::{self, NAMESPACES, packet};

    fn document_packet() -> String {
        packet(&format!(
            r#"<rdf:Description rdf:about="" {NAMESPACES}
 xmpMM:DocumentID="xmp.did:doc" xmpMM:InstanceID="xmp.iid:now"
 xmp:CreatorTool="Adobe InDesign 20.3 (Macintosh)" dc:format="application/x-indesign">
<xmpMM:DerivedFrom stRef:instanceID="xmp.iid:before" stRef:documentID="xmp.did:doc"/>
<xmpMM:Manifest><rdf:Bag>
 <rdf:li rdf:parseType="Resource"><stMfs:linkForm>ReferenceStream</stMfs:linkForm>
  <stMfs:reference stRef:filePath="file:///Books/cover.tif"/></rdf:li>
 <rdf:li rdf:parseType="Resource"><stMfs:linkForm>ReferenceStream</stMfs:linkForm>
  <stMfs:reference stRef:filePath="file:///Books/cover.tif"/></rdf:li>
 <rdf:li rdf:parseType="Resource"><stMfs:linkForm>ReferenceStream</stMfs:linkForm>
  <stMfs:reference stRef:documentID="adobe:docid:photoshop:old"/></rdf:li>
</rdf:Bag></xmpMM:Manifest>
</rdf:Description>"#
        ))
    }

    #[test]
    fn describes_a_document() {
        let file = synthetic::indd(20, 3, b"database", Some(document_packet().as_bytes()));
        let info = describe("chapter.indd", &file);
        assert_eq!(info.kind, Kind::Indd);
        assert_eq!(info.saved_by.as_deref(), Some("20.3"));
        assert_eq!(info.linked_files, ["file:///Books/cover.tif"]);
        let text = text(&info);
        for line in [
            "Type                  InDesign document (.indd)",
            "Saved by              InDesign 20.3",
            "Document ID           xmp.did:doc",
            "Instance ID           xmp.iid:now",
            "Derived from          instance xmp.iid:before, document xmp.did:doc",
            "Creator tool          Adobe InDesign 20.3 (Macintosh)\n",
            "Linked files          1",
            "                      file:///Books/cover.tif",
            "Without a path        1 (IDs only)",
            "                      adobe:docid:photoshop:old",
            "Manifest              3 entries",
        ] {
            assert!(text.contains(line), "missing {line:?} in\n{text}");
        }
        let json = serde_json::to_string(&info).unwrap();
        assert!(json.contains(r#""type":"indd""#), "{json}");
        assert!(json.contains(r#""instance_id":"xmp.iid:now""#), "{json}");
    }

    #[test]
    fn names_the_version_behind_a_product_name() {
        for (tool, line) in [
            (
                "Adobe InDesign CC (Macintosh)",
                "Adobe InDesign CC (Macintosh), version 9\n",
            ),
            (
                "Adobe InDesign 2025 (Windows)",
                "Adobe InDesign 2025 (Windows), version 20\n",
            ),
            ("Adobe InDesign CS2 (4.0)", "Adobe InDesign CS2 (4.0)\n"),
        ] {
            let packet = document_packet().replace("Adobe InDesign 20.3 (Macintosh)", tool);
            let file = synthetic::indd(9, 2, b"", Some(packet.as_bytes()));
            let text = text(&describe("old.indd", &file));
            assert!(text.contains(&format!("Creator tool          {line}")), "{text}");
            assert!(text.contains("Saved by              InDesign 9.2\n"), "{text}");
        }
    }

    #[test]
    fn names_templates_and_reports_missing_or_bad_xmp() {
        let file = synthetic::indd(7, 5, b"", None);
        let info = describe("layout.INDT", &file);
        assert_eq!(info.kind, Kind::Indt);
        assert!(text(&info).ends_with("XMP                   none\n"));

        let broken = document_packet().replace("</rdf:RDF>", "");
        let file = synthetic::indd(20, 3, b"", Some(broken.as_bytes()));
        let info = describe("broken.indd", &file);
        assert!(info.xmp_error.is_some());
        assert!(text(&info).contains("XMP                   unreadable: "));

        let info = describe("notes.txt", b"plain text");
        assert_eq!(info.kind, Kind::Unknown);
        assert_eq!(info.saved_by, None);
    }
}
