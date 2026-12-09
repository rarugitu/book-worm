//! Canonical text and word tokens (PRD §5, "Canonical text").

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// Characters stored in InDesign text that never show as text: the
/// discretionary hyphen, zero-width spaces and joiners, the byte-order mark,
/// the object replacement character (where an anchored object sits) and
/// control characters other than whitespace.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' | '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{FFFC}'
    ) || (c.is_control() && !c.is_whitespace())
}

/// The canonical form of one paragraph's text: Unicode NFC, invisible
/// characters removed, and every run of whitespace (tabs, forced line
/// breaks, no-break and fixed-width spaces) turned into a single space, with
/// none at either end. Typographic spacing is formatting, which BookWorm
/// does not compare (PRD §1, "Diff scope").
pub fn canonical_paragraph(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for c in raw.nfc() {
        if is_invisible(c) {
            continue;
        }
        if c.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    out
}

/// Splits text at Unicode word boundaries (UAX #29): words, runs of spaces
/// and single punctuation marks each become a token. Concatenating the
/// tokens gives the text back.
pub fn tokens(text: &str) -> Vec<&str> {
    text.split_word_bounds().collect()
}

/// True when the token holds a letter or a digit.
pub fn is_word(token: &str) -> bool {
    token.chars().any(char::is_alphanumeric)
}

/// True when the token is punctuation or a symbol only.
pub fn is_punctuation(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| !c.is_alphanumeric() && !c.is_whitespace())
}

/// Number of words, by UAX #29 word boundaries.
pub fn word_count(text: &str) -> usize {
    text.unicode_words().count()
}

/// The text without punctuation, with spaces collapsed: the comparison key
/// when punctuation changes are ignored (RP-4).
pub fn without_punctuation(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in tokens(text) {
        if is_punctuation(token) {
            continue;
        }
        if token.chars().all(char::is_whitespace) {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push_str(token);
        }
    }
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_whitespace_and_trims() {
        assert_eq!(canonical_paragraph("  Ala\tma \u{2028} kota\u{00A0} "), "Ala ma kota");
    }

    #[test]
    fn removes_invisible_characters() {
        assert_eq!(canonical_paragraph("hy\u{00AD}phen\u{200B}ated\u{FEFF}"), "hyphenated");
        assert_eq!(canonical_paragraph("a\u{0007}b"), "ab");
    }

    #[test]
    fn composes_to_nfc() {
        // "zażółć gęślą" with combining marks becomes the precomposed form
        // ("ł" has no decomposition, so it is written as is).
        let decomposed = "zaz\u{0307}o\u{0301}łc\u{0301} ge\u{0328}s\u{0301}la\u{0328}";
        assert_eq!(canonical_paragraph(decomposed), "zażółć gęślą");
    }

    #[test]
    fn tokens_round_trip_and_classify() {
        let text = "Pan Tadeusz, czyli ostatni zajazd!";
        let t = tokens(text);
        assert_eq!(t.concat(), text);
        assert!(t.contains(&","));
        assert!(is_word("Tadeusz"));
        assert!(!is_word(" "));
        assert!(is_punctuation("!"));
        assert!(!is_punctuation("a"));
        assert_eq!(word_count(text), 5);
    }

    #[test]
    fn strips_punctuation_for_comparison() {
        assert_eq!(without_punctuation("Ala, ma kota."), "Ala ma kota");
        assert_eq!(without_punctuation("Ala ma kota"), "Ala ma kota");
        assert_eq!(without_punctuation("— Tak — rzekł."), "Tak rzekł");
    }
}
