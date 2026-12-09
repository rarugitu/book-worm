//! The InDesign version named by `xmp:CreatorTool`.

use std::fmt;

use serde::{Deserialize, Serialize};

/// An InDesign version, as `xmp:CreatorTool` names it.
///
/// The file header records the version that last saved the file (see
/// `bookworm_convert::saved_by`); this one comes from the metadata, so the
/// two can be checked against each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InDesignVersion {
    pub major: u32,
    /// `None` when the tool gives only a product name, such as "CC", that
    /// covers several minor versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minor: Option<u32>,
}

impl InDesignVersion {
    /// Reads the version from an `xmp:CreatorTool` value. InDesign wrote
    /// numbers ("Adobe InDesign 20.3 (Macintosh)", "Adobe InDesign CS2
    /// (4.0)") in some releases and product names ("Adobe InDesign CS6
    /// (Windows)", "Adobe InDesign CC 2014 (Macintosh)") in others.
    /// `None` for other tools.
    pub fn from_creator_tool(tool: &str) -> Option<Self> {
        let rest = tool.trim().strip_prefix("Adobe InDesign")?;
        if !rest.is_empty() && !rest.starts_with([' ', '(']) {
            return None;
        }
        let words: Vec<&str> = rest
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ','))
            .filter(|word| !word.is_empty())
            .collect();
        if let Some(version) = words.iter().find_map(|word| number(word)) {
            return Some(version);
        }
        let mut words = words.iter().copied().skip_while(|word| *word == "Server");
        let (major, minor) = match words.next()? {
            "CS" => (3, Some(0)),
            "CS2" => (4, Some(0)),
            "CS3" => (5, Some(0)),
            "CS4" => (6, Some(0)),
            "CS5" => (7, Some(0)),
            "CS5.5" => (7, Some(5)),
            "CS6" => (8, None),
            // "CC" alone was 9; "CC 2014" and later name the year.
            "CC" => match words.next() {
                Some(year) if digits::<u32>(year).is_some() => (year_release(year)?, None),
                _ => (9, None),
            },
            year => (year_release(year)?, None),
        };
        Some(Self { major, minor })
    }
}

impl fmt::Display for InDesignVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.minor {
            Some(minor) => write!(f, "{}.{minor}", self.major),
            None => write!(f, "{}", self.major),
        }
    }
}

/// A version number such as "20.3", "13.0" or "6.0.4". Numbers from 100
/// up are years, not versions.
fn number(word: &str) -> Option<InDesignVersion> {
    let mut parts = word.split('.');
    let major: u32 = digits(parts.next()?)?;
    if !(1..100).contains(&major) {
        return None;
    }
    let minor = match parts.next() {
        Some(part) => Some(digits(part)?),
        None => None,
    };
    if parts.any(|part| digits::<u32>(part).is_none()) {
        return None;
    }
    Some(InDesignVersion { major, minor })
}

fn digits<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The major version of a release named by its year: CC 2014 was 10.
fn year_release(year: &str) -> Option<u32> {
    match digits::<u32>(year)? {
        2014 => Some(10),
        2015 => Some(11),
        2017 => Some(12),
        2018 => Some(13),
        year @ 2019..=2099 => Some(year - 2005),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(tool: &str) -> Option<String> {
        InDesignVersion::from_creator_tool(tool).map(|v| v.to_string())
    }

    #[test]
    fn reads_every_naming_style() {
        let cases = [
            ("Adobe InDesign 20.3 (Macintosh)", "20.3"),
            ("Adobe InDesign 7.5", "7.5"),
            ("Adobe InDesign 4.0", "4.0"),
            ("Adobe InDesign 3.0", "3.0"),
            ("Adobe InDesign CS2 (4.0)", "4.0"),
            ("Adobe InDesign CS3 (5.0.4)", "5.0"),
            ("Adobe InDesign CS5.5 (7.5)", "7.5"),
            ("Adobe InDesign CS4", "6.0"),
            ("Adobe InDesign CS5.5", "7.5"),
            ("Adobe InDesign CS6 (Windows)", "8"),
            ("Adobe InDesign CC (Macintosh)", "9"),
            ("Adobe InDesign CC 2014 (Macintosh)", "10"),
            ("Adobe InDesign CC 2017 (Windows)", "12"),
            ("Adobe InDesign CC 13.1 (Macintosh)", "13.1"),
            ("Adobe InDesign 14.0 (Windows)", "14.0"),
            ("Adobe InDesign 2020 (Macintosh)", "15"),
            ("Adobe InDesign Server 2024", "19"),
            ("  Adobe InDesign 21.6 (Macintosh)  ", "21.6"),
        ];
        for (tool, expected) in cases {
            assert_eq!(version(tool).as_deref(), Some(expected), "{tool}");
        }
    }

    #[test]
    fn other_tools_have_no_version() {
        for tool in [
            "Adobe Illustrator CS6 (Macintosh)",
            "Adobe Photoshop 26.0 (Macintosh)",
            "Adobe InDesignX 20.3",
            "Adobe InDesign",
            "Adobe InDesign (Macintosh)",
            "Adobe InDesign CC 2016",
            "Adobe InDesign 20.x",
            "",
        ] {
            assert_eq!(version(tool), None, "{tool}");
        }
    }
}
