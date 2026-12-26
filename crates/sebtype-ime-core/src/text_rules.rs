//! Pure `Editor.kt` text-rule helpers: abbreviation/ellipsis-aware sentence auto-capitalisation (#728).

use crate::field_kind::{
    TYPE_TEXT_FLAG_CAP_CHARACTERS, TYPE_TEXT_FLAG_CAP_SENTENCES, TYPE_TEXT_FLAG_CAP_WORDS,
};
use crate::unicode_tables::{
    is_close_punct_or_final_quote, is_combining_mark, is_open_punct_or_initial_quote,
};

/// Sorted table of standard English abbreviations whose trailing period does not end a sentence (#728).
/// Multi-period forms (`e.g.`, `i.e.`, `U.S.`, `Ph.D.`) and ellipses (`...`) are handled structurally.
const NON_SENTENCE_ABBREVIATIONS: &[&str] = &[
    "abbr", "abbrev", "adm", "al", "approx", "apr", "assn", "aug", "ave", "avg", "bldg", "blvd",
    "capt", "cf", "ch", "cit", "cmdr", "co", "cont", "corp", "cpl", "dec", "dept", "dr", "eds",
    "eg", "eq", "esp", "esq", "etc", "excl", "ext", "feb", "fig", "fri", "gov", "govt", "ibid",
    "ie", "inc", "incl", "intl", "jr", "jul", "ln", "lt", "ltd", "maj", "messrs", "misc", "mlle",
    "mme", "mr", "mrs", "ms", "mt", "mx", "natl", "no", "nos", "nov", "oct", "p", "pp", "prof",
    "rd", "sect", "sep", "sept", "sgt", "sq", "sr", "st", "ste", "supt", "tel", "thur", "thurs",
    "tue", "tues", "univ", "v", "viz", "vol", "vols", "vs",
];

#[inline]
fn is_non_sentence_abbrev(word_lower: &str) -> bool {
    NON_SENTENCE_ABBREVIATIONS
        .binary_search(&word_lower)
        .is_ok()
}

#[inline]
fn is_opening_caps_punct(c: char) -> bool {
    c == '"' || c == '\'' || is_open_punct_or_initial_quote(c)
}

#[inline]
fn is_closing_caps_punct(c: char) -> bool {
    c == '"' || c == '\'' || is_close_punct_or_final_quote(c)
}

#[inline]
fn is_letter(c: char) -> bool {
    c.is_alphabetic()
}

#[inline]
fn is_digit(c: char) -> bool {
    c.is_numeric()
}

#[inline]
fn is_letter_or_digit(c: char) -> bool {
    c.is_alphanumeric()
}

/// Maps a UTF-16 code unit offset (as used by Android `CharSequence` / Kotlin `String`)
/// to a UTF-8 byte offset in `text`, clamping to `[0, text.len()]`.
/// If `utf16_offset` lands inside a surrogate pair, snaps to the start of that scalar.
fn utf16_to_byte_offset(text: &str, utf16_offset: i32) -> usize {
    if utf16_offset <= 0 {
        return 0;
    }
    let target = utf16_offset as usize;
    if text.is_ascii() {
        return target.min(text.len());
    }
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos >= target {
            return byte_idx;
        }
        let next = u16_pos + ch.len_utf16();
        if next > target {
            return byte_idx;
        }
        u16_pos = next;
    }
    text.len()
}

/// Whether `text` consists only of leading spaces/tabs followed by opening quotes/brackets.
pub fn is_only_caps_prefix(text: &str) -> bool {
    let mut s = text;
    while let Some(c) = s.chars().next_back() {
        if is_opening_caps_punct(c) {
            s = &s[..s.len() - c.len_utf8()];
        } else {
            break;
        }
    }
    while let Some(c) = s.chars().next_back() {
        if c == ' ' || c == '\t' {
            s = &s[..s.len() - c.len_utf8()];
        } else {
            break;
        }
    }
    s.is_empty()
}

/// Whether the period at UTF-8 byte index `dot_byte` in `text` belongs to an ellipsis (`...`)
/// or a non-sentence-ending abbreviation (`etc.`, `vs.`, `e.g.`, `Mr.`) (#728).
pub fn is_non_sentence_period_utf8(text: &str, dot_byte: usize, at_start: bool) -> bool {
    if dot_byte >= text.len() || !text.is_char_boundary(dot_byte) {
        return false;
    }
    if text.as_bytes()[dot_byte] != b'.' {
        return false;
    }

    let mut start = dot_byte;
    while let Some(ch) = text[..start].chars().next_back() {
        if !is_letter(ch) {
            break;
        }
        start -= ch.len_utf8();
    }

    // Ellipsis ("...") or multi-period abbreviation / domain ("e.g.", "i.e.", "U.S.", "Ph.D.")
    if start > 0 && text.as_bytes()[start - 1] == b'.' {
        return true;
    }
    if start == dot_byte {
        return false;
    }
    if start > 0 {
        if let Some(prev) = text[..start].chars().next_back() {
            if is_digit(prev) || prev == '_' || is_combining_mark(prev) {
                return false;
            }
            if prev == '\'' || prev == '\u{2019}' || prev == '-' {
                let before_prev = start - prev.len_utf8();
                if let Some(bp) = text[..before_prev].chars().next_back() {
                    if is_letter_or_digit(bp) {
                        return false;
                    }
                }
            }
        }
    } else if !at_start {
        return false;
    }

    let word = &text[start..dot_byte];
    if !word.is_ascii() {
        return false;
    }
    let lower = word.to_ascii_lowercase();
    is_non_sentence_abbrev(&lower)
}

/// UTF-16-indexed entry point matching Kotlin `isNonSentencePeriod(text, dotIndex, atStart)`.
pub fn is_non_sentence_period(text: &str, dot_utf16_index: i32, at_start: bool) -> bool {
    if dot_utf16_index < 0 {
        return false;
    }
    let byte_idx = utf16_to_byte_offset(text, dot_utf16_index);
    is_non_sentence_period_utf8(text, byte_idx, at_start)
}

/// Whether the next letter typed at UTF-8 byte `offset` in `text` should be auto-capitalised
/// for Android `caps_flags` (`TYPE_TEXT_FLAG_CAP_*`) (#728).
pub fn should_capitalise_utf8(text: &str, caps_flags: i32, offset: usize, at_start: bool) -> bool {
    if caps_flags == 0 {
        return false;
    }
    if (caps_flags & TYPE_TEXT_FLAG_CAP_CHARACTERS) != 0 {
        return true;
    }
    let words = (caps_flags & TYPE_TEXT_FLAG_CAP_WORDS) != 0;
    let sentences = (caps_flags & TYPE_TEXT_FLAG_CAP_SENTENCES) != 0;
    if !words && !sentences {
        return false;
    }

    let mut i = offset.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    while let Some(c) = text[..i].chars().next_back() {
        if is_opening_caps_punct(c) {
            i -= c.len_utf8();
        } else {
            break;
        }
    }
    let mut j = i;
    while let Some(c) = text[..j].chars().next_back() {
        if c == ' ' || c == '\t' {
            j -= c.len_utf8();
        } else {
            break;
        }
    }

    if j == 0 {
        return at_start || (!sentences && i != j);
    }
    if text[..j].ends_with('\n') {
        return true;
    }
    if i == j {
        return false;
    }
    if !sentences {
        return true;
    }

    while let Some(c) = text[..j].chars().next_back() {
        if is_closing_caps_punct(c) {
            j -= c.len_utf8();
        } else {
            break;
        }
    }
    if j == 0 {
        return false;
    }
    match text[..j].chars().next_back() {
        Some('!' | '?') => true,
        Some('.') => !is_non_sentence_period_utf8(text, j - 1, at_start),
        _ => false,
    }
}

/// UTF-16-indexed entry point matching Kotlin `shouldCapitalise(text, capsFlags, offset, atStart)`.
pub fn should_capitalise(text: &str, caps_flags: i32, offset_utf16: i32, at_start: bool) -> bool {
    let byte_offset = utf16_to_byte_offset(text, offset_utf16);
    should_capitalise_utf8(text, caps_flags, byte_offset, at_start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviations_table_is_sorted_and_unique() {
        for pair in NON_SENTENCE_ABBREVIATIONS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "NON_SENTENCE_ABBREVIATIONS not strictly sorted: {} vs {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn should_capitalise_respects_abbreviations_ellipses_and_flags() {
        let sentences = TYPE_TEXT_FLAG_CAP_SENTENCES;
        let words = TYPE_TEXT_FLAG_CAP_WORDS;
        let chars = TYPE_TEXT_FLAG_CAP_CHARACTERS;

        for text in [
            "etc. ",
            "Etc. ",
            "ETC. ",
            "apples, etc. ",
            "cats vs. ",
            "Cats VS. ",
            "Roe v. ",
            "V. ",
            "e.g. ",
            "E.g. ",
            "i.e. ",
            "I.e. ",
            "U.S. ",
            "Ph.D. ",
            "cf. ",
            "approx. ",
            "al. ",
            "Smith et al. ",
            "fig. ",
            "Fig. ",
            "no. ",
            "No. ",
            "vol. ",
            "Vol. ",
            "pp. ",
            "p. ",
            "Mr. ",
            "Mrs. ",
            "Ms. ",
            "Dr. ",
            "Prof. ",
            "Jr. ",
            "Sr. ",
            "St. ",
            "Inc. ",
            "Ltd. ",
            "Corp. ",
            "Co. ",
            "(etc.) ",
            "\"Mr.\" ",
            "etc. \"",
            "'Dr. ",
            "... ",
            "wait... ",
            "wait.. ",
            "wait… ",
        ] {
            assert!(
                !should_capitalise_utf8(text, sentences, text.len(), true),
                "expected no auto-cap after <{text}>"
            );
        }

        for text in [
            "",
            "   ",
            "\"",
            "(",
            "Hello.\n",
            "etc.\n",
            "etc.\n  ",
            "Hello. ",
            "Hello! ",
            "Hello? ",
            "etc! ",
            "vs? ",
            "Hello. \"",
            "\"Hello.\" ",
            "Hello.” ",
            "Hello. “",
            "1. ",
            "cat. ",
            "pop. ",
            "stop. ",
            "first. ",
            "disco. ",
            "metal. ",
            "piano. ",
            "I met Jan. ",
            "Thanks, Ed. ",
            "Thanks, hon. ",
            "With the bros. ",
            "Wait a sec. ",
            "10p. ",
            "foo_no. ",
            "O'Dr. ",
            "a-vs. ",
        ] {
            assert!(
                should_capitalise_utf8(text, sentences, text.len(), true),
                "expected auto-cap after <{text}>"
            );
        }

        assert!(!should_capitalise_utf8("Hello.", sentences, 6, true));
        assert!(!should_capitalise_utf8("etc.", sentences, 4, true));
        assert!(!should_capitalise_utf8("etc.", words, 4, true));

        assert!(should_capitalise_utf8("etc. ", words, 5, true));
        assert!(should_capitalise_utf8("wait... ", words, 8, true));
        assert!(should_capitalise_utf8("", words, 0, true));
        assert!(should_capitalise_utf8("etc.\n", words, 5, true));
        assert!(!should_capitalise_utf8(
            "hello ",
            words | sentences,
            6,
            true
        ));
        assert!(!should_capitalise_utf8("etc. ", words | sentences, 5, true));
        assert!(should_capitalise_utf8(
            "Hello. ",
            words | sentences,
            7,
            true
        ));
        assert!(should_capitalise_utf8("", words | sentences, 0, true));
        assert!(should_capitalise_utf8("etc.", chars, 4, true));
        assert!(!should_capitalise_utf8("Hello. ", 0, 7, true));

        // UTF-16 offset handling with astral emoji (2 UTF-16 code units).
        let emoji_sentence = "😀. next";
        // "😀" = 2 u16, "." = 1 u16, " " = 1 u16 -> offset 4 is right after space.
        assert!(should_capitalise(emoji_sentence, sentences, 4, true));
        assert!(!is_non_sentence_period(emoji_sentence, 2, true));

        assert!(is_only_caps_prefix("   \"(“"));
        assert!(!is_only_caps_prefix("a \""));
    }
}
