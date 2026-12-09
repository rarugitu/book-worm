//! Canonical text, word tokens and sentences (PRD §5, "Canonical text";
//! DF-6).

use std::borrow::Cow;
use std::ops::Range;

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

/// The text without punctuation: its words, one space apart. This is the
/// comparison key when punctuation changes are ignored (RP-4).
///
/// Punctuation separates words as a space does, so "tak—nie" and "tak —
/// nie" compare equal, while "e-mail" and "email" do not: their words
/// differ.
pub fn without_punctuation(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in tokens(text) {
        if is_punctuation(token) || token.chars().all(char::is_whitespace) {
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

/// Abbreviations that never end a sentence, because they stand before the
/// word they belong to: titles before a name, and "for example" and its
/// kin. UAX #29 ends a sentence after them when a capital follows ("Dr.
/// Smith", "np. Kraków"). Compared without case.
///
/// The list is short on purpose. Abbreviations that can also end a
/// sentence stay out, such as "r." (rok), "St." and "No.", and so do those
/// that are also words, such as "ul" and "im".
const ABBREVIATIONS: &[&str] = &[
    "dr", "mr", "mrs", "ms", "prof", "e.g", "i.e", // English
    "np", "tzw", "ks", "św", // Polish; "dr" and "prof" serve both
];

/// Number of sentences: see [`sentences`].
pub fn sentence_count(text: &str) -> usize {
    sentences(text).len()
}

/// The sentences of a paragraph's canonical text, by Unicode sentence
/// boundaries (UAX #29) with these fixes for Polish and English:
///
/// - "…" ends a sentence before a capital, as "..." does.
/// - A spaced dash after the end of a sentence, followed by a capital,
///   starts a new sentence, as in Polish dialogue: "— Nie wiem — odparła.
///   — Może jutro." is two sentences.
/// - A sentence does not start with a lowercase letter: "„Tak!” rzekł" and
///   "“What?” she asked" are one sentence each.
/// - A stretch with no letters is not a sentence of its own: "1. Wstęp"
///   and "See p. 12." are one sentence each.
/// - A sentence does not end with an initial ("J. R. R. Tolkien") or with
///   one of a few [`ABBREVIATIONS`] ("Dr. Smith"). The English pronoun "I"
///   is not an initial.
///
/// UAX #29 still errs after other abbreviations followed by a capital:
/// "W 1990 r. Polska" and "o godz. 12.30" are two sentences each.
///
/// The sentences keep their trailing spaces, so together they give the
/// text back. Text without a letter or a digit has no sentences.
pub fn sentences(text: &str) -> Vec<&str> {
    let view = sentence_view(text);
    // The view keeps every character's length in bytes, so its boundaries
    // are character boundaries of the text; the filter only guards slicing.
    let starts: Vec<usize> = view
        .split_sentence_bound_indices()
        .map(|(start, _)| start)
        .filter(|&start| text.is_char_boundary(start))
        .collect();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    // Whether the last range holds a letter.
    let mut lettered = false;
    for (k, &start) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(text.len());
        let piece = &text[start..end];
        match ranges.last_mut() {
            Some(last) if continues(&text[last.clone()], lettered, piece) => {
                last.end = end;
                lettered = lettered || has_letter(piece);
            }
            _ => {
                ranges.push(start..end);
                lettered = has_letter(piece);
            }
        }
    }
    ranges
        .into_iter()
        .map(|range| &text[range])
        .filter(|sentence| sentence.chars().any(char::is_alphanumeric))
        .collect()
}

/// The text as UAX #29 should read it: "…" as "...", and a dash that
/// opens a sentence ([`opens_sentence`]) as U+2015, which UAX #29 does not
/// read as continuing one. Both swaps keep the length in bytes of every
/// character, so the boundaries found in the view fit the text.
fn sentence_view(text: &str) -> Cow<'_, str> {
    if !text.contains(['…', '—', '–']) {
        return Cow::Borrowed(text);
    }
    let mut view = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        match c {
            '…' => view.push_str("..."),
            '—' | '–' if opens_sentence(text, i, c) => view.push('\u{2015}'),
            _ => view.push(c),
        }
    }
    Cow::Owned(view)
}

/// True for a dash with a space on each side and a capital after it, as
/// in Polish dialogue. UAX #29 reads a dash after the end of a sentence as
/// part of it (rule SB8a); this dash starts the next one.
fn opens_sentence(text: &str, at: usize, dash: char) -> bool {
    let Some(after) = text[at + dash.len_utf8()..].strip_prefix(' ') else {
        return false;
    };
    let word = after.trim_start_matches(|c: char| !c.is_alphanumeric() && !c.is_whitespace());
    text[..at].ends_with(' ') && word.chars().next().is_some_and(char::is_uppercase)
}

/// True when `next`, a UAX #29 sentence, belongs to the sentence before it.
/// `lettered` tells whether `previous` holds a letter.
fn continues(previous: &str, lettered: bool, next: &str) -> bool {
    !lettered || !has_letter(next) || starts_lowercase(next) || ends_with_abbreviation(previous)
}

fn has_letter(text: &str) -> bool {
    text.chars().any(char::is_alphabetic)
}

/// True when the text's first letter or digit is a lowercase letter.
fn starts_lowercase(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphanumeric())
        .is_some_and(char::is_lowercase)
}

/// True when the text ends with an initial or a listed abbreviation, and
/// its full stop.
fn ends_with_abbreviation(text: &str) -> bool {
    let Some(stem) = text.trim_end().strip_suffix('.') else {
        return false;
    };
    let Some(word) = stem.split_word_bounds().next_back() else {
        return false;
    };
    let mut chars = word.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c.is_uppercase() && c != 'I',
        _ => ABBREVIATIONS.contains(&word.to_lowercase().as_str()),
    }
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

    #[test]
    fn punctuation_between_words_separates_them() {
        assert_eq!(without_punctuation("tak—nie"), "tak nie");
        assert_eq!(without_punctuation("Ala,ma"), without_punctuation("Ala, ma"));
        assert_ne!(without_punctuation("e-mail"), without_punctuation("email"));
        // Marks inside a word token stay: UAX #29 keeps "e.g" and "3.14" whole.
        assert_eq!(without_punctuation("e.g. 3.14"), "e.g 3.14");
    }

    /// The sentences of `text`, without their trailing spaces.
    fn split(text: &str) -> Vec<&str> {
        sentences(text).into_iter().map(str::trim_end).collect()
    }

    #[test]
    fn sentences_follow_unicode_boundaries() {
        let text = "Ala ma kota. Ola ma psa! Czy to prawda?";
        assert_eq!(sentences(text).concat(), text);
        assert_eq!(split(text), ["Ala ma kota.", "Ola ma psa!", "Czy to prawda?"]);
        assert_eq!(split("Is it? Yes. Fine!"), ["Is it?", "Yes.", "Fine!"]);
        assert_eq!(
            split("Powiedział: „Idę.” Potem wyszedł."),
            ["Powiedział: „Idę.”", "Potem wyszedł."]
        );
        // A dash after "!" continues the sentence (rule SB8a).
        assert_eq!(split("— Tak! — krzyknął."), ["— Tak! — krzyknął."]);
        assert_eq!(split("About this edition"), ["About this edition"]);
    }

    #[test]
    fn abbreviations_before_a_lowercase_word_do_not_end_a_sentence() {
        // UAX #29 alone gets these right (rule SB8).
        for text in [
            "Kupiłam owoce, np. jabłka i gruszki.",
            "Use a short form, e.g. the first word.",
            "Obchodzono 10. rocznicę ślubu.",
        ] {
            assert_eq!(split(text), [text]);
        }
    }

    #[test]
    fn listed_abbreviations_and_initials_do_not_end_a_sentence() {
        // UAX #29 alone ends a sentence after each abbreviation here.
        for text in [
            "Odwiedził wiele miast, np. Kraków i Gdańsk.",
            "Use a proper noun, e.g. London or Paris.",
            "Dr. Smith arrived late.",
            "Mr. and Mrs. Brown left.",
            "Wykład prowadził prof. Nowak z Krakowa.",
            "Mszę odprawił ks. Jan, a potem św. Piotr przemówił.",
            "Pisał o tym A. Mickiewicz.",
            "J. R. R. Tolkien wrote it.",
        ] {
            assert_eq!(split(text), [text]);
        }
        assert_eq!(
            split("Dr. Smith arrived. He sat down."),
            ["Dr. Smith arrived.", "He sat down."]
        );
        // The pronoun "I" often ends a sentence; it is not an initial.
        assert_eq!(split("So did I. Then we left."), ["So did I.", "Then we left."]);
    }

    #[test]
    fn other_abbreviations_before_a_capital_still_end_a_sentence() {
        // Known errors, kept: "r." (rok) and "godz." can also end a
        // sentence, as in the second example.
        assert_eq!(split("W 1990 r. Polska była inna."), ["W 1990 r.", "Polska była inna."]);
        assert_eq!(
            split("Urodził się w 1990 r. Potem wyjechał."),
            ["Urodził się w 1990 r.", "Potem wyjechał."]
        );
        assert_eq!(
            split("Spotkanie o godz. 12.30 w sali nr 5. Proszę być."),
            ["Spotkanie o godz.", "12.30 w sali nr 5.", "Proszę być."]
        );
    }

    #[test]
    fn numbers_in_sentences() {
        // Decimal points never end a sentence (rule SB6).
        assert_eq!(
            split("Liczba 3.14 to przybliżenie. Kosztowało 1,000.50 zł."),
            ["Liczba 3.14 to przybliżenie.", "Kosztowało 1,000.50 zł."]
        );
        assert_eq!(
            split("He was born in 1990. Then he left."),
            ["He was born in 1990.", "Then he left."]
        );
        // A number alone is not a sentence: UAX #29 splits after "1." and "12.".
        assert_eq!(split("1. Wstęp"), ["1. Wstęp"]);
        assert_eq!(split("See p. 12. Then go."), ["See p. 12.", "Then go."]);
        // A figure label stays a sentence of its own.
        assert_eq!(
            split("Fig. 1. The railway station at dusk, around 1930."),
            ["Fig. 1.", "The railway station at dusk, around 1930."]
        );
        assert_eq!(sentence_count("2024"), 1);
        assert_eq!(sentence_count("* * *"), 0);
    }

    #[test]
    fn ellipses_end_a_sentence_before_a_capital() {
        // UAX #29 treats "..." so, but not "…".
        assert_eq!(split("Czekał… Nikt nie przyszedł."), ["Czekał…", "Nikt nie przyszedł."]);
        assert_eq!(split("Czekał… i czekał."), ["Czekał… i czekał."]);
        assert_eq!(split("Wiesz…? Nie wiem."), ["Wiesz…?", "Nie wiem."]);
        assert_eq!(split("(…) Potem przyszła zima."), ["(…) Potem przyszła zima."]);
    }

    #[test]
    fn dialogue_sentences() {
        // A dash and a capital after a full stop start a new sentence.
        assert_eq!(
            split("— Nie wiem — odparła. — Może jutro."),
            ["— Nie wiem — odparła.", "— Może jutro."]
        );
        assert_eq!(
            split("– Nie wiem – odparła. – „Może” jutro."),
            ["– Nie wiem – odparła.", "– „Może” jutro."]
        );
        // A lowercase word after "!" or "?" continues the sentence.
        assert_eq!(split("„Tak!” rzekł stary."), ["„Tak!” rzekł stary."]);
        assert_eq!(split("“What?” she asked. “Now?”"), ["“What?” she asked.", "“Now?”"]);
    }
}
