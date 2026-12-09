//! Small InDesign-like files for tests: XMP packets, and the INDD
//! container InDesign stores them in. Real InDesign files stay out of the
//! repository, and the layout here is all the reader relies on.

use indd::container::{CONTIG_HEADER_GUID, CONTIG_TRAILER_GUID, PAGE_SIZE};
use indd::header::SIGNATURE;

/// Namespace declarations for the prefixes InDesign uses, to paste into an
/// `rdf:Description`.
pub const NAMESPACES: &str = concat!(
    r#"xmlns:xmp="http://ns.adobe.com/xap/1.0/" "#,
    r#"xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/" "#,
    r#"xmlns:stRef="http://ns.adobe.com/xap/1.0/sType/ResourceRef#" "#,
    r#"xmlns:stMfs="http://ns.adobe.com/xap/1.0/sType/ManifestItem#" "#,
    r#"xmlns:stEvt="http://ns.adobe.com/xap/1.0/sType/ResourceEvent#" "#,
    r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
    r#"xmlns:xmpTPg="http://ns.adobe.com/xap/1.0/t/pg/""#,
);

/// UID of the XMP object in every INDD file seen so far.
const XMP_OBJECT_UID: u32 = 0x8000_0001;

// Master page fields (indd-utils docs/format/header.md and container.md).
const KIND_OFFSET: usize = 0x10;
const BYTE_ORDER_OFFSET: usize = 0x18;
const MAJOR_OFFSET: usize = 0x1D;
const MINOR_OFFSET: usize = 0x21;
const SEQUENCE_OFFSET: usize = 0x108;
const DB_PAGES_OFFSET: usize = 0x118;

/// An XMP packet as InDesign writes it: the packet markers, `x:xmpmeta`
/// and `rdf:RDF` around `descriptions`, and padding for later edits.
pub fn packet(descriptions: &str) -> String {
    format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core\">\n\
<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n{descriptions}\n</rdf:RDF>\n\
</x:xmpmeta>\n{}\n<?xpacket end=\"w\"?>",
        " ".repeat(100)
    )
}

/// An `.indd` file as InDesign `major.minor` lays it out: two master pages,
/// then `database` as the database pages, then `xmp`, if any, as the XMP
/// object InDesign keeps after them. Only what readers of the container
/// need is filled in.
pub fn indd(major: u32, minor: u32, database: &[u8], xmp: Option<&[u8]>) -> Vec<u8> {
    let db_pages = 2 + database.len().div_ceil(PAGE_SIZE);
    let mut file = Vec::new();
    for sequence in [1u64, 2] {
        let mut page = vec![0u8; PAGE_SIZE];
        page[..SIGNATURE.len()].copy_from_slice(&SIGNATURE);
        page[KIND_OFFSET..KIND_OFFSET + 8].copy_from_slice(b"DOCUMENT");
        page[BYTE_ORDER_OFFSET] = 1; // little-endian
        page[MAJOR_OFFSET..MAJOR_OFFSET + 4].copy_from_slice(&major.to_le_bytes());
        page[MINOR_OFFSET..MINOR_OFFSET + 4].copy_from_slice(&minor.to_le_bytes());
        page[SEQUENCE_OFFSET..SEQUENCE_OFFSET + 8].copy_from_slice(&sequence.to_le_bytes());
        page[DB_PAGES_OFFSET..DB_PAGES_OFFSET + 4].copy_from_slice(&u32_of(db_pages).to_le_bytes());
        file.extend_from_slice(&page);
    }
    file.extend_from_slice(database);
    file.resize(db_pages * PAGE_SIZE, 0);
    if let Some(packet) = xmp {
        let mut data = u32_of(packet.len()).to_le_bytes().to_vec();
        data.extend_from_slice(packet);
        for guid in [CONTIG_HEADER_GUID, CONTIG_TRAILER_GUID] {
            if guid == CONTIG_TRAILER_GUID {
                file.extend_from_slice(&data);
            }
            file.extend_from_slice(&guid);
            file.extend_from_slice(&XMP_OBJECT_UID.to_le_bytes());
            file.extend_from_slice(&0xC000_0000u32.to_le_bytes());
            file.extend_from_slice(&u32_of(data.len()).to_le_bytes());
            file.extend_from_slice(&u32::MAX.to_le_bytes());
        }
    }
    file.resize(file.len().next_multiple_of(PAGE_SIZE), 0);
    file
}

/// Test data stays far below 4 GiB.
fn u32_of(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
