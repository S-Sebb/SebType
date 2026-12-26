//! Pure `Editor.kt` text-rule helpers: abbreviation/ellipsis-aware sentence auto-capitalisation (#728).
//!
//! All core checks scan backwards directly over borrowed UTF-16 slices (or combined
//! `(before_u16, preedit_utf8)` slices) with zero heap allocations and O(trailing-word) work,
//! matching Android `Character.isLetter` (`L*`) and `Character.isDigit` (`Nd`).

use crate::field_kind::{
    TYPE_TEXT_FLAG_CAP_CHARACTERS, TYPE_TEXT_FLAG_CAP_SENTENCES, TYPE_TEXT_FLAG_CAP_WORDS,
};
use crate::unicode_tables::{
    is_close_punct_or_final_quote, is_combining_mark, is_open_punct_or_initial_quote,
    is_unicode_digit, is_unicode_letter,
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

/// Longest entry in `NON_SENTENCE_ABBREVIATIONS` (`"abbrev"`, `"approx"`, `"messrs"` = 6 bytes).
const MAX_ABBREV_LEN: usize = 6;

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
    is_unicode_letter(c)
}

#[inline]
fn is_digit(c: char) -> bool {
    is_unicode_digit(c)
}

#[inline]
fn is_letter_or_digit(c: char) -> bool {
    is_unicode_letter(c) || is_unicode_digit(c)
}

/// Zero-allocation backward cursor over a UTF-16 prefix plus an optional UTF-8 tail.
/// Decodes UTF-16 surrogate pairs accurately (unpaired surrogates yield `'\u{FFFD}'`).
#[derive(Clone, Copy)]
struct RevCursor<'a> {
    u16_head: &'a [u16],
    u16_pos: usize,
    utf8_tail: &'a str,
    utf8_pos: usize,
}

impl<'a> RevCursor<'a> {
    #[inline]
    fn from_utf16(units: &'a [u16], end_units: usize) -> Self {
        Self {
            u16_head: units,
            u16_pos: end_units.min(units.len()),
            utf8_tail: "",
            utf8_pos: 0,
        }
    }

    #[inline]
    fn from_utf8(text: &'a str, end_bytes: usize) -> Self {
        let mut pos = end_bytes.min(text.len());
        while pos > 0 && !text.is_char_boundary(pos) {
            pos -= 1;
        }
        Self {
            u16_head: &[],
            u16_pos: 0,
            utf8_tail: text,
            utf8_pos: pos,
        }
    }

    #[inline]
    fn from_u16_and_utf8(u16_head: &'a [u16], utf8_tail: &'a str) -> Self {
        Self {
            u16_head,
            u16_pos: u16_head.len(),
            utf8_tail,
            utf8_pos: utf8_tail.len(),
        }
    }

    #[inline]
    fn is_at_start(&self) -> bool {
        self.utf8_pos == 0 && self.u16_pos == 0
    }

    #[inline]
    fn pos_key(&self) -> (usize, usize) {
        (self.u16_pos, self.utf8_pos)
    }

    /// Peeks the character immediately before the cursor without advancing.
    #[inline]
    fn peek_prev(&self) -> Option<char> {
        let mut copy = *self;
        copy.prev()
    }

    /// Steps backward by one Unicode scalar value (matching `Character.codePointBefore`).
    #[inline]
    fn prev(&mut self) -> Option<char> {
        if self.utf8_pos > 0 {
            let ch = self.utf8_tail[..self.utf8_pos].chars().next_back()?;
            self.utf8_pos -= ch.len_utf8();
            return Some(ch);
        }
        if self.u16_pos == 0 {
            return None;
        }
        let low = self.u16_head[self.u16_pos - 1];
        if (0xDC00..=0xDFFF).contains(&low) && self.u16_pos >= 2 {
            let high = self.u16_head[self.u16_pos - 2];
            if (0xD800..=0xDBFF).contains(&high) {
                self.u16_pos -= 2;
                let cp = 0x10000 + (((high as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                return Some(char::from_u32(cp).unwrap_or('\u{FFFD}'));
            }
        }
        self.u16_pos -= 1;
        Some(char::from_u32(low as u32).unwrap_or('\u{FFFD}'))
    }
}

/// Core backward check for whether a period right before `after_dot` is non-sentence-ending (#728).
/// Expects `before_dot` to be positioned immediately BEFORE the `'.'` character.
fn is_non_sentence_period_before_dot(mut cur: RevCursor<'_>, at_start: bool) -> bool {
    let mut rev_ascii = [0u8; MAX_ABBREV_LEN];
    let mut len = 0usize;
    let mut all_ascii = true;

    while let Some(ch) = cur.peek_prev() {
        if !is_letter(ch) {
            break;
        }
        cur.prev();
        if all_ascii && ch.is_ascii() && len < MAX_ABBREV_LEN {
            rev_ascii[len] = ch.to_ascii_lowercase() as u8;
        } else {
            all_ascii = false;
        }
        len += 1;
    }

    // Ellipsis ("...") or multi-period abbreviation / domain ("e.g.", "i.e.", "U.S.", "Ph.D.")
    if cur.peek_prev() == Some('.') {
        return true;
    }
    if len == 0 {
        return false;
    }
    if let Some(prev) = cur.prev() {
        if is_digit(prev) || prev == '_' || is_combining_mark(prev) {
            return false;
        }
        if prev == '\'' || prev == '\u{2019}' || prev == '-' {
            if let Some(bp) = cur.peek_prev() {
                if is_letter_or_digit(bp) {
                    return false;
                }
            }
        }
    } else if !at_start {
        return false;
    }

    if !all_ascii || len > MAX_ABBREV_LEN {
        return false;
    }
    let mut word = [0u8; MAX_ABBREV_LEN];
    for i in 0..len {
        word[i] = rev_ascii[len - 1 - i];
    }
    // SAFETY: Every byte in `word[..len]` is ASCII lowercase.
    let s = unsafe { std::str::from_utf8_unchecked(&word[..len]) };
    is_non_sentence_abbrev(s)
}

fn is_only_caps_prefix_cursor(mut cur: RevCursor<'_>) -> bool {
    while let Some(c) = cur.peek_prev() {
        if is_opening_caps_punct(c) {
            cur.prev();
        } else {
            break;
        }
    }
    while let Some(c) = cur.peek_prev() {
        if c == ' ' || c == '\t' {
            cur.prev();
        } else {
            break;
        }
    }
    cur.is_at_start()
}

fn should_capitalise_cursor(mut cur: RevCursor<'_>, caps_flags: i32, at_start: bool) -> bool {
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

    while let Some(c) = cur.peek_prev() {
        if is_opening_caps_punct(c) {
            cur.prev();
        } else {
            break;
        }
    }
    let after_open = cur.pos_key();
    while let Some(c) = cur.peek_prev() {
        if c == ' ' || c == '\t' {
            cur.prev();
        } else {
            break;
        }
    }
    let skipped_space = cur.pos_key() != after_open;

    if cur.is_at_start() {
        return at_start || (!sentences && skipped_space);
    }
    if cur.peek_prev() == Some('\n') {
        return true;
    }
    if !skipped_space {
        return false;
    }
    if !sentences {
        return true;
    }

    while let Some(c) = cur.peek_prev() {
        if is_closing_caps_punct(c) {
            cur.prev();
        } else {
            break;
        }
    }
    let Some(term) = cur.prev() else {
        return false;
    };
    match term {
        '!' | '?' => true,
        '.' => !is_non_sentence_period_before_dot(cur, at_start),
        _ => false,
    }
}

/// Zero-allocation UTF-16 check for `isOnlyCapsPrefix`.
pub fn is_only_caps_prefix_utf16(units: &[u16]) -> bool {
    is_only_caps_prefix_cursor(RevCursor::from_utf16(units, units.len()))
}

/// Whether `text` consists only of leading spaces/tabs followed by opening quotes/brackets.
pub fn is_only_caps_prefix(text: &str) -> bool {
    is_only_caps_prefix_cursor(RevCursor::from_utf8(text, text.len()))
}

/// Zero-allocation UTF-16 check for `isNonSentencePeriod(text, dotIndex, atStart)` (#728).
pub fn is_non_sentence_period_utf16(units: &[u16], dot_utf16_index: i32, at_start: bool) -> bool {
    if dot_utf16_index < 0 {
        return false;
    }
    let idx = dot_utf16_index as usize;
    if idx >= units.len() || units[idx] != b'.' as u16 {
        return false;
    }
    is_non_sentence_period_before_dot(RevCursor::from_utf16(units, idx), at_start)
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
    is_non_sentence_period_before_dot(RevCursor::from_utf8(text, dot_byte), at_start)
}

/// Maps a UTF-16 code unit offset to a UTF-8 byte offset in `text`, clamping to `[0, text.len()]`.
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

/// UTF-16-indexed entry point on a UTF-8 `&str` matching Kotlin `isNonSentencePeriod`.
pub fn is_non_sentence_period(text: &str, dot_utf16_index: i32, at_start: bool) -> bool {
    if dot_utf16_index < 0 {
        return false;
    }
    let byte_idx = utf16_to_byte_offset(text, dot_utf16_index);
    is_non_sentence_period_utf8(text, byte_idx, at_start)
}

/// Zero-allocation UTF-16 check for `shouldCapitalise(text, capsFlags, offset, atStart)` (#728).
pub fn should_capitalise_utf16(
    units: &[u16],
    caps_flags: i32,
    offset_utf16: i32,
    at_start: bool,
) -> bool {
    let end = offset_utf16.max(0) as usize;
    should_capitalise_cursor(RevCursor::from_utf16(units, end), caps_flags, at_start)
}

/// Zero-allocation check over `(before_u16, preedit_utf8)` for `EngineTextModel` (#728).
pub fn should_capitalise_u16_and_tail(
    before_u16: &[u16],
    preedit_utf8: &str,
    caps_flags: i32,
    at_start: bool,
) -> bool {
    should_capitalise_cursor(
        RevCursor::from_u16_and_utf8(before_u16, preedit_utf8),
        caps_flags,
        at_start,
    )
}

/// Whether the next letter typed at UTF-8 byte `offset` in `text` should be auto-capitalised
/// for Android `caps_flags` (`TYPE_TEXT_FLAG_CAP_*`) (#728).
pub fn should_capitalise_utf8(text: &str, caps_flags: i32, offset: usize, at_start: bool) -> bool {
    should_capitalise_cursor(RevCursor::from_utf8(text, offset), caps_flags, at_start)
}

/// UTF-16-indexed entry point on a UTF-8 `&str` matching Kotlin `shouldCapitalise`.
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
        assert!(NON_SENTENCE_ABBREVIATIONS
            .iter()
            .all(|s| s.len() <= MAX_ABBREV_LEN));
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
            // Java Character.isDigit('²') and Character.isDigit('½') are false (Unicode No, not Nd),
            // so abbreviations preceded by superscripts/fractions stay non-sentence-ending.
            "²Mr. ",
            "½no. ",
        ] {
            let u16s: Vec<u16> = text.encode_utf16().collect();
            assert!(
                !should_capitalise_utf8(text, sentences, text.len(), true),
                "utf8: expected no auto-cap after <{text}>"
            );
            assert!(
                !should_capitalise_utf16(&u16s, sentences, u16s.len() as i32, true),
                "utf16: expected no auto-cap after <{text}>"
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
            // Decimal digits (Nd) like Arabic-Indic ٠ (U+0660) match Java Character.isDigit == true.
            "٠p. ",
            // Roman numeral Ⅰ (U+2160, Unicode Nl) is not a Java letter (L*), so not an abbreviation.
            "Ⅰ. ",
        ] {
            let u16s: Vec<u16> = text.encode_utf16().collect();
            assert!(
                should_capitalise_utf8(text, sentences, text.len(), true),
                "utf8: expected auto-cap after <{text}>"
            );
            assert!(
                should_capitalise_utf16(&u16s, sentences, u16s.len() as i32, true),
                "utf16: expected auto-cap after <{text}>"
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
        let emoji_u16: Vec<u16> = emoji_sentence.encode_utf16().collect();
        assert!(should_capitalise(emoji_sentence, sentences, 4, true));
        assert!(should_capitalise_utf16(&emoji_u16, sentences, 4, true));
        assert!(!is_non_sentence_period(emoji_sentence, 2, true));
        assert!(!is_non_sentence_period_utf16(&emoji_u16, 2, true));

        // Combined (before_u16, preedit_utf8) scan across boundary.
        let before: Vec<u16> = "apples, etc".encode_utf16().collect();
        assert!(!should_capitalise_u16_and_tail(
            &before, ". ", sentences, true
        ));
        let before2: Vec<u16> = "Hello".encode_utf16().collect();
        assert!(should_capitalise_u16_and_tail(
            &before2, ". ", sentences, true
        ));

        let pref_u16: Vec<u16> = "   \"(“".encode_utf16().collect();
        assert!(is_only_caps_prefix("   \"(“"));
        assert!(is_only_caps_prefix_utf16(&pref_u16));
        assert!(!is_only_caps_prefix("a \""));
    }
}
