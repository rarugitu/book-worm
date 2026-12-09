//! Reads the XMP metadata embedded in InDesign documents (`.indd`),
//! templates (`.indt`) and IDML packages, without InDesign (PRD FU-7).
//!
//! BookWorm uses it to know a file across renames, moves and Save As
//! copies (PR-5, PR-8): the document ID stays with a document, the instance
//! ID changes at every save, and `xmpMM:DerivedFrom` points from a copy to
//! its source. The instance ID is also a cheap first check for change
//! (PRD §12.2). The linked-file list and the InDesign version come along.
//!
//! The input is untrusted: packets are capped at [`MAX_PACKET_BYTES`],
//! nesting and element counts are limited, and damage gives an error or
//! "no XMP", never a panic. [`read`] explains how the document's own packet
//! is told apart from the packets of placed images.

mod rdf;
mod scan;
pub mod synthetic;
mod version;

use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde::{Deserialize, Serialize};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::rdf::{Name, Value};
pub use crate::version::InDesignVersion;

/// Largest packet read. Real packets run from a few to a few hundred
/// kilobytes; the limit stops a crafted file from exhausting memory.
pub const MAX_PACKET_BYTES: usize = 16 * 1024 * 1024;

const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const XMP_MM: &str = "http://ns.adobe.com/xap/1.0/mm/";
const ST_REF: &str = "http://ns.adobe.com/xap/1.0/sType/ResourceRef#";
const ST_MFS: &str = "http://ns.adobe.com/xap/1.0/sType/ManifestItem#";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const XMP_TPG: &str = "http://ns.adobe.com/xap/1.0/t/pg/";

/// The properties read; everything else in a packet is skipped.
const WANTED: [(&str, &str); 12] = [
    (XMP_MM, "DocumentID"),
    (XMP_MM, "InstanceID"),
    (XMP_MM, "OriginalDocumentID"),
    (XMP_MM, "DerivedFrom"),
    (XMP_MM, "Manifest"),
    (XMP_MM, "Ingredients"),
    (XMP, "CreateDate"),
    (XMP, "ModifyDate"),
    (XMP, "MetadataDate"),
    (XMP, "CreatorTool"),
    (DC, "format"),
    (XMP_TPG, "NPages"),
];

/// The namespaces of the properties and struct fields read.
const KNOWN_NAMESPACES: [&str; 6] = [XMP, XMP_MM, ST_REF, ST_MFS, DC, XMP_TPG];

/// The MIME type InDesign gives its documents and templates.
const INDESIGN_FORMAT: &str = "application/x-indesign";

const IDML_METADATA: &str = "META-INF/metadata.xml";

#[derive(Debug, thiserror::Error)]
pub enum XmpError {
    #[error("the XMP packet is {size} bytes; BookWorm reads at most {limit}")]
    TooLarge { size: u64, limit: usize },
    #[error("the XMP packet is damaged: {0}")]
    Malformed(String),
    #[error("cannot read the IDML package: {0}")]
    Idml(String),
}

/// The document's XMP metadata. Dates are kept as written, such as
/// `2025-06-28T12:42:54-04:00`, so nothing is lost to time zones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Xmp {
    /// Where the packet was found, which says how far to trust it.
    pub source: Source,
    /// `xmpMM:DocumentID`: the same for every version of a document. Save
    /// As usually gives the copy a new one.
    pub document_id: Option<String>,
    /// `xmpMM:InstanceID`: new at every save. Files from InDesign CS (3.0)
    /// have none.
    pub instance_id: Option<String>,
    /// `xmpMM:OriginalDocumentID`: the document ID of the first version,
    /// kept through Save As.
    pub original_document_id: Option<String>,
    /// `xmpMM:DerivedFrom`: the version this one was saved from.
    pub derived_from: Option<ResourceRef>,
    /// `xmp:CreateDate`.
    pub create_date: Option<String>,
    /// `xmp:ModifyDate`.
    pub modify_date: Option<String>,
    /// `xmp:MetadataDate`: when the metadata last changed.
    pub metadata_date: Option<String>,
    /// `xmp:CreatorTool`, such as "Adobe InDesign 20.3 (Macintosh)".
    pub creator_tool: Option<String>,
    /// The InDesign version `creator_tool` names.
    pub indesign_version: Option<InDesignVersion>,
    /// `dc:format`: `application/x-indesign` for documents and templates.
    pub format: Option<String>,
    /// `xmpTPg:NPages`. InDesign does not always write it.
    pub page_count: Option<u32>,
    /// `xmpMM:Manifest`: one entry per placed file, in the packet's order.
    /// A file placed several times appears several times.
    pub links: Vec<Link>,
    /// `xmpMM:Ingredients`, which newer InDesign versions write beside the
    /// manifest, with the file paths.
    pub ingredients: Vec<ResourceRef>,
}

/// Where a packet was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// The XMP object InDesign keeps after the database pages of an `.indd`
    /// or `.indt` file: the document's own packet.
    Container { offset: usize, length: usize },
    /// `META-INF/metadata.xml` in an IDML package.
    Idml,
    /// Found by its markers in a damaged or unknown file. A best guess: it
    /// may be an older copy InDesign kept, with an earlier instance ID.
    Scan { offset: usize, length: usize },
    /// The bytes given to [`parse_packet`].
    Packet,
}

/// An `stRef` resource reference: a file and the version of it meant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_document_id: Option<String>,
    /// `stRef:filePath`, often a `file://` URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    /// `stRef:lastURL`, where older InDesign versions put the path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modify_date: Option<String>,
    /// `stRef:linkForm`, such as `ReferenceStream`, in ingredients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_form: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendition_class: Option<String>,
}

impl ResourceRef {
    /// Where the file was: its path, or its last URL when it has no path.
    pub fn path(&self) -> Option<&str> {
        self.file_path.as_deref().or(self.last_url.as_deref())
    }

    fn from_value(value: &Value) -> Option<Self> {
        if !matches!(value, Value::Struct(_)) {
            return None;
        }
        let text = |local: &str| value.field(ST_REF, local).and_then(Value::text).map(str::to_string);
        Some(Self {
            instance_id: text("instanceID"),
            document_id: text("documentID"),
            original_document_id: text("originalDocumentID"),
            file_path: text("filePath"),
            last_url: text("lastURL"),
            last_modify_date: text("lastModifyDate"),
            link_form: text("linkForm"),
            rendition_class: text("renditionClass"),
        })
    }
}

/// One entry of `xmpMM:Manifest`: a file placed in the document.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// `stMfs:linkForm`: `ReferenceStream` for a linked file,
    /// `EmbedByReference` for one embedded in the document.
    pub link_form: Option<String>,
    /// `stMfs:reference`.
    pub reference: ResourceRef,
}

impl Xmp {
    /// The distinct paths of the placed files, from the manifest and then
    /// the ingredients, in first-seen order. Entries without a path are
    /// left out; [`Xmp::links`] still has their IDs.
    pub fn linked_files(&self) -> Vec<&str> {
        let mut seen = HashSet::new();
        self.links
            .iter()
            .map(|link| &link.reference)
            .chain(&self.ingredients)
            .filter_map(ResourceRef::path)
            .filter(|path| seen.insert(*path))
            .collect()
    }

    /// True when the packet describes an InDesign document or template.
    /// Placed images and PDFs, even those InDesign made, have other
    /// formats.
    fn describes_indesign_document(&self) -> bool {
        self.format.as_deref().is_some_and(|format| {
            format
                .get(..INDESIGN_FORMAT.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(INDESIGN_FORMAT))
        })
    }

    fn from_properties(source: Source, properties: &[(Name, Value)]) -> Self {
        let get = |ns: &str, local: &str| {
            properties
                .iter()
                .find(|(name, _)| name.is(ns, local))
                .map(|(_, value)| value)
        };
        let text = |ns: &str, local: &str| get(ns, local).and_then(Value::text).map(str::to_string);
        let creator_tool = text(XMP, "CreatorTool");
        Self {
            source,
            document_id: text(XMP_MM, "DocumentID"),
            instance_id: text(XMP_MM, "InstanceID"),
            original_document_id: text(XMP_MM, "OriginalDocumentID"),
            derived_from: get(XMP_MM, "DerivedFrom")
                .and_then(ResourceRef::from_value)
                .filter(|reference| *reference != ResourceRef::default()),
            create_date: text(XMP, "CreateDate"),
            modify_date: text(XMP, "ModifyDate"),
            metadata_date: text(XMP, "MetadataDate"),
            indesign_version: creator_tool.as_deref().and_then(InDesignVersion::from_creator_tool),
            creator_tool,
            format: text(DC, "format"),
            page_count: text(XMP_TPG, "NPages").and_then(|n| n.parse().ok()),
            links: get(XMP_MM, "Manifest")
                .map(|manifest| manifest.items().iter().filter_map(link).collect())
                .unwrap_or_default(),
            ingredients: get(XMP_MM, "Ingredients")
                .map(|list| list.items().iter().filter_map(ResourceRef::from_value).collect())
                .unwrap_or_default(),
        }
    }
}

fn link(item: &Value) -> Option<Link> {
    if !matches!(item, Value::Struct(_)) {
        return None;
    }
    Some(Link {
        link_form: item.field(ST_MFS, "linkForm").and_then(Value::text).map(str::to_string),
        reference: item
            .field(ST_MFS, "reference")
            .and_then(ResourceRef::from_value)
            .unwrap_or_default(),
    })
}

/// Reads the XMP metadata of an `.indd` or `.indt` file, or of an IDML
/// package, judged by the bytes. `Ok(None)` means the file has no XMP of
/// its own.
///
/// A file can hold many packets: each placed image brings its own, and
/// InDesign keeps older copies of the document's metadata in its database.
/// The document's own packet is chosen by this rule:
///
/// 1. In an `.indd` or `.indt` file, it is the XMP object after the
///    database pages, which indd-utils finds. InDesign and Adobe's XMP
///    Toolkit write the document's metadata there; the other packets lie
///    inside the database pages and are never read. A file whose structure
///    is intact but has no XMP object has no XMP.
/// 2. In an IDML package, it is `META-INF/metadata.xml`.
/// 3. In a file whose structure is damaged, or that is of no known kind,
///    packets are found by their `<?xpacket begin=` and `<?xpacket end=`
///    markers, or failing those as `x:xmpmeta` elements. Only packets that
///    parse and whose `dc:format` is `application/x-indesign` count, which
///    rules out placed images and PDFs. Of those, the latest
///    `xmp:MetadataDate` wins, as in Adobe's packet scanner; on a tie, or
///    without dates, the last one in the file wins, because InDesign
///    writes the document's packet after its database. [`Source::Scan`]
///    marks the result as a best guess.
///
/// The packet chosen by rules 1 and 2 must parse: if it is damaged, the
/// result is [`XmpError::Malformed`], not another packet.
pub fn read(bytes: &[u8]) -> Result<Option<Xmp>, XmpError> {
    if bytes.starts_with(&indd::header::SIGNATURE) {
        return read_indd(bytes);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return read_idml(bytes);
    }
    Ok(scan::best(bytes))
}

/// Parses one XMP packet: with or without its `<?xpacket` markers and its
/// `x:xmpmeta` element, as in an `.xmp` sidecar file.
pub fn parse_packet(packet: &[u8]) -> Result<Xmp, XmpError> {
    parse(packet, Source::Packet)
}

fn parse(packet: &[u8], source: Source) -> Result<Xmp, XmpError> {
    if packet.len() > MAX_PACKET_BYTES {
        return Err(XmpError::TooLarge {
            size: packet.len() as u64,
            limit: MAX_PACKET_BYTES,
        });
    }
    let text = std::str::from_utf8(packet).map_err(|e| XmpError::Malformed(format!("not UTF-8 text: {e}")))?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let wanted = |name: &Name| WANTED.iter().any(|(ns, local)| name.is(ns, local));
    let properties = rdf::properties(text, &KNOWN_NAMESPACES, &wanted).map_err(XmpError::Malformed)?;
    Ok(Xmp::from_properties(source, &properties))
}

/// What indd-utils finds in an InDesign file's container.
enum Container {
    Packet { offset: usize, length: usize },
    NoPacket,
    Damaged,
}

fn read_indd(bytes: &[u8]) -> Result<Option<Xmp>, XmpError> {
    match container_packet(bytes) {
        Container::Packet { offset, length } => {
            let packet = bytes.get(offset..offset + length).unwrap_or_default();
            parse(packet, Source::Container { offset, length }).map(Some)
        }
        Container::NoPacket => Ok(None),
        Container::Damaged => Ok(scan::best(bytes)),
    }
}

fn container_packet(bytes: &[u8]) -> Container {
    // indd-utils does not panic on bad input by design; the guard keeps a
    // bug there from taking BookWorm down.
    let found = catch_unwind(AssertUnwindSafe(|| {
        indd::Container::parse(bytes).and_then(|container| container.xmp())
    }));
    match found {
        Ok(Ok(Some(packet))) => match offset_in(bytes, packet) {
            Some(offset) => Container::Packet {
                offset,
                length: packet.len(),
            },
            None => Container::Damaged,
        },
        Ok(Ok(None)) => Container::NoPacket,
        Ok(Err(_)) | Err(_) => Container::Damaged,
    }
}

/// Where `part`, a slice of `whole`, starts in it.
fn offset_in(whole: &[u8], part: &[u8]) -> Option<usize> {
    let offset = (part.as_ptr() as usize).checked_sub(whole.as_ptr() as usize)?;
    (offset.checked_add(part.len())? <= whole.len()).then_some(offset)
}

fn read_idml(bytes: &[u8]) -> Result<Option<Xmp>, XmpError> {
    let idml_error = |e: ZipError| XmpError::Idml(e.to_string());
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(idml_error)?;
    let file = match archive.by_name(IDML_METADATA) {
        Ok(file) => file,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(idml_error(e)),
    };
    let too_large = |size: u64| XmpError::TooLarge {
        size,
        limit: MAX_PACKET_BYTES,
    };
    if file.size() > MAX_PACKET_BYTES as u64 {
        return Err(too_large(file.size()));
    }
    let mut packet = Vec::new();
    file.take(MAX_PACKET_BYTES as u64 + 1)
        .read_to_end(&mut packet)
        .map_err(|e| XmpError::Idml(format!("{IDML_METADATA}: {e}")))?;
    if packet.len() > MAX_PACKET_BYTES {
        return Err(too_large(packet.len() as u64));
    }
    parse(&packet, Source::Idml).map(Some)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::synthetic::{self, NAMESPACES, packet};

    /// The document's metadata with properties as attributes, as InDesign
    /// CS2 and other old versions write it.
    fn attribute_form() -> String {
        packet(&format!(
            r#"<rdf:Description rdf:about="" {NAMESPACES}
 xmpMM:DocumentID="xmp.did:doc" xmpMM:InstanceID="xmp.iid:three" xmpMM:OriginalDocumentID="xmp.did:first"
 xmp:CreateDate="2025-06-17T19:21:23-06:00" xmp:ModifyDate="2025-06-28T12:42:54-04:00"
 xmp:MetadataDate="2025-06-28T12:42:54-04:00" xmp:CreatorTool="Adobe InDesign 20.3 (Macintosh)"
 dc:format="application/x-indesign" xmpTPg:NPages="12">
 <xmpMM:DerivedFrom stRef:instanceID="xmp.iid:two" stRef:documentID="xmp.did:first"/>
</rdf:Description>"#
        ))
    }

    /// The same metadata with properties as elements, the way current
    /// InDesign writes it, and other prefixes for the same namespaces.
    fn element_form() -> String {
        packet(
            r#"<rdf:Description rdf:about=""
 xmlns:xap="http://ns.adobe.com/xap/1.0/" xmlns:xapMM="http://ns.adobe.com/xap/1.0/mm/"
 xmlns:ref="http://ns.adobe.com/xap/1.0/sType/ResourceRef#" xmlns:dc="http://purl.org/dc/elements/1.1/"
 xmlns:pg="http://ns.adobe.com/xap/1.0/t/pg/">
 <dc:format>application/x-indesign</dc:format>
 <xap:CreateDate>2025-06-17T19:21:23-06:00</xap:CreateDate>
 <xap:MetadataDate>2025-06-28T12:42:54-04:00</xap:MetadataDate>
 <xap:ModifyDate>2025-06-28T12:42:54-04:00</xap:ModifyDate>
 <xap:CreatorTool>Adobe InDesign 20.3 (Macintosh)</xap:CreatorTool>
 <xap:PageInfo><rdf:Seq><rdf:li rdf:parseType="Resource"><pg:PageNumber>1</pg:PageNumber></rdf:li></rdf:Seq></xap:PageInfo>
 <xapMM:InstanceID>xmp.iid:three</xapMM:InstanceID>
 <xapMM:DocumentID>xmp.did:doc</xapMM:DocumentID>
 <xapMM:OriginalDocumentID>xmp.did:first</xapMM:OriginalDocumentID>
 <xapMM:DerivedFrom rdf:parseType="Resource">
  <ref:instanceID>xmp.iid:two</ref:instanceID>
  <ref:documentID>xmp.did:first</ref:documentID>
 </xapMM:DerivedFrom>
 <pg:NPages>12</pg:NPages>
</rdf:Description>"#,
        )
    }

    /// A packet for another kind of file, such as a placed image.
    fn other_packet(format: &str, instance: &str, metadata_date: &str) -> String {
        packet(&format!(
            r#"<rdf:Description rdf:about="" {NAMESPACES} dc:format="{format}"
 xmpMM:DocumentID="xmp.did:{instance}" xmpMM:InstanceID="xmp.iid:{instance}"
 xmp:MetadataDate="{metadata_date}" xmp:CreatorTool="Adobe Photoshop 26.0 (Macintosh)"/>"#
        ))
    }

    fn junk(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + 3) as u8).collect()
    }

    fn zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in parts {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn reads_both_serializations_alike() {
        let attributes = parse_packet(attribute_form().as_bytes()).unwrap();
        let elements = parse_packet(element_form().as_bytes()).unwrap();
        assert_eq!(attributes, elements);
        assert_eq!(attributes.document_id.as_deref(), Some("xmp.did:doc"));
        assert_eq!(attributes.instance_id.as_deref(), Some("xmp.iid:three"));
        assert_eq!(attributes.original_document_id.as_deref(), Some("xmp.did:first"));
        let derived = attributes.derived_from.as_ref().unwrap();
        assert_eq!(derived.instance_id.as_deref(), Some("xmp.iid:two"));
        assert_eq!(derived.document_id.as_deref(), Some("xmp.did:first"));
        assert_eq!(attributes.create_date.as_deref(), Some("2025-06-17T19:21:23-06:00"));
        assert_eq!(attributes.modify_date.as_deref(), Some("2025-06-28T12:42:54-04:00"));
        assert_eq!(attributes.metadata_date.as_deref(), Some("2025-06-28T12:42:54-04:00"));
        assert_eq!(
            attributes.creator_tool.as_deref(),
            Some("Adobe InDesign 20.3 (Macintosh)")
        );
        assert_eq!(
            attributes.indesign_version,
            Some(InDesignVersion {
                major: 20,
                minor: Some(3)
            })
        );
        assert_eq!(attributes.format.as_deref(), Some("application/x-indesign"));
        assert_eq!(attributes.page_count, Some(12));
        assert_eq!(attributes.source, Source::Packet);
    }

    #[test]
    fn reads_a_manifest_with_two_links() {
        let xml = packet(&format!(
            r#"<rdf:Description rdf:about="" {NAMESPACES}>
<dc:format>application/x-indesign</dc:format>
<xmpMM:Manifest><rdf:Bag>
 <rdf:li rdf:parseType="Resource">
  <stMfs:linkForm>ReferenceStream</stMfs:linkForm>
  <stMfs:reference rdf:parseType="Resource">
   <stRef:filePath>file:///Books/Ala/images/cover.tif</stRef:filePath>
   <stRef:documentID>xmp.did:cover</stRef:documentID>
   <stRef:instanceID>xmp.iid:cover-7</stRef:instanceID>
  </stMfs:reference>
 </rdf:li>
 <rdf:li><rdf:Description stMfs:linkForm="EmbedByReference">
  <stMfs:reference stRef:lastURL="file:///Books/Ala/logo.ai" stRef:documentID="adobe:docid:illustrator:logo"/>
 </rdf:Description></rdf:li>
</rdf:Bag></xmpMM:Manifest>
<xmpMM:Ingredients><rdf:Bag>
 <rdf:li stRef:filePath="file:///Books/Ala/images/cover.tif" stRef:linkForm="ReferenceStream"/>
 <rdf:li stRef:filePath="file:///Books/Ala/map.pdf"/>
</rdf:Bag></xmpMM:Ingredients>
</rdf:Description>"#
        ));
        let xmp = parse_packet(xml.as_bytes()).unwrap();
        assert_eq!(xmp.links.len(), 2);
        let cover = &xmp.links[0];
        assert_eq!(cover.link_form.as_deref(), Some("ReferenceStream"));
        assert_eq!(
            cover.reference.file_path.as_deref(),
            Some("file:///Books/Ala/images/cover.tif")
        );
        assert_eq!(cover.reference.document_id.as_deref(), Some("xmp.did:cover"));
        assert_eq!(cover.reference.instance_id.as_deref(), Some("xmp.iid:cover-7"));
        let logo = &xmp.links[1];
        assert_eq!(logo.link_form.as_deref(), Some("EmbedByReference"));
        assert_eq!(logo.reference.file_path, None);
        assert_eq!(logo.reference.path(), Some("file:///Books/Ala/logo.ai"));
        assert_eq!(xmp.ingredients.len(), 2);
        assert_eq!(xmp.ingredients[0].link_form.as_deref(), Some("ReferenceStream"));
        assert_eq!(
            xmp.linked_files(),
            [
                "file:///Books/Ala/images/cover.tif",
                "file:///Books/Ala/logo.ai",
                "file:///Books/Ala/map.pdf"
            ]
        );
    }

    #[test]
    fn reads_the_old_style_of_indesign_cs() {
        // InDesign CS (3.0): one rdf:Description per namespace, with
        // rdf:about set, single quotes, xap prefixes and no instance ID.
        let xml = "<?xpacket begin='\u{FEFF}' id='W5M0MpCehiHzreSzNTczkc9d'?><x:xmpmeta xmlns:x='adobe:ns:meta/'>
<rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#' xmlns:iX='http://ns.adobe.com/iX/1.0/'>
 <rdf:Description rdf:about='uuid:25abc1cf' xmlns:xap='http://ns.adobe.com/xap/1.0/'>
  <xap:CreatorTool>Adobe InDesign 3.0</xap:CreatorTool>
  <xap:ModifyDate>2006-09-01T12:36:40Z</xap:ModifyDate>
 </rdf:Description>
 <rdf:Description rdf:about='uuid:25abc1cf' xmlns:stMfs='http://ns.adobe.com/xap/1.0/sType/ManifestItem#'
  xmlns:stRef='http://ns.adobe.com/xap/1.0/sType/ResourceRef#' xmlns:xapMM='http://ns.adobe.com/xap/1.0/mm/'>
  <xapMM:DocumentID>adobe:docid:indd:9fde8ede</xapMM:DocumentID>
  <xapMM:Manifest><rdf:Bag><rdf:li rdf:parseType='Resource'>
   <stMfs:linkForm>ReferenceStream</stMfs:linkForm>
   <stMfs:reference rdf:parseType='Resource'><stRef:instanceID>uuid:a7ba8930</stRef:instanceID></stMfs:reference>
  </rdf:li></rdf:Bag></xapMM:Manifest>
 </rdf:Description>
 <rdf:Description rdf:about='uuid:25abc1cf' xmlns:dc='http://purl.org/dc/elements/1.1/'>
  <dc:format>application/x-indesign</dc:format>
 </rdf:Description>
</rdf:RDF></x:xmpmeta><?xpacket end='w'?>";
        let xmp = parse_packet(xml.as_bytes()).unwrap();
        assert_eq!(xmp.document_id.as_deref(), Some("adobe:docid:indd:9fde8ede"));
        assert_eq!(xmp.instance_id, None);
        assert_eq!(xmp.indesign_version.map(|v| v.to_string()).as_deref(), Some("3.0"));
        assert_eq!(xmp.modify_date.as_deref(), Some("2006-09-01T12:36:40Z"));
        assert_eq!(xmp.links.len(), 1);
        assert_eq!(xmp.links[0].reference.instance_id.as_deref(), Some("uuid:a7ba8930"));
        assert!(xmp.linked_files().is_empty());
    }

    #[test]
    fn reads_the_container_packet_not_the_placed_images() {
        // The database holds a placed image's packet, newer than the
        // document's, and an older copy of the document's own metadata.
        let mut database = junk(5000);
        database.extend_from_slice(other_packet("image/jpeg", "photo", "2030-01-01T00:00:00Z").as_bytes());
        database.extend_from_slice(&junk(3000));
        let stale = attribute_form().replace("xmp.iid:three", "xmp.iid:two");
        database.extend_from_slice(stale.as_bytes());
        let document = attribute_form();
        let file = synthetic::indd(20, 3, &database, Some(document.as_bytes()));

        let xmp = read(&file).unwrap().unwrap();
        assert_eq!(xmp.instance_id.as_deref(), Some("xmp.iid:three"));
        let Source::Container { offset, length } = xmp.source else {
            panic!("expected the container's packet, got {:?}", xmp.source);
        };
        assert_eq!(&file[offset..offset + length], document.as_bytes());
    }

    fn position(haystack: &[u8], needle: &[u8]) -> usize {
        haystack.windows(needle.len()).position(|w| w == needle).unwrap()
    }

    #[test]
    fn damaged_container_falls_back_to_the_latest_indesign_packet() {
        let mut database = junk(5000);
        let older = attribute_form()
            .replace("xmp.iid:three", "xmp.iid:one")
            .replace("2025-06-28T12:42:54-04:00", "2025-06-20T10:00:00-04:00");
        database.extend_from_slice(older.as_bytes());
        database.extend_from_slice(other_packet("image/tiff", "photo", "2030-01-01T00:00:00Z").as_bytes());
        let file = synthetic::indd(20, 3, &database, Some(attribute_form().as_bytes()));

        // A broken trailer: indd-utils no longer finds the XMP object, but
        // its packet is intact and the latest.
        let mut broken = file.clone();
        broken[position(&file, &indd::container::CONTIG_TRAILER_GUID)] ^= 0xFF;
        let xmp = read(&broken).unwrap().unwrap();
        assert!(matches!(xmp.source, Source::Scan { .. }), "{:?}", xmp.source);
        assert_eq!(xmp.instance_id.as_deref(), Some("xmp.iid:three"));

        // A file cut short inside the XMP object: the older copy is the
        // best guess left. The newer image packet never is.
        let cut = &file[..position(&file, &indd::container::CONTIG_HEADER_GUID) + 300];
        let xmp = read(cut).unwrap().unwrap();
        assert_eq!(xmp.instance_id.as_deref(), Some("xmp.iid:one"));
    }

    #[test]
    fn finds_a_packet_wrapped_in_junk() {
        let mut bytes = junk(10_000);
        bytes.extend_from_slice(element_form().as_bytes());
        bytes.extend_from_slice(&junk(777));
        let xmp = read(&bytes).unwrap().unwrap();
        assert_eq!(xmp.document_id.as_deref(), Some("xmp.did:doc"));
        let Source::Scan { offset, length } = xmp.source else {
            panic!("expected a scan, got {:?}", xmp.source);
        };
        assert_eq!(offset, 10_000);
        assert_eq!(length, element_form().len());

        // A bare x:xmpmeta element, without packet markers.
        let bare = element_form();
        let start = bare.find("<x:xmpmeta").unwrap();
        let end = bare.find("<?xpacket end").unwrap();
        let mut bytes = junk(500);
        bytes.extend_from_slice(&bare.as_bytes()[start..end]);
        let xmp = read(&bytes).unwrap().unwrap();
        assert_eq!(xmp.instance_id.as_deref(), Some("xmp.iid:three"));
    }

    #[test]
    fn files_without_xmp() {
        assert_eq!(read(&synthetic::indd(20, 3, &junk(9000), None)).unwrap(), None);
        assert_eq!(read(&junk(50_000)).unwrap(), None);
        assert_eq!(read(b"").unwrap(), None);
        // A placed image's packet alone is not the document's.
        let image = other_packet("image/png", "photo", "2025-01-01");
        assert_eq!(read(image.as_bytes()).unwrap(), None);
    }

    #[test]
    fn broken_packets_are_errors() {
        let broken = attribute_form().replace("</rdf:Description>", "</rdf:Descr>");
        let file = synthetic::indd(20, 3, &junk(100), Some(broken.as_bytes()));
        assert!(matches!(read(&file), Err(XmpError::Malformed(_))));

        let complete = element_form();
        let cut = &complete.as_bytes()[..complete.len() / 2];
        assert!(matches!(parse_packet(cut), Err(XmpError::Malformed(_))));
        assert!(matches!(parse_packet(b"\xFF\xFE<x/>"), Err(XmpError::Malformed(_))));
        assert!(matches!(parse_packet(b"<html/>"), Err(XmpError::Malformed(_))));
        assert!(matches!(
            parse_packet(&vec![b' '; MAX_PACKET_BYTES + 1]),
            Err(XmpError::TooLarge { .. })
        ));
    }

    #[test]
    fn truncated_files_never_panic() {
        let mut database = junk(6000);
        database.extend_from_slice(attribute_form().as_bytes());
        let file = synthetic::indd(20, 3, &database, Some(element_form().as_bytes()));
        for len in (0..file.len()).step_by(97).chain([file.len() - 1]) {
            let _ = read(&file[..len]);
        }
        let packet = element_form();
        for len in 0..packet.len() {
            let _ = parse_packet(&packet.as_bytes()[..len]);
        }
    }

    #[test]
    fn reads_idml_metadata() {
        // InDesign may start the part with a byte-order mark and an XML
        // declaration.
        let metadata = format!("\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{}", element_form());
        let package = zip(&[
            ("mimetype", b"application/vnd.adobe.indesign-idml-package"),
            ("META-INF/metadata.xml", metadata.as_bytes()),
        ]);
        let xmp = read(&package).unwrap().unwrap();
        assert_eq!(xmp.source, Source::Idml);
        assert_eq!(xmp.document_id.as_deref(), Some("xmp.did:doc"));

        let without = zip(&[("designmap.xml", b"<Document/>")]);
        assert_eq!(read(&without).unwrap(), None);
        assert!(matches!(read(b"PK\x03\x04 not a zip"), Err(XmpError::Idml(_))));
    }

    #[test]
    fn json_shape() {
        let xmp = parse_packet(attribute_form().as_bytes()).unwrap();
        let json = serde_json::to_string(&xmp).unwrap();
        assert!(json.contains(r#""source":{"kind":"packet"}"#), "{json}");
        assert!(json.contains(r#""indesign_version":{"major":20,"minor":3}"#), "{json}");
    }
}
