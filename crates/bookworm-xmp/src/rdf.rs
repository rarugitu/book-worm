//! The subset of RDF/XML that XMP is written in, read into a small value
//! tree.
//!
//! XMP writers choose freely between two serializations: a property can be
//! an attribute of `rdf:Description` or a child element, and a struct can be
//! `rdf:parseType="Resource"`, a nested `rdf:Description` or an empty
//! element with attributes. Prefixes vary too (`xap:` in old files, `xmp:`
//! in new ones), so names are matched by namespace URI. Only the properties
//! the caller asks for are kept; the rest, such as page thumbnails and font
//! lists, are skipped without being copied.

use std::collections::HashSet;

use quick_xml::NsReader;
use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::name::ResolveResult;

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// Deepest element nesting accepted. XMP needs about a dozen levels; the
/// limit bounds the recursion below and quick-xml's namespace stack.
const MAX_DEPTH: usize = 64;

/// Most elements and attributes kept for the requested properties.
/// InDesign writes about 25 per placed file, so some ten thousand placed
/// files fit; the limit keeps a hostile packet well under 100 MB of memory.
const MAX_KEPT: usize = 250_000;

/// Most namespace declarations in scope at once. Packets declare a few
/// dozen. quick-xml searches all of them for every name it resolves, so
/// thousands would make a crafted packet slow to read.
const MAX_NAMESPACES: usize = 256;

/// The namespace of names in namespaces the reader was not told about.
/// Their URIs are not copied into each name: one long URI used by many
/// elements would otherwise take gigabytes.
const OTHER: &str = "(another namespace)";

/// A namespace URI and a local name. A name whose prefix is not declared
/// gets an empty namespace, so it matches nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Name {
    /// RDF's, XML's, one the reader was told about, [`OTHER`] or empty.
    pub ns: &'static str,
    pub local: String,
}

impl Name {
    pub fn is(&self, ns: &str, local: &str) -> bool {
        self.ns == ns && self.local == local
    }
}

/// An XMP value: text, a struct of named fields, or the items of an
/// `rdf:Seq`, `rdf:Bag` or `rdf:Alt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Text(String),
    Struct(Vec<(Name, Value)>),
    Array(Vec<Value>),
}

impl Value {
    /// The trimmed text, if not empty. For an array, the first item's
    /// text: a writer may wrap a simple value in an `rdf:Alt`.
    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text.trim()).filter(|t| !t.is_empty()),
            Value::Array(items) => items.first().and_then(Value::text),
            Value::Struct(_) => None,
        }
    }

    pub fn field(&self, ns: &str, local: &str) -> Option<&Value> {
        match self {
            Value::Struct(fields) => fields.iter().find(|(name, _)| name.is(ns, local)).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn items(&self) -> &[Value] {
        match self {
            Value::Array(items) => items,
            _ => &[],
        }
    }
}

/// Reads the properties of an XMP packet that `wanted` accepts, in
/// document order. When a property appears twice, the first one counts.
/// Names in `namespaces`, RDF's and XML's keep their namespace; all
/// others get [`OTHER`].
///
/// The packet is read up to the end of its first `rdf:RDF` element, so
/// damage after it does not matter. Errors are messages for
/// [`crate::XmpError::Malformed`].
pub(crate) fn properties(
    xml: &str,
    namespaces: &[&'static str],
    wanted: &dyn Fn(&Name) -> bool,
) -> Result<Vec<(Name, Value)>, String> {
    let mut reader = Reader::new(xml, namespaces);
    // The metadata is the content of rdf:RDF, normally inside x:xmpmeta.
    loop {
        match reader.next()? {
            Event::Start(e) if reader.element_name(&e).is(RDF, "RDF") => break,
            Event::Empty(e) if reader.element_name(&e).is(RDF, "RDF") => return Ok(Vec::new()),
            Event::Eof => return Err("no rdf:RDF element".to_string()),
            _ => {}
        }
    }
    let mut properties = Vec::new();
    loop {
        match reader.next()? {
            // Each child of rdf:RDF describes the document, normally as an
            // rdf:Description. Old files split it over several.
            Event::Start(e) => reader.description(&e, false, wanted, &mut properties)?,
            Event::Empty(e) => reader.description(&e, true, wanted, &mut properties)?,
            Event::End(_) => return Ok(properties),
            _ => {}
        }
    }
}

/// An element read in full, for the requested properties.
#[derive(Debug)]
struct Node {
    name: Name,
    attributes: Vec<(Name, String)>,
    children: Vec<Node>,
    /// The text directly inside the element.
    text: String,
}

impl Node {
    fn attribute(&self, ns: &str, local: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(name, _)| name.is(ns, local))
            .map(|(_, value)| value.as_str())
    }
}

/// quick-xml's reader, with nesting and size limits.
struct Reader<'a> {
    xml: NsReader<&'a [u8]>,
    /// The namespaces names keep, besides RDF's and XML's.
    namespaces: &'a [&'static str],
    /// How many namespaces each open element declares.
    declared: Vec<usize>,
    /// How many namespace declarations are in scope.
    in_scope: usize,
    kept: usize,
}

impl<'a> Reader<'a> {
    fn new(xml: &'a str, namespaces: &'a [&'static str]) -> Self {
        Self {
            xml: NsReader::from_str(xml),
            namespaces,
            declared: Vec::new(),
            in_scope: 0,
            kept: 0,
        }
    }

    /// The next event. Input that ends inside an element is an error, so
    /// a packet cut short is never taken for a complete one.
    fn next(&mut self) -> Result<Event<'a>, String> {
        let event = self.xml.read_event().map_err(|e| e.to_string())?;
        match &event {
            Event::Start(e) => {
                if self.declared.len() >= MAX_DEPTH {
                    return Err(format!("elements nest deeper than {MAX_DEPTH} levels"));
                }
                let declared = self.declarations(e)?;
                self.declared.push(declared);
                self.in_scope += declared;
            }
            Event::Empty(e) => {
                self.declarations(e)?;
            }
            Event::End(_) => {
                let declared = self.declared.pop().unwrap_or(0);
                self.in_scope = self.in_scope.saturating_sub(declared);
            }
            Event::Eof if !self.declared.is_empty() => return Err("the XML ends inside an element".to_string()),
            _ => {}
        }
        Ok(event)
    }

    /// How many namespaces the element declares, provided the total in
    /// scope stays within [`MAX_NAMESPACES`].
    fn declarations(&self, element: &BytesStart<'_>) -> Result<usize, String> {
        // Counted as quick-xml binds them: up to the first broken attribute.
        let declared = element
            .attributes()
            .with_checks(false)
            .map_while(Result::ok)
            .filter(|attribute| attribute.key.as_namespace_binding().is_some())
            .count();
        if self.in_scope + declared > MAX_NAMESPACES {
            return Err(format!("more than {MAX_NAMESPACES} namespace declarations in scope"));
        }
        Ok(declared)
    }

    /// Counts one more element or attribute kept, against [`MAX_KEPT`].
    fn count(&mut self) -> Result<(), String> {
        self.kept += 1;
        if self.kept > MAX_KEPT {
            return Err(format!("more than {MAX_KEPT} elements and attributes"));
        }
        Ok(())
    }

    fn element_name(&self, element: &BytesStart<'_>) -> Name {
        let (ns, local) = self.xml.resolver().resolve_element(element.name());
        self.name(ns, local.as_ref())
    }

    fn name(&self, ns: ResolveResult<'_>, local: &[u8]) -> Name {
        let ns = match ns {
            ResolveResult::Bound(ns) => {
                let uri = ns.into_inner();
                [RDF, XML]
                    .iter()
                    .chain(self.namespaces)
                    .find(|known| known.as_bytes() == uri)
                    .map_or(OTHER, |known| *known)
            }
            ResolveResult::Unbound | ResolveResult::Unknown(_) => "",
        };
        Name {
            ns,
            local: String::from_utf8_lossy(local).into_owned(),
        }
    }

    /// The element's attributes that `keep` accepts, unescaped. Namespace
    /// declarations are left out. Duplicates are found with a set:
    /// quick-xml's own check compares every pair, which a crafted element
    /// with many attributes turns into minutes of work.
    fn attributes(
        &mut self,
        element: &BytesStart<'_>,
        keep: &dyn Fn(&Name) -> bool,
    ) -> Result<Vec<(Name, String)>, String> {
        let mut seen = HashSet::new();
        let mut kept = Vec::new();
        for attribute in element.attributes().with_checks(false) {
            let attribute = attribute.map_err(|e| e.to_string())?;
            let key = attribute.key.into_inner();
            if !seen.insert(key) {
                return Err(format!("duplicate attribute {}", String::from_utf8_lossy(key)));
            }
            if attribute.key.as_namespace_binding().is_some() {
                continue;
            }
            let (ns, local) = self.xml.resolver().resolve_attribute(attribute.key);
            let name = self.name(ns, local.as_ref());
            if !keep(&name) {
                continue;
            }
            self.count()?;
            let value = attribute
                .normalized_value(XmlVersion::Explicit1_0)
                .map_err(|e| e.to_string())?;
            kept.push((name, value.into_owned()));
        }
        Ok(kept)
    }

    /// Reads one description of the document: properties written as
    /// attributes, then as child elements.
    fn description(
        &mut self,
        start: &BytesStart<'_>,
        empty: bool,
        wanted: &dyn Fn(&Name) -> bool,
        properties: &mut Vec<(Name, Value)>,
    ) -> Result<(), String> {
        let wanted_attribute = |name: &Name| is_property(name) && wanted(name);
        for (name, value) in self.attributes(start, &wanted_attribute)? {
            add(properties, name, Value::Text(value));
        }
        if empty {
            return Ok(());
        }
        loop {
            match self.next()? {
                Event::Start(e) => {
                    let name = self.element_name(&e);
                    if wanted(&name) && !has(properties, &name) {
                        let node = self.node(&e, false)?;
                        properties.push((name, value(node)));
                    } else {
                        self.skip()?;
                    }
                }
                Event::Empty(e) => {
                    let name = self.element_name(&e);
                    if wanted(&name) && !has(properties, &name) {
                        let node = self.node(&e, true)?;
                        properties.push((name, value(node)));
                    }
                }
                Event::End(_) => return Ok(()),
                _ => {}
            }
        }
    }

    /// Reads an element whose start was just read, and everything in it.
    fn node(&mut self, start: &BytesStart<'_>, empty: bool) -> Result<Node, String> {
        let root = self.open(start)?;
        if empty {
            return Ok(root);
        }
        let mut stack = vec![root];
        loop {
            let event = self.next()?;
            match event {
                Event::Start(e) => {
                    let node = self.open(&e)?;
                    stack.push(node);
                }
                Event::Empty(e) => {
                    let node = self.open(&e)?;
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(node);
                    }
                }
                Event::End(_) => {
                    let Some(mut done) = stack.pop() else {
                        return Err("unbalanced elements".to_string());
                    };
                    // Most elements have one child or none: give back the
                    // room vectors reserve as they grow.
                    done.children.shrink_to_fit();
                    match stack.last_mut() {
                        Some(parent) => parent.children.push(done),
                        None => return Ok(done),
                    }
                }
                Event::Eof => return Err("the XML ends inside an element".to_string()),
                other => {
                    if let (Some(text), Some(node)) = (text_of(&other)?, stack.last_mut()) {
                        node.text.push_str(&text);
                    }
                }
            }
        }
    }

    fn open(&mut self, element: &BytesStart<'_>) -> Result<Node, String> {
        self.count()?;
        let mut attributes = self.attributes(element, &|_| true)?;
        attributes.shrink_to_fit();
        Ok(Node {
            name: self.element_name(element),
            attributes,
            children: Vec::new(),
            text: String::new(),
        })
    }

    /// Skips the rest of an element whose start was just read.
    fn skip(&mut self) -> Result<(), String> {
        let outside = self.declared.len().saturating_sub(1);
        loop {
            match self.next()? {
                Event::End(_) if self.declared.len() == outside => return Ok(()),
                Event::Eof => return Err("the XML ends inside an element".to_string()),
                _ => {}
            }
        }
    }
}

/// The text an event adds to its element: character data, CDATA, or a
/// character or entity reference.
fn text_of(event: &Event<'_>) -> Result<Option<String>, String> {
    Ok(match event {
        Event::Text(text) => Some(text.xml10_content().map_err(|e| e.to_string())?.into_owned()),
        Event::CData(text) => Some(text.xml10_content().map_err(|e| e.to_string())?.into_owned()),
        Event::GeneralRef(reference) => Some(resolve(reference)?),
        _ => None,
    })
}

/// A character reference such as `&#xA;` or a predefined entity such as
/// `&amp;`. XMP declares no other entities; an unknown one is kept as
/// written.
fn resolve(reference: &BytesRef<'_>) -> Result<String, String> {
    if let Some(c) = reference.resolve_char_ref().map_err(|e| e.to_string())? {
        return Ok(c.to_string());
    }
    let name = reference.decode().map_err(|e| e.to_string())?;
    Ok(match resolve_predefined_entity(&name) {
        Some(text) => text.to_string(),
        None => format!("&{name};"),
    })
}

/// True for an attribute that is a property or a struct field, not RDF
/// syntax (`rdf:about`, `rdf:parseType`), `xml:lang` or an unprefixed
/// name.
fn is_property(name: &Name) -> bool {
    !name.ns.is_empty() && name.ns != RDF && name.ns != XML
}

fn has(properties: &[(Name, Value)], name: &Name) -> bool {
    properties.iter().any(|(existing, _)| existing == name)
}

fn add(properties: &mut Vec<(Name, Value)>, name: Name, value: Value) {
    if !has(properties, &name) {
        properties.push((name, value));
    }
}

/// The value of a property element or an `rdf:li`, by the RDF/XML rules
/// XMP uses. The node is consumed, so its text is moved, not copied.
fn value(node: Node) -> Value {
    if let Some(uri) = node.attribute(RDF, "resource") {
        return Value::Text(uri.to_string());
    }
    match node.attribute(RDF, "parseType").map(|kind| kind == "Resource") {
        Some(true) => return fields(node),
        // "Literal" holds XML as text; XMP does not use it for the
        // properties read here.
        Some(false) => return Value::Text(node.text),
        None => {}
    }
    let has_fields = node.attributes.iter().any(|(name, _)| is_property(name));
    if node.children.first().is_some_and(is_container) {
        let items = node.children.into_iter().next().map(|list| list.children);
        return Value::Array(
            items
                .unwrap_or_default()
                .into_iter()
                .filter(|item| item.name.is(RDF, "li"))
                .map(value)
                .collect(),
        );
    }
    match node.children.len() {
        0 if has_fields => fields(node),
        0 => Value::Text(node.text),
        // A nested rdf:Description holding the fields.
        1 if !has_fields => match node.children.into_iter().next() {
            Some(only) => fields(only),
            None => Value::Struct(Vec::new()),
        },
        // Fields as attributes and elements, or several elements without
        // rdf:parseType: not valid RDF, but unambiguous.
        _ => fields(node),
    }
}

fn is_container(node: &Node) -> bool {
    node.name.ns == RDF && matches!(node.name.local.as_str(), "Seq" | "Bag" | "Alt")
}

/// A struct from an element's property attributes and child elements. A
/// struct with an `rdf:value` field is a value with qualifiers; only the
/// value is kept.
fn fields(node: Node) -> Value {
    let mut children = node.children;
    if let Some(at) = children.iter().position(|child| child.name.is(RDF, "value")) {
        return value(children.swap_remove(at));
    }
    let mut fields: Vec<(Name, Value)> = node
        .attributes
        .into_iter()
        .filter(|(name, _)| is_property(name))
        .map(|(name, text)| (name, Value::Text(text)))
        .collect();
    for child in children {
        let name = child.name.clone();
        fields.push((name, value(child)));
    }
    Value::Struct(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM: &str = "http://ns.adobe.com/xap/1.0/mm/";
    const REF: &str = "http://ns.adobe.com/xap/1.0/sType/ResourceRef#";
    const DC: &str = "http://purl.org/dc/elements/1.1/";
    const KNOWN: [&str; 3] = [MM, REF, DC];

    fn all(xml: &str) -> Result<Vec<(Name, Value)>, String> {
        properties(xml, &KNOWN, &|_| true)
    }

    fn rdf(body: &str) -> String {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{RDF}"
 xmlns:xmpMM="{MM}" xmlns:stRef="{REF}" xmlns:dc="{DC}">{body}</rdf:RDF></x:xmpmeta>"#
        )
    }

    fn get<'a>(properties: &'a [(Name, Value)], ns: &str, local: &str) -> Option<&'a Value> {
        properties.iter().find(|(name, _)| name.is(ns, local)).map(|(_, v)| v)
    }

    #[test]
    fn attributes_and_elements_read_alike() {
        let attributes = all(&rdf(
            r#"<rdf:Description rdf:about="" xmpMM:DocumentID="d1" dc:format="F"/>"#,
        ))
        .unwrap();
        let elements = all(&rdf(r#"<rdf:Description rdf:about="">
  <xmpMM:DocumentID>d1</xmpMM:DocumentID>
  <dc:format>F</dc:format>
</rdf:Description>"#))
        .unwrap();
        assert_eq!(attributes, elements);
        assert_eq!(get(&attributes, MM, "DocumentID").and_then(Value::text), Some("d1"));
        // rdf:about is syntax, not a property.
        assert_eq!(attributes.len(), 2);
    }

    #[test]
    fn prefixes_do_not_matter() {
        let xml = format!(
            r#"<rdf:RDF xmlns:rdf="{RDF}"><rdf:Description xmlns:xapMM="{MM}" xmlns:other="{MM}">
<xapMM:DocumentID>d1</xapMM:DocumentID><other:InstanceID>i1</other:InstanceID>
<undeclared:Thing>x</undeclared:Thing></rdf:Description></rdf:RDF>"#
        );
        let properties = all(&xml).unwrap();
        assert_eq!(get(&properties, MM, "DocumentID").and_then(Value::text), Some("d1"));
        assert_eq!(get(&properties, MM, "InstanceID").and_then(Value::text), Some("i1"));
        // An undeclared prefix resolves to no namespace.
        assert!(
            properties
                .iter()
                .any(|(name, _)| name.ns.is_empty() && name.local == "Thing")
        );
    }

    #[test]
    fn struct_forms_read_alike() {
        let forms = [
            r#"<xmpMM:DerivedFrom rdf:parseType="Resource"><stRef:instanceID>i0</stRef:instanceID><stRef:documentID>d0</stRef:documentID></xmpMM:DerivedFrom>"#,
            r#"<xmpMM:DerivedFrom><rdf:Description stRef:instanceID="i0" stRef:documentID="d0"/></xmpMM:DerivedFrom>"#,
            r#"<xmpMM:DerivedFrom><rdf:Description><stRef:instanceID>i0</stRef:instanceID><stRef:documentID>d0</stRef:documentID></rdf:Description></xmpMM:DerivedFrom>"#,
            r#"<xmpMM:DerivedFrom stRef:instanceID="i0" stRef:documentID="d0"/>"#,
            r#"<xmpMM:DerivedFrom stRef:instanceID="i0"><stRef:documentID>d0</stRef:documentID></xmpMM:DerivedFrom>"#,
        ];
        for form in forms {
            let properties = all(&rdf(&format!("<rdf:Description>{form}</rdf:Description>"))).unwrap();
            let derived = get(&properties, MM, "DerivedFrom").unwrap();
            assert_eq!(
                derived.field(REF, "instanceID").and_then(Value::text),
                Some("i0"),
                "{form}"
            );
            assert_eq!(
                derived.field(REF, "documentID").and_then(Value::text),
                Some("d0"),
                "{form}"
            );
        }
    }

    #[test]
    fn arrays_of_every_kind() {
        let xml = rdf(r#"<rdf:Description>
<dc:subject><rdf:Bag><rdf:li>a</rdf:li><rdf:li>b</rdf:li></rdf:Bag></dc:subject>
<dc:title><rdf:Alt><rdf:li xml:lang="x-default">Title</rdf:li></rdf:Alt></dc:title>
<xmpMM:History><rdf:Seq>
  <rdf:li rdf:parseType="Resource"><stRef:instanceID>i1</stRef:instanceID></rdf:li>
  <rdf:li stRef:instanceID="i2"/>
  <rdf:li><rdf:Description stRef:instanceID="i3"/></rdf:li>
</rdf:Seq></xmpMM:History>
</rdf:Description>"#);
        let properties = all(&xml).unwrap();
        let subject = get(&properties, DC, "subject").unwrap();
        let texts: Vec<_> = subject.items().iter().filter_map(Value::text).collect();
        assert_eq!(texts, ["a", "b"]);
        assert_eq!(get(&properties, DC, "title").and_then(Value::text), Some("Title"));
        let history = get(&properties, MM, "History").unwrap();
        let ids: Vec<_> = history
            .items()
            .iter()
            .filter_map(|item| item.field(REF, "instanceID").and_then(Value::text))
            .collect();
        assert_eq!(ids, ["i1", "i2", "i3"]);
    }

    #[test]
    fn qualifiers_resources_and_references() {
        let xml = rdf(r#"<rdf:Description>
<xmpMM:DocumentID rdf:parseType="Resource"><rdf:value>d&amp;1</rdf:value><stRef:note>q</stRef:note></xmpMM:DocumentID>
<xmpMM:InstanceID rdf:resource="uuid:i1"/>
<dc:format>a&#x2F;b<![CDATA[<c>]]></dc:format>
</rdf:Description>"#);
        let properties = all(&xml).unwrap();
        assert_eq!(get(&properties, MM, "DocumentID").and_then(Value::text), Some("d&1"));
        assert_eq!(
            get(&properties, MM, "InstanceID").and_then(Value::text),
            Some("uuid:i1")
        );
        assert_eq!(get(&properties, DC, "format").and_then(Value::text), Some("a/b<c>"));
    }

    #[test]
    fn only_wanted_properties_are_kept() {
        let xml = rdf(r#"<rdf:Description xmpMM:InstanceID="i1">
<xmpMM:Thumbnails><rdf:Alt><rdf:li>AAAA</rdf:li></rdf:Alt></xmpMM:Thumbnails>
<xmpMM:DocumentID>d1</xmpMM:DocumentID>
</rdf:Description>
<rdf:Description><xmpMM:DocumentID>second</xmpMM:DocumentID></rdf:Description>"#);
        let properties = properties(&xml, &KNOWN, &|name| name.local.ends_with("ID")).unwrap();
        let names: Vec<_> = properties.iter().map(|(name, _)| name.local.as_str()).collect();
        assert_eq!(names, ["InstanceID", "DocumentID"]);
        // The first of two same-named properties counts.
        assert_eq!(get(&properties, MM, "DocumentID").and_then(Value::text), Some("d1"));
    }

    #[test]
    fn damage_after_rdf_is_ignored() {
        let xml = format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="{RDF}"></rdf:RDF><broken"#);
        assert_eq!(all(&xml), Ok(Vec::new()));
    }

    #[test]
    fn broken_xml_is_an_error() {
        let complete = rdf(r#"<rdf:Description><dc:format>F</dc:format></rdf:Description>"#);
        for cut in 1..complete.len() {
            if let Some(prefix) = complete.get(..cut) {
                if !prefix.contains("</rdf:RDF>") {
                    assert!(all(prefix).is_err(), "accepted a packet cut at {cut}");
                }
            }
        }
        assert!(all(&rdf("<rdf:Description><dc:format>F</dc:title></rdf:Description>")).is_err());
        assert!(all(&rdf(r#"<rdf:Description dc:format="a" dc:format="b"/>"#)).is_err());
        assert!(all(&rdf("<rdf:Description><dc:format>&bogus</dc:format></rdf:Description>")).is_err());
        assert!(all("<x:xmpmeta xmlns:x='adobe:ns:meta/'/>").is_err());
        assert!(all("").is_err());
    }

    #[test]
    fn many_attributes_take_linear_time() {
        let attributes: String = (0..100_000).map(|i| format!(" dc:a{i}=\"\"")).collect();
        let xml = rdf(&format!("<rdf:Description{attributes}/>"));
        assert_eq!(properties(&xml, &KNOWN, &|_| false), Ok(Vec::new()));
        let duplicate = rdf(&format!("<rdf:Description{attributes} dc:a5=\"\"/>"));
        assert!(
            properties(&duplicate, &KNOWN, &|_| false)
                .unwrap_err()
                .contains("duplicate")
        );
    }

    #[test]
    fn kept_elements_are_capped() {
        let items = "<rdf:li/>".repeat(MAX_KEPT + 1);
        let xml = rdf(&format!(
            "<rdf:Description><xmpMM:Manifest><rdf:Bag>{items}</rdf:Bag></xmpMM:Manifest></rdf:Description>"
        ));
        assert!(all(&xml).unwrap_err().contains("more than"));
        // Skipped properties keep nothing, so they are not capped.
        assert_eq!(properties(&xml, &KNOWN, &|_| false), Ok(Vec::new()));
    }

    #[test]
    fn other_namespaces_are_not_copied() {
        let long = format!("urn:{}", "x".repeat(1_000_000));
        let fields = r#"<o:f a="1"/>"#.repeat(10_000);
        let xml = rdf(&format!(
            r#"<rdf:Description xmlns:o="{long}"><xmpMM:DerivedFrom rdf:parseType="Resource">{fields}<stRef:documentID>d0</stRef:documentID></xmpMM:DerivedFrom></rdf:Description>"#
        ));
        let properties = all(&xml).unwrap();
        let Some(Value::Struct(fields)) = get(&properties, MM, "DerivedFrom") else {
            panic!("no struct in {properties:?}");
        };
        assert_eq!(fields.len(), 10_001);
        assert!(
            fields[..10_000]
                .iter()
                .all(|(name, _)| name.ns == OTHER && name.local == "f")
        );
        assert_eq!(
            fields[10_000].0,
            Name {
                ns: REF,
                local: "documentID".to_string()
            }
        );
    }

    #[test]
    fn namespaces_in_scope_are_capped() {
        let declare =
            |prefix: &str| -> String { (0..200).map(|i| format!(r#" xmlns:{prefix}{i}="urn:{i}""#)).collect() };
        let (a, b) = (declare("a"), declare("b"));
        let siblings = rdf(&format!(
            "<rdf:Description{a}/><rdf:Description{b}><dc:format>F</dc:format></rdf:Description>"
        ));
        assert_eq!(
            get(&all(&siblings).unwrap(), DC, "format").and_then(Value::text),
            Some("F")
        );
        let nested = rdf(&format!(
            "<rdf:Description{a}><dc:format{b}>F</dc:format></rdf:Description>"
        ));
        assert!(all(&nested).unwrap_err().contains("namespace declarations"));
        // Also inside properties that are skipped.
        assert!(
            properties(&nested, &KNOWN, &|_| false)
                .unwrap_err()
                .contains("namespace declarations")
        );
    }

    #[test]
    fn deep_nesting_is_refused() {
        let deep = format!("{}{}", "<a>".repeat(100_000), "</a>".repeat(100_000));
        let xml = rdf(&format!(
            "<rdf:Description><dc:format>{deep}</dc:format></rdf:Description>"
        ));
        assert!(all(&xml).unwrap_err().contains("deeper"));
        // Also inside properties that are skipped.
        let xml = rdf(&format!(
            "<rdf:Description><dc:other>{deep}</dc:other></rdf:Description>"
        ));
        let skipped = properties(&xml, &KNOWN, &|name| name.local != "other");
        assert!(skipped.unwrap_err().contains("deeper"));
    }
}
