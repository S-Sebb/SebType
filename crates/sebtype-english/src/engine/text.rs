//! Text, casing, apostrophe, punctuation, abbreviation, email-domain, and default layout helpers
//! for the English engine. Apache-2.0, SebType.

use std::cmp::Ordering;

use sebtype_core::{KeyRect, Layout};

use crate::decoder::DecoderWord;
use crate::dict::MAX_WORD_LENGTH;
use crate::store::NgramContext;
use crate::unicode::{
    has_camel_transition, is_latin_letter, is_lower_latin, is_unicode_letter, is_unicode_mark,
    is_unicode_number, is_upper_latin, to_lower_latin, to_upper_latin, utf8_decode, utf8_encode,
};

/// Common mail domains suggested after `"@"`, ordered by frequency.
pub(super) const EMAIL_DOMAINS: &[&str] = &[
    "gmail.com",
    "outlook.com",
    "hotmail.com",
    "yahoo.com",
    "icloud.com",
    "proton.me",
    "qq.com",
    "163.com",
    "126.com",
    "foxmail.com",
    "live.com",
    "aol.com",
    "gmx.com",
    "mail.com",
    "protonmail.com",
];

const ABBREVIATIONS: &[&str] = &[
    "abbr", "abbrev", "adm", "al", "approx", "apr", "assn", "aug", "ave", "avg", "bldg", "blvd",
    "capt", "cf", "ch", "cit", "cmdr", "co", "cont", "corp", "cpl", "dec", "dept", "dr", "eds",
    "eg", "eq", "esp", "esq", "etc", "excl", "ext", "feb", "fig", "fri", "gov", "govt", "ibid",
    "ie", "inc", "incl", "intl", "jr", "jul", "ln", "lt", "ltd", "maj", "messrs", "misc", "mlle",
    "mme", "mr", "mrs", "ms", "mt", "mx", "natl", "no", "nos", "nov", "oct", "p", "pp", "prof",
    "rd", "sect", "sep", "sept", "sgt", "sq", "sr", "st", "ste", "supt", "tel", "thur", "thurs",
    "tue", "tues", "univ", "v", "viz", "vol", "vols", "vs",
];

#[inline]
pub(super) fn desc_f32(a: f32, b: f32) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => b.total_cmp(&a),
    }
}

#[inline]
pub(super) fn ascii_apostrophe(c: u32) -> u32 {
    if c == 0x2019 {
        b'\'' as u32
    } else {
        c
    }
}

pub(super) fn ascii_apostrophes_vec(cps: &[u32]) -> Vec<u32> {
    cps.iter().map(|&c| ascii_apostrophe(c)).collect()
}

pub(super) fn ascii_apostrophes_str(s: &str) -> String {
    let cps = ascii_apostrophes_vec(&utf8_decode(s));
    utf8_encode(&cps)
}

pub(super) fn curly_apostrophes(s: &str) -> String {
    let mut cps = utf8_decode(s);
    for c in &mut cps {
        if *c == b'\'' as u32 {
            *c = 0x2019;
        }
    }
    utf8_encode(&cps)
}

#[inline]
pub(super) fn is_letter(c: u32) -> bool {
    is_latin_letter(c)
}

#[inline]
pub(super) fn lower_case(c: u32) -> u32 {
    to_lower_latin(c)
}

#[inline]
pub(super) fn upper_case(c: u32) -> u32 {
    to_upper_latin(c)
}

#[inline]
pub(super) fn key_char(sym: u32) -> u32 {
    if sym >= 0x100_0000 {
        sym - 0x100_0000 // X11 Unicode keysyms
    } else if (0x20..0x100).contains(&sym) && sym != 0x7f {
        sym
    } else {
        0
    }
}

/// Separators that end a word and trigger autocorrect on space/punctuation.
#[inline]
pub(super) fn is_separator(c: u32) -> bool {
    matches!(
        c,
        0x20 | 0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d | 0x22
    )
}

/// Punctuation that joins the preceding word when typed right after picking a candidate.
#[inline]
pub(super) fn joins_word(c: u32) -> bool {
    matches!(
        c,
        0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d | 0x22
    )
}

/// Whether `next` should also delete the auto-space emitted after `select` + `joins_word(prev)`
/// (e.g. `select` + `...` forming `hello... `, `!!`, `?!`, or `hello). `), while preserving space
/// before an opening quote after comma/period (`He said, "hello"`).
#[inline]
pub(super) fn joins_after_joined_punct(prev: u32, next: u32) -> bool {
    let prev = ascii_apostrophe(prev);
    let next = ascii_apostrophe(next);
    if prev == b'.' as u32 && next == b'.' as u32 {
        return true;
    }
    if matches!(prev, 0x21 | 0x3f) && matches!(next, 0x21 | 0x3f) {
        return true;
    }
    matches!(prev, 0x29 | 0x5d | 0x7d | 0x22 | 0x27)
        && matches!(
            next,
            0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d
        )
}

/// Common leading-apostrophe English contractions (lowercase ASCII form, without leading `'`).
const LEADING_APOSTROPHE_CONTRACTIONS: &[&str] = &[
    "bout", "cause", "em", "n", "round", "scuse", "til", "tis", "twas", "twere", "twill", "twould",
];

/// Whether `word` (after ASCII apostrophe normalization) is a recognized leading-apostrophe
/// English contraction (`'em`, `'tis`, `'twas`, `'cause`, `'bout`, `'til`, `'90s`, etc.).
pub(crate) fn is_leading_apostrophe_contraction(word: &str) -> bool {
    let Some(rest) = word.strip_prefix('\'') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let bytes = rest.as_bytes();
    if bytes.len() == 3
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && matches!(bytes[2], b's' | b'S')
    {
        return true;
    }
    let lower = lower_case_word(rest);
    LEADING_APOSTROPHE_CONTRACTIONS
        .binary_search(&lower.as_str())
        .is_ok()
}

/// Whether the phantom space taken by an autocorrect revert should be restored before `c`.
pub(super) fn space_before_after_revert(c: u32) -> bool {
    if ascii_apostrophe(c) == b'\'' as u32 {
        return false;
    }
    !matches!(
        c,
        0x09 | 0x0a
            | 0x20
            | 0x00a0
            | 0x28
            | 0x29
            | 0x5b
            | 0x5d
            | 0x7b
            | 0x7d
            | 0x2a
            | 0x26
            | 0x3c
            | 0x3e
            | 0x2b
            | 0x3d
            | 0x7c
            | 0x2e
            | 0x2c
            | 0x3b
            | 0x3a
            | 0x21
            | 0x3f
            | 0x2f
            | 0x5f
            | 0x22
            | 0x2d
            | 0x23
            | 0x24
            | 0x60
            | 0x5c
            | 0x25
            | 0x00bf
            | 0x00a1
            | 0x2014
            | 0x2013
            | 0x201e
            | 0x201c
            | 0x201d
            | 0x00ab
            | 0x00bb
            | 0x2039
            | 0x203a
            | 0x2026
            | 0x061f
            | 0x060c
            | 0x061b
            | 0x7e
            | 0x00a9
            | 0x00ae
            | 0x00b0
            | 0x2122
    )
}

#[inline]
pub(super) fn keeps_phantom_space(c: u32) -> bool {
    matches!(
        c,
        0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d
    )
}

/// Whether `text` (before the cursor) ends inside a double quote or after a digit, where a double
/// quote receives no phantom space.
pub(super) fn inside_quote_or_after_digit(text: &str) -> bool {
    let cps = utf8_decode(text);
    let Some(&last) = cps.last() else {
        return false;
    };
    if (b'0' as u32..=b'9' as u32).contains(&last) {
        return true;
    }
    let is_space = |c: u32| {
        (0x09..=0x0d).contains(&c)
            || (0x1c..=0x20).contains(&c)
            || c == 0x1680
            || (0x2000..=0x2006).contains(&c)
            || (0x2008..=0x200a).contains(&c)
            || c == 0x2028
            || c == 0x2029
            || c == 0x205f
            || c == 0x3000
    };
    let mut prev = 0u32;
    let mut quotes = 0i32;
    for &c in cps.iter().rev() {
        if c == b'"' as u32 {
            quotes += 1;
            if is_space(prev) {
                return false; // closing quote
            }
        } else if c == b'\n' as u32 {
            break;
        }
        if is_space(c) && prev == b'"' as u32 {
            return true; // opening quote
        }
        if is_unicode_letter(c) && prev == b'"' as u32 {
            return false; // closing quote
        }
        prev = c;
    }
    quotes % 2 == 1
}

/// Whether `text` (on its current line before the cursor) has an unmatched opening single quote
/// (e.g. `'hello`, `He said 'hello world`, not `I don't`, `tell 'em`, or unquoted `tell`).
pub(super) fn inside_single_quote(text: &str) -> bool {
    let line = match text.rfind('\n') {
        Some(nl) => &text[nl + 1..],
        None => text,
    };
    let cps = utf8_decode(line);
    let is_space = |c: u32| {
        (0x09..=0x0d).contains(&c)
            || (0x1c..=0x20).contains(&c)
            || c == 0x1680
            || (0x2000..=0x2006).contains(&c)
            || (0x2008..=0x200a).contains(&c)
            || c == 0x2028
            || c == 0x2029
            || c == 0x205f
            || c == 0x3000
    };
    let is_word_ch = |c: u32| is_unicode_letter(c) || (b'0' as u32..=b'9' as u32).contains(&c);
    let mut in_quote = false;
    for i in 0..cps.len() {
        let raw = cps[i];
        let is_open_curly = raw == 0x2018;
        if !is_open_curly && ascii_apostrophe(raw) != b'\'' as u32 {
            continue;
        }
        let prev = if i > 0 { Some(cps[i - 1]) } else { None };
        let next = cps.get(i + 1).copied();
        let prev_boundary = prev.is_none_or(|p| {
            is_space(p) || matches!(p, 0x28 | 0x5b | 0x7b | 0x22 | 0x201c | 0x2d | 0x2014)
        });
        let next_word = next.is_some_and(is_word_ch);
        let prev_word = prev.is_some_and(|p| {
            is_word_ch(p) || matches!(p, 0x2e | 0x2c | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d)
        });
        let next_boundary = next.is_none_or(|n| {
            is_space(n)
                || matches!(
                    n,
                    0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f | 0x29 | 0x5d | 0x7d | 0x22 | 0x201d
                )
        });
        if !in_quote && prev_boundary && next_word {
            if is_open_curly {
                in_quote = true;
                continue;
            }
            let mut end = i + 1;
            while end < cps.len() && is_word_ch(cps[end]) {
                end += 1;
            }
            let mut tok = Vec::with_capacity(end - i);
            tok.push(b'\'' as u32);
            tok.extend_from_slice(&cps[i + 1..end]);
            if !is_leading_apostrophe_contraction(&utf8_encode(&tok)) {
                in_quote = true;
            }
        } else if in_quote && !is_open_curly && prev_word && next_boundary {
            in_quote = false;
        }
    }
    in_quote
}

/// Whether `cps` (two or more codepoints) are all capitals (`DONT`, `I'LL`; not `I`, `42`, or lowercase).
pub(super) fn in_capitals(cps: &[u32]) -> bool {
    cps.len() > 1
        && cps.iter().all(|&c| c == upper_case(c))
        && cps.iter().any(|&c| c != lower_case(c))
}

#[inline]
fn matches_ascii(cps: &[u32], s: &[u8]) -> bool {
    cps.len() == s.len() && cps.iter().zip(s).all(|(&c, &b)| c == b as u32)
}

/// Whether `cps` looks like intentional camelCase or PascalCase (e.g. `TypeScript`, `JavaScript`,
/// `GitHub`, `macOS`, `iPhone`, `iOS`, `eBay`, `SebType`, `camelCase`, `userId`, `LaTeX`) rather
/// than arbitrary/alternating mixed-case typos (`TeH`, `HeLo`, `WrOlD`, `iLl`, `IlL`).
pub(super) fn is_camel_case(cps: &[u32]) -> bool {
    let letters: &[u32] = match cps.iter().position(|&c| !is_letter(c)) {
        Some(pos) => &cps[..pos],
        None => cps,
    };
    if matches_ascii(letters, b"LaTeX")
        || matches_ascii(letters, b"TeX")
        || matches_ascii(letters, b"BibTeX")
    {
        return true;
    }
    if letters.len() < 3 || !has_camel_transition(letters) {
        return false;
    }
    let mut humps: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for i in 1..letters.len() {
        if is_lower_latin(letters[i - 1]) && is_upper_latin(letters[i]) {
            humps.push((start, i));
            start = i;
        }
    }
    humps.push((start, letters.len()));

    // Reject trailing single uppercase letter after lowercase (`TeH`, `IlL`, `WrOlD`) and any
    // 1-char uppercase hump after the first segment.
    if humps[1..].iter().any(|&(s, e)| e - s < 2) {
        return false;
    }

    let first_len = humps[0].1 - humps[0].0;
    let max_hump = humps.iter().map(|&(s, e)| e - s).max().unwrap_or(0);
    if is_lower_latin(letters[0]) {
        // Single-letter lowercase prefix (`iPhone`, `eBay`, `iOS`, `eSIM`, `gRPC`): require a
        // 3+ letter second hump or an ALL-CAPS acronym (`iOS`), rejecting `iLl` / `tEh` / `hElLo`.
        if first_len == 1 {
            let (s1, e1) = humps[1];
            let second_all_caps = letters[s1..e1].iter().all(|&c| is_upper_latin(c));
            if (e1 - s1) < 3 && !second_all_caps {
                return false;
            }
        }
        !(humps.len() >= 3 && max_hump <= 2)
    } else {
        // PascalCase (`TypeScript`, `GitHub`, `SebType`, `LeBron`, `DeShawn`, `WeChat`, `ChatGPT`):
        // reject short alternating patterns like `HeLo` or `AbCdEf`.
        letters.len() >= 5 && max_hump >= 3
    }
}

/// Whether `cps` has the ambiguous `[a-z][A-Z][a-z]+` single-lowercase-prefix TitleCase shape
/// (e.g. `wRold`, `hEllp`, `tHier`, `iPhone`, `eBay`). Unlike ALL-CAPS second humps (`iOS`, `gRPC`)
/// or multi-letter first humps (`TypeScript`, `macOS`), unknown words of this shape should not be
/// auto-preserved or auto-learned from a single unpicked occurrence.
pub(super) fn is_single_lower_title_shape(cps: &[u32]) -> bool {
    let letters: &[u32] = match cps.iter().position(|&c| !is_letter(c)) {
        Some(pos) => &cps[..pos],
        None => cps,
    };
    letters.len() >= 3
        && is_lower_latin(letters[0])
        && is_upper_latin(letters[1])
        && letters[2..].iter().all(|&c| is_lower_latin(c))
}

/// Whether `cps` is an apostrophe-prefixed proper noun (`O'Kowalski`, `D'Angelo`, `L'Oreal`,
/// `d'Artagnan`, `De'Aaron`): a 1–2 letter prefix before `'` followed by a TitleCase `[A-Z][a-z]{2,}`
/// or non-ambiguous `is_camel_case` stem. Rejects typo contractions (`don'T`, `can'T`, `i'M`, `o'BaC`).
pub(super) fn is_apostrophe_proper_name(cps: &[u32]) -> bool {
    let Some(apos) = cps.iter().position(|&c| !is_letter(c)) else {
        return false;
    };
    if ascii_apostrophe(cps[apos]) != b'\'' as u32 {
        return false;
    }
    let prefix = &cps[..apos];
    let stem = &cps[apos + 1..];
    if !(1..=2).contains(&prefix.len()) || stem.len() < 3 {
        return false;
    }
    if !prefix.iter().all(|&c| is_latin_letter(c)) || !stem.iter().all(|&c| is_latin_letter(c)) {
        return false;
    }
    if prefix.len() == 2 && !is_lower_latin(prefix[1]) {
        return false;
    }
    let stem_title = is_upper_latin(stem[0]) && stem[1..].iter().all(|&c| is_lower_latin(c));
    stem_title || (is_camel_case(stem) && !is_single_lower_title_shape(stem))
}

/// Whether `cps` is an intentional mixed-case identifier or proper noun (`is_camel_case` or
/// `is_apostrophe_proper_name`).
#[inline]
pub(super) fn is_intentional_mixed_case(cps: &[u32]) -> bool {
    is_camel_case(cps) || is_apostrophe_proper_name(cps)
}

/// Whether `exact_word` (case-sensitive, matching `RecentContext::matching_entries`'s `m.text`)
/// appears in `live_ctx` / `recent_text` exclusively inside technical/code tokens (tokens
/// containing a tech delimiter or digit, e.g. `foo_teh`, `foo-teh`, `@teh`) and never as a
/// standalone prose word. Returns `false` if the word does not appear in either text buffer
/// (e.g. direct `SessionCache` injection or a genuinely committed standalone case variant).
pub(super) fn word_only_in_tech_tokens(
    exact_word: &str,
    live_ctx: &str,
    recent_text: &str,
) -> bool {
    const PROSE_EDGE: &[char] = &[
        '(', ')', '[', ']', '{', '}', '"', ',', ';', '!', '?', '.', '\'', '\u{2018}', '\u{2019}',
        '\u{201c}', '\u{201d}',
    ];
    let mut saw_tech = false;
    for text in [live_ctx, recent_text] {
        for raw_tok in text.split_whitespace() {
            let tok = raw_tok.trim_matches(PROSE_EDGE);
            if tok.is_empty() {
                continue;
            }
            let has_tech = tok.as_bytes().iter().copied().any(is_tech_restraint_before);
            if !has_tech {
                if ascii_apostrophes_str(tok) == exact_word {
                    return false;
                }
                continue;
            }
            for seg in tok
                .split(|c: char| !(c.is_alphabetic() || ascii_apostrophe(c as u32) == b'\'' as u32))
            {
                let seg = seg.trim_matches(['\'', '\u{2019}']);
                if !seg.is_empty() && ascii_apostrophes_str(seg) == exact_word {
                    saw_tech = true;
                }
            }
        }
    }
    saw_tech
}

/// Whether `lower` is a known dot-abbreviation starter (e.g. `dr`, `mr`, `etc`, `vs`, `ph`).
#[inline]
pub(super) fn is_dot_abbrev_word(lower: &str) -> bool {
    lower == "ph" || ABBREVIATIONS.binary_search(&lower).is_ok()
}

/// Whether `b` (immediately before a composing word) is a digit or technical/code delimiter that
/// should suppress autocorrect and unpicked history learning on the following token.
#[inline]
pub(super) fn is_tech_restraint_before(b: u8) -> bool {
    b.is_ascii_digit()
        || matches!(
            b,
            b'.' | b'/'
                | b':'
                | b'_'
                | b'-'
                | b'\\'
                | b'='
                | b'+'
                | b'@'
                | b'$'
                | b'<'
                | b'>'
                | b'~'
                | b'`'
                | b'#'
                | b'|'
                | b'&'
                | b'%'
        )
}

pub(super) fn with_case(word: &str, typed: &[u32]) -> String {
    if typed.is_empty() || typed[0] == lower_case(typed[0]) {
        return word.to_owned();
    }
    let all_caps = in_capitals(typed);
    let mut cps = utf8_decode(word);
    // Preserve internal capitals (e.g. `iPhone`, `SebType`) unless typed in ALL CAPS.
    if !all_caps && cps.len() > 1 && cps[1..].iter().any(|&c| c != lower_case(c)) {
        return word.to_owned();
    }
    for (i, c) in cps.iter_mut().enumerate() {
        if all_caps || i == 0 {
            *c = upper_case(*c);
        } else {
            break;
        }
    }
    utf8_encode(&cps)
}

pub(super) fn lower_case_word(w: &str) -> String {
    let mut out = String::with_capacity(w.len());
    for ch in w.chars() {
        if let Some(lc) = char::from_u32(lower_case(ch as u32)) {
            out.push(lc);
        }
    }
    out
}

/// Keeps the best `capacity` words by score, then shorter codepoint length, then lexicographically;
/// deduplicates by spelling while retaining the higher score.
pub(super) fn add_result(results: &mut Vec<DecoderWord>, w: DecoderWord, capacity: usize) {
    let before = |a: &DecoderWord, b: &DecoderWord| -> Ordering {
        b.score
            .cmp(&a.score)
            .then_with(|| a.word.chars().count().cmp(&b.word.chars().count()))
            .then_with(|| a.word.cmp(&b.word))
    };
    if let Some(pos) = results.iter().position(|e| e.word == w.word) {
        if before(&w, &results[pos]) == Ordering::Less {
            results.remove(pos);
        } else {
            return;
        }
    }
    let at = results.partition_point(|e| before(e, &w) == Ordering::Less);
    if results.len() < capacity {
        results.insert(at, w);
        return;
    }
    if at == results.len() {
        return;
    }
    results.insert(at, w);
    results.pop();
}

/// Whether the period at `dot_pos` in `text` belongs to an ellipsis (`"..."`) or a non-sentence-ending
/// abbreviation (`"etc."`, `"vs."`, `"e.g."`, `"Mr."`) rather than ending a sentence.
pub(super) fn is_non_sentence_period(text: &str, dot_pos: usize) -> bool {
    let bytes = text.as_bytes();
    if dot_pos >= bytes.len() || bytes[dot_pos] != b'.' {
        return false;
    }
    let from = dot_pos.saturating_sub(32);
    let mut aligned = from;
    while aligned < dot_pos && !text.is_char_boundary(aligned) {
        aligned += 1;
    }
    let cps = utf8_decode(&text[aligned..dot_pos]);
    let mut start = cps.len();
    while start > 0 && is_unicode_letter(cps[start - 1]) {
        start -= 1;
    }
    // Ellipsis ("...") or multi-period abbreviation / domain ("e.g.", "i.e.", "U.S.", "Ph.D.")
    if start > 0 && cps[start - 1] == b'.' as u32 {
        return true;
    }
    if start == cps.len() {
        return false;
    }
    if start > 0 {
        let prev = cps[start - 1];
        if is_unicode_number(prev) || prev == b'_' as u32 || is_unicode_mark(prev) {
            return false;
        }
        if (prev == b'\'' as u32 || prev == 0x2019 || prev == b'-' as u32)
            && ((start > 1
                && (is_unicode_letter(cps[start - 2]) || is_unicode_number(cps[start - 2])))
                || (start == 1 && aligned > 0))
        {
            return false;
        }
    } else if aligned > 0 {
        return false;
    }
    let mut word = String::with_capacity(cps.len() - start);
    for &cp in &cps[start..] {
        if (b'A' as u32..=b'Z' as u32).contains(&cp) {
            word.push((cp as u8 + 32) as char);
        } else if (b'a' as u32..=b'z' as u32).contains(&cp) {
            word.push(cp as u8 as char);
        } else {
            return false;
        }
    }
    ABBREVIATIONS.binary_search(&word.as_str()).is_ok()
}

/// Up to two words before the cursor in the last line of `context`, nearest first.
pub(super) fn ngram_context(context: &str) -> NgramContext {
    let line = match context.rfind('\n') {
        Some(nl) => &context[nl + 1..],
        None => context,
    };
    let words: Vec<&str> = line.split([' ', '\t']).filter(|w| !w.is_empty()).collect();
    let mut ctx = NgramContext::default();
    let is_token_char = |ch: char| {
        let cp = ch as u32;
        is_letter(cp) || ch.is_ascii_digit() || ascii_apostrophe(cp) == b'\'' as u32
    };
    for i in 0..2 {
        let Some(at) = words.len().checked_sub(1 + i) else {
            if i == 0 {
                ctx.bos = true;
            }
            break;
        };
        let w = words[at];
        let last = *w.as_bytes().last().unwrap();
        if last == b'!' || last == b'?' || (last == b'.' && !is_non_sentence_period(w, w.len() - 1))
        {
            if i == 0 {
                ctx.bos = true;
            }
            break;
        }
        // Extract trailing Latin/digit/apostrophe run, breaking on non-ASCII script boundaries
        // (e.g. `像像wq侧式hello` -> `hello`), while rejecting ASCII symbol-joined tokens like
        // URLs, emails, or hyphenated numbers.
        let mut run_start = w.len();
        let mut char_count = 0usize;
        let mut has_letter = false;
        for (idx, ch) in w.char_indices().rev() {
            if !is_token_char(ch) {
                break;
            }
            run_start = idx;
            char_count += 1;
            if is_letter(ch as u32) {
                has_letter = true;
            }
        }
        if run_start == w.len() || !has_letter || char_count > MAX_WORD_LENGTH {
            break;
        }
        let crossed_script_boundary = run_start > 0;
        if crossed_script_boundary {
            let prev_ch = w[..run_start].chars().next_back().unwrap();
            if prev_ch.is_ascii() || is_letter(prev_ch as u32) {
                break;
            }
        }
        let tok = &w[run_start..];
        let tok_ascii = ascii_apostrophes_str(tok);
        if tok_ascii.starts_with('\'') && !is_leading_apostrophe_contraction(&tok_ascii) {
            break;
        }
        ctx.prev[i] = tok.to_owned();
        ctx.count = i + 1;
        if crossed_script_boundary {
            break;
        }
    }
    ctx
}

/// Default 1080×640 px QWERTY layout (108×160 px keys, with comma, space, and period on the bottom
/// row) used until the frontend sends its own geometry.
pub fn default_layout() -> Layout {
    let mut keys = Vec::with_capacity(29);
    let rows = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
    let indent = [0, 54, 162];
    for (r, row) in rows.iter().enumerate() {
        for (i, ch) in row.bytes().enumerate() {
            keys.push(KeyRect {
                code: ch as u32,
                x: indent[r] + (i as i32) * 108,
                y: (r as i32) * 160,
                width: 108,
                height: 160,
            });
        }
    }
    keys.push(KeyRect {
        code: b',' as u32,
        x: 162,
        y: 480,
        width: 108,
        height: 160,
    });
    keys.push(KeyRect {
        code: b' ' as u32,
        x: 270,
        y: 480,
        width: 540,
        height: 160,
    });
    keys.push(KeyRect {
        code: b'.' as u32,
        x: 810,
        y: 480,
        width: 108,
        height: 160,
    });
    Layout {
        width: 1080,
        height: 640,
        keys,
    }
}
