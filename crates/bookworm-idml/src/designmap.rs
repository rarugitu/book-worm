//! `designmap.xml`: the list of the package's stories and spreads.

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::xml::attr;

#[derive(Debug, Default)]
pub(crate) struct DesignMap {
    /// Story parts, such as `Stories/Story_u1a2.xml`.
    pub stories: Vec<String>,
    /// Spread parts in page order.
    pub spreads: Vec<String>,
    pub master_spreads: Vec<String>,
    /// Story IDs from the document's `StoryList`.
    pub story_list: Vec<String>,
}

pub(crate) fn parse(xml: &str) -> Result<DesignMap, String> {
    let mut reader = Reader::from_str(xml);
    let mut map = DesignMap::default();
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) | Event::Empty(e) => {
                let list = match e.local_name().as_ref() {
                    b"Document" => {
                        if let Some(list) = attr(&e, "StoryList")? {
                            map.story_list = list.split_whitespace().map(str::to_string).collect();
                        }
                        continue;
                    }
                    b"Story" => &mut map.stories,
                    b"Spread" => &mut map.spreads,
                    b"MasterSpread" => &mut map.master_spreads,
                    _ => continue,
                };
                if let Some(src) = attr(&e, "src")? {
                    list.push(src);
                }
            }
            Event::Eof => return Ok(map),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_parts_in_order() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<?aid style="50" type="document" readerVersion="6.0" featureSet="257" product="20.0(32)" ?>
<Document xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="20.0" Self="d" StoryList="u2 u1">
<idPkg:Graphic src="Resources/Graphic.xml"/>
<idPkg:MasterSpread src="MasterSpreads/MasterSpread_m1.xml"/>
<idPkg:Spread src="Spreads/Spread_s1.xml"/>
<idPkg:Spread src="Spreads/Spread_s2.xml"/>
<idPkg:BackingStory src="XML/BackingStory.xml"/>
<idPkg:Story src="Stories/Story_u1.xml"/>
<idPkg:Story src="Stories/Story_u2.xml"/>
</Document>"#;
        let map = parse(xml).unwrap();
        assert_eq!(map.spreads, ["Spreads/Spread_s1.xml", "Spreads/Spread_s2.xml"]);
        assert_eq!(map.master_spreads, ["MasterSpreads/MasterSpread_m1.xml"]);
        assert_eq!(map.stories, ["Stories/Story_u1.xml", "Stories/Story_u2.xml"]);
        assert_eq!(map.story_list, ["u2", "u1"]);
    }
}
