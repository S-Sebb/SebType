//! Chinese settings, My words, learned-word stores (`zh_my_words.tsv`, `zh_learned.*`, `wb86_learned.*`),
//! one-time upgrade migration from v0.3.x Rime files, and sync-bridge snapshot helpers.

use crate::{patch, write_file};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

const SCHEMA_PATCH: &str = "rime_ice.custom.yaml";
pub const PHRASES: &str = "custom_phrase.txt";
const MARKER: &str = "# SebType: My words"; // as the phone writes it (ChineseMyWords)
/// The sync's record of My words (sebtype_sync.py's ZH_FILE, #272): named like Rime's snapshots, but
/// not learned words, so forget keeps it.
const SYNCED_WORDS: &str = "zh_my_words.userdb.txt";

// rime-ice's switches, by their place in rime_ice.schema.yaml.
const ASCII_PUNCT: &str = "switches/@1/reset";
const TRADITIONAL: &str = "switches/@2/reset";
const EMOJI: &str = "switches/@3/reset";
const ALGEBRA: &str = "speller/algebra/+";
/// An older Configurator's learning off (#374), as it wrote it: only removed (drop_old_learning).
const OLD_LEARNING_OFF: &str = "translator/enable_user_dict: false  # SebType: don't learn";
const PAGE_SIZE: &str = "menu/page_size";
/// SebType's page size on the PCs (Decisions #2, #163), which the setup scripts write into
/// rime_ice.custom.yaml; rime-ice's default.yaml has 5. Not default.custom.yaml: Rime puts its menu into every
/// schema, so a change there rebuilds all the data's prisms (#666).
const DEFAULT_PAGE_SIZE: i32 = 6;

/// The phone's fuzzy pinyin pairs (ChineseIMESettings.FuzzyPinyinModes): initial or final, two-way.
pub const FUZZY: [(&str, &str, bool, bool); 12] = [
    ("z", "zh", true, true),
    ("c", "ch", true, true),
    ("s", "sh", true, true),
    ("l", "n", true, true),
    ("f", "h", true, true),
    ("r", "l", true, false),
    ("k", "g", true, false),
    ("an", "ang", false, true),
    ("en", "eng", false, true),
    ("in", "ing", false, true),
    ("ian", "iang", false, true),
    ("uan", "uang", false, true),
];

/// sebtype.conf's `[Chinese] Fuzzy=` names, in the same order as `FUZZY` and `core/src/core.cpp`.
pub const FUZZY_NAMES: [&str; 12] = [
    "z_zh", "c_ch", "s_sh", "l_n", "f_h", "r_l", "k_g", "an_ang", "en_eng", "in_ing", "ian_iang",
    "uan_uang",
];

/// SebType's Pinyin learned-words native sync filename (`sync-server` accepts `*.userdb.txt`).
pub const ZH_LEARNED_SYNC_FILE: &str = "zh_learned.userdb.txt";
/// SebType's Wubi 86 learned-words sync filename (`sync-server` accepts `*.userdb.txt`).
pub const WUBI_SYNC_FILE: &str = "wb86_learned.userdb.txt";
/// Local synced filename read by `PinyinStore::reload()`.
pub const ZH_LEARNED_LOCAL_SYNC: &str = "zh_learned.txt";
/// Local synced filename read by `WubiStore::reload()`.
pub const WUBI_LOCAL_SYNC: &str = "wb86_learned.txt";
pub const MY_WORDS: &str = "zh_my_words.tsv";
pub const LEARNED_TSV: &str = "zh_learned.tsv";
pub const LEARNED_WAL: &str = "zh_learned.wal";
pub const LEARNED_FORGOTTEN: &str = "zh_learned.forgotten";
pub const WUBI_LEARNED_TSV: &str = "wb86_learned.tsv";
pub const WUBI_LEARNED_WAL: &str = "wb86_learned.wal";
pub const WUBI_LEARNED_FORGOTTEN: &str = "wb86_learned.forgotten";
pub const EARLIEST_TIME: i64 = 1_577_836_800; // 2020-01-01 00:00:00 UTC (core/src/pinyin_store.h)

pub fn fuzzy_label(i: usize) -> String {
    format!("{} = {}", FUZZY[i].0, FUZZY[i].1)
}

fn fuzzy_rules(i: usize) -> Vec<String> {
    let (a, b, initial, two_way) = FUZZY[i];
    let rule = |x: &str, y: &str| {
        if initial {
            format!("derive/^{x}/{y}/")
        } else {
            format!("derive/{x}$/{y}/")
        }
    };
    let mut rules = vec![rule(a, b)];
    if two_way {
        rules.push(rule(b, a));
    }
    rules
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chinese {
    pub traditional: bool,
    pub full_width_punctuation: bool,
    pub emoji: bool,
    pub fuzzy: Vec<bool>,
    pub page_size: i32,
    pub wubi_pinyin_fallback: bool,
    pub wubi_dynamic_freq: bool,
}

impl Default for Chinese {
    fn default() -> Self {
        Chinese {
            traditional: false,
            full_width_punctuation: true,
            emoji: true,
            fuzzy: vec![false; FUZZY.len()],
            page_size: DEFAULT_PAGE_SIZE,
            wubi_pinyin_fallback: true,
            wubi_dynamic_freq: false,
        }
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn read_optional(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

pub fn load(dir: &Path) -> Chinese {
    let schema = read(&dir.join(SCHEMA_PATCH));
    let rules = patch::block(&schema, ALGEBRA);
    Chinese {
        full_width_punctuation: patch::value(&schema, ASCII_PUNCT) != Some("1"),
        traditional: patch::value(&schema, TRADITIONAL) == Some("1"),
        emoji: patch::value(&schema, EMOJI) != Some("0"),
        fuzzy: (0..FUZZY.len())
            .map(|i| {
                fuzzy_rules(i)
                    .iter()
                    .all(|r| rules.contains(&format!("- {r}")))
            })
            .collect(),
        page_size: page_size(&schema),
        ..Chinese::default()
    }
}

/// Learning off as an older Configurator wrote it, which hid the learned words too (#374): known by its
/// comment, as an enable_user_dict someone wrote themselves is theirs. Learning is sebtype.conf's now
/// (crate::conf); only drop_old_learning removes this, once sebtype.conf holds it.
pub fn old_learning_off(dir: &Path) -> bool {
    read(&dir.join(SCHEMA_PATCH))
        .lines()
        .any(|l| l.trim() == OLD_LEARNING_OFF)
}
/// True when there was one (Rime then needs a redeploy).
pub fn drop_old_learning(dir: &Path) -> io::Result<bool> {
    if !old_learning_off(dir) {
        return Ok(false);
    }
    let path = dir.join(SCHEMA_PATCH);
    let text = read(&path);
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| l.trim() != OLD_LEARNING_OFF)
        .collect();
    write_file(&path, format!("{}\n", kept.join("\n")))
}

fn page_size(schema_patch: &str) -> i32 {
    patch::value(schema_patch, PAGE_SIZE)
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_PAGE_SIZE)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Word {
    pub word: String,
    pub pinyin: String,
    /// What the line has after the pinyin (a weight, a comment), and the lines without a word just above
    /// it (comments, blank lines): kept as they are when My words are saved (#410).
    #[serde(skip)]
    pub rest: String,
    #[serde(skip)]
    pub above: String,
}

impl Word {
    /// The same word: its spelling and pinyin (what else its line has goes with it).
    pub fn same(&self, other: &Word) -> bool {
        (&self.word, &self.pinyin) == (&other.word, &other.pinyin)
    }
}

/// The code Rime matches: lowercase pinyin letters only, so "Xiao Ming" and "xiao'ming" both work.
pub fn normalize_pinyin(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase())
        .collect()
}

pub fn valid_word(word: &str, pinyin: &str) -> bool {
    !word.trim().is_empty()
        && !word.contains(['\t', '\n'])
        && !pinyin.is_empty()
        && pinyin.chars().all(|c| c.is_ascii_lowercase())
}

pub fn words(dir: &Path) -> Vec<Word> {
    my_words(&read(&dir.join(PHRASES))).0
}

/// The words after the marker, and the lines without a word after the last one.
fn my_words(text: &str) -> (Vec<Word>, String) {
    let (mut words, mut above) = (vec![], String::new());
    for l in text.lines().skip_while(|l| *l != MARKER).skip(1) {
        let mut parts = l.splitn(3, '\t');
        match (parts.next(), parts.next()) {
            (Some(word), Some(pinyin)) if !l.starts_with('#') => words.push(Word {
                word: word.into(),
                pinyin: pinyin.into(),
                rest: parts.next().map_or(String::new(), |r| format!("\t{r}")),
                above: std::mem::take(&mut above),
            }),
            _ => above.push_str(&format!("{l}\n")),
        }
    }
    (words, above)
}

/// Saves the user's words in `custom_phrase.txt` (used by the `sebtype_sync.py` bridge folder).
pub fn save_words(dir: &Path, words: &[Word]) -> io::Result<bool> {
    let path = dir.join(PHRASES);
    let old = read(&path);
    let mut text: String = old
        .lines()
        .take_while(|l| *l != MARKER)
        .map(|l| format!("{l}\n"))
        .collect();
    text.push_str(MARKER);
    text.push('\n');
    for w in words {
        text.push_str(&format!(
            "{}{}\t{}{}\n",
            w.above,
            w.word.trim(),
            w.pinyin,
            w.rest
        ));
    }
    text.push_str(&my_words(&old).1);
    write_file(&path, &text)
}

/// Changes the word at i in all, keeping what else its line has (crate::put_in_place); returns the comment
/// lines that go to the end of My words (take_out).
pub fn edit_in(all: &mut Vec<Word>, i: usize, mut new: Word) -> String {
    (new.rest, new.above) = (all[i].rest.clone(), all[i].above.clone());
    let mut orphans = String::new();
    crate::put_in_place(all, i, new, Word::same, |all, j| {
        orphans.push_str(&take_out(all, j))
    });
    orphans
}

/// Takes out the entry at i. The comment lines above it stay, above the next entry, or else returned
/// for the end of My words.
pub fn take_out(all: &mut Vec<Word>, i: usize) -> String {
    let w = all.remove(i);
    match all.get_mut(i) {
        Some(next) => {
            next.above.insert_str(0, &w.above);
            String::new()
        }
        None => w.above,
    }
}

/// A file's name as case-insensitive lookup matches it on Windows.
fn file_name(name: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(windows) {
        name.to_ascii_lowercase().into()
    } else {
        name.into()
    }
}

/// Removes a file if it exists (missing file is `Ok(())`).
pub fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// True when `name` is a Wubi 86 learned-words synced snapshot (`wb86_learned.txt` or `wb86_learned.userdb.txt`).
fn is_wubi_snapshot_name(name: &str) -> bool {
    let lower = file_name(name);
    lower == WUBI_LOCAL_SYNC || lower == WUBI_SYNC_FILE
}

/// True when `name` is a Pinyin learned-words synced snapshot (excluding My words and Wubi snapshots).
fn is_pinyin_snapshot_name(name: &str) -> bool {
    let lower = file_name(name);
    lower != SYNCED_WORDS
        && !is_wubi_snapshot_name(name)
        && (lower == ZH_LEARNED_LOCAL_SYNC || lower.ends_with(".userdb.txt"))
}

/// Synced Pinyin learned snapshots inside `<bridge_dir>/sync/<dev>/` (excluding `zh_my_words.userdb.txt`
/// and `wb86_learned.userdb.txt`).
/// Propagates directory enumeration errors so unreadable sync trees are never silently skipped before deletion.
pub fn bridge_snapshots(bridge_dir: &Path) -> io::Result<Vec<PathBuf>> {
    bridge_snapshots_matching(bridge_dir, |name| {
        let lower = file_name(name);
        lower != SYNCED_WORDS && !is_wubi_snapshot_name(name) && lower.ends_with(".userdb.txt")
    })
}

/// Synced Wubi 86 learned snapshots (`wb86_learned.userdb.txt`) inside `<bridge_dir>/sync/<dev>/`.
/// Propagates directory enumeration errors so unreadable sync trees are never silently skipped before deletion.
pub fn wubi_bridge_snapshots(bridge_dir: &Path) -> io::Result<Vec<PathBuf>> {
    bridge_snapshots_matching(bridge_dir, is_wubi_snapshot_name)
}

fn bridge_snapshots_matching(
    bridge_dir: &Path,
    matches_name: impl Fn(&str) -> bool,
) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let bridge_sync = bridge_dir.join("sync");
    let devs = match fs::read_dir(&bridge_sync) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for dev in devs {
        let dev = dev?;
        let dp = dev.path();
        match fs::metadata(&dp) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
        for f in fs::read_dir(&dp)? {
            let f = f?;
            let fp = f.path();
            match fs::metadata(&fp) {
                Ok(m) if m.is_file() => {}
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
            let name = f.file_name().to_string_lossy().to_string();
            if matches_name(&name) {
                out.push(fp);
            }
        }
    }
    out.sort();
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum YamlValue {
    Null,
    Str(String),
    Other,
}

/// Parses a YAML single-quoted scalar starting at the opening `'`.
/// Returns `(decoded, rest_after_closing_quote)`.
fn parse_yaml_single_quoted(s: &str) -> Result<(String, &str), String> {
    let mut chars = s
        .strip_prefix('\'')
        .ok_or("expected single quote")?
        .char_indices();
    let mut out = String::new();
    while let Some((i, ch)) = chars.next() {
        if ch == '\'' {
            let rest = &s[1 + i + 1..];
            if rest.starts_with('\'') {
                out.push('\'');
                chars.next();
            } else {
                return Ok((out, rest));
            }
        } else {
            out.push(ch);
        }
    }
    Err("unterminated single-quoted string".into())
}

/// Parses a YAML double-quoted scalar starting at the opening `"`.
/// Returns `(decoded, rest_after_closing_quote)`.
fn parse_yaml_double_quoted(s: &str) -> Result<(String, &str), String> {
    let inner = s.strip_prefix('"').ok_or("expected double quote")?;
    let mut chars = inner.char_indices();
    let mut out = String::new();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, &inner[i + 1..])),
            '\\' => {
                let Some((_, esc)) = chars.next() else {
                    return Err("unterminated escape in double-quoted string".into());
                };
                match esc {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '/' => out.push('/'),
                    '0' => out.push('\0'),
                    'a' => out.push('\x07'),
                    'b' => out.push('\x08'),
                    't' | '\t' => out.push('\t'),
                    'n' => out.push('\n'),
                    'v' => out.push('\x0b'),
                    'f' => out.push('\x0c'),
                    'r' => out.push('\r'),
                    'e' => out.push('\x1b'),
                    ' ' => out.push(' '),
                    'N' => out.push('\u{0085}'),
                    '_' => out.push('\u{00a0}'),
                    'L' => out.push('\u{2028}'),
                    'P' => out.push('\u{2029}'),
                    'x' | 'u' | 'U' => {
                        let digits = match esc {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        };
                        let mut hex = String::with_capacity(digits);
                        for _ in 0..digits {
                            let Some((_, h)) = chars.next() else {
                                return Err("short unicode escape".into());
                            };
                            hex.push(h);
                        }
                        let code = u32::from_str_radix(&hex, 16)
                            .map_err(|_| "invalid hex escape".to_string())?;
                        let decoded = char::from_u32(code)
                            .ok_or_else(|| "invalid unicode scalar".to_string())?;
                        out.push(decoded);
                    }
                    other => return Err(format!("unknown escape \\{other}")),
                }
            }
            _ => out.push(ch),
        }
    }
    Err("unterminated double-quoted string".into())
}

fn trailing_comment_or_empty(rest: &str) -> bool {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    trimmed.is_empty() || trimmed.starts_with('#')
}

/// Strips a YAML inline comment (`#` preceded by space/tab) from a plain scalar and trims edges.
fn strip_plain_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'#' && (i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') {
            return s[..i].trim_end_matches([' ', '\t']);
        }
    }
    s.trim_end_matches([' ', '\t'])
}

/// Validates that a single-line flow collection (`[...]` or `{...}`) is syntactically balanced.
fn validate_flow(s: &str) -> Result<(), String> {
    let mut stack = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' => {
                let (_, rest) = parse_yaml_single_quoted(&s[i..])?;
                i = s.len() - rest.len();
                continue;
            }
            b'"' => {
                let (_, rest) = parse_yaml_double_quoted(&s[i..])?;
                i = s.len() - rest.len();
                continue;
            }
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b']' | b'}' => {
                if stack.pop() != Some(bytes[i]) {
                    return Err("mismatched flow delimiter".into());
                }
                if stack.is_empty() {
                    if !trailing_comment_or_empty(&s[i + 1..]) {
                        return Err("trailing tokens after flow value".into());
                    }
                    return Ok(());
                }
            }
            b'#' if i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t' => break,
            _ => {}
        }
        i += 1;
    }
    if stack.is_empty() {
        Ok(())
    } else {
        Err("unterminated flow collection".into())
    }
}

/// Classifies an untagged YAML 1.2 Core Schema plain scalar.
fn classify_plain_scalar(s: &str) -> YamlValue {
    if matches!(s, "" | "~" | "null" | "Null" | "NULL") {
        return YamlValue::Null;
    }
    if matches!(s, "true" | "True" | "TRUE" | "false" | "False" | "FALSE") {
        return YamlValue::Other;
    }
    // YAML 1.2 integers: decimal, hex (0x...), octal (0o...)
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) {
        return YamlValue::Other;
    }
    if let Some(hex) = s.strip_prefix("0x") {
        if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return YamlValue::Other;
        }
    }
    if let Some(oct) = s.strip_prefix("0o") {
        if !oct.is_empty() && oct.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return YamlValue::Other;
        }
    }
    // YAML 1.2 floats (.inf, .nan, decimal/exponent floats)
    if matches!(
        unsigned,
        ".inf" | ".Inf" | ".INF" | ".nan" | ".NaN" | ".NAN"
    ) {
        return YamlValue::Other;
    }
    if unsigned.contains(['.', 'e', 'E']) && s.parse::<f64>().is_ok() {
        return YamlValue::Other;
    }
    YamlValue::Str(s.to_string())
}

fn is_doc_marker(line: &str, marker: &str) -> bool {
    line.strip_prefix(marker)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

/// Parses a YAML block scalar (`|` or `>`, with optional chomp `-`/`+` and indent `1`..=`9`).
fn parse_yaml_block_scalar(
    header: &str,
    lines: &[&str],
    idx: &mut usize,
) -> Result<String, String> {
    #[derive(Clone, Copy)]
    enum Chomp {
        Clip,
        Strip,
        Keep,
    }
    let folded = header.starts_with('>');
    let rest = &header[1..];
    let indicator_end = rest.find([' ', '\t']).unwrap_or(rest.len());
    let indicators = &rest[..indicator_end];
    if !trailing_comment_or_empty(&rest[indicator_end..]) {
        return Err("invalid block scalar header".into());
    }
    let mut chomp = None;
    let mut explicit_indent = None;
    for ch in indicators.chars() {
        match ch {
            '-' if chomp.is_none() => chomp = Some(Chomp::Strip),
            '+' if chomp.is_none() => chomp = Some(Chomp::Keep),
            '1'..='9' if explicit_indent.is_none() => {
                explicit_indent = Some((ch as u8 - b'0') as usize)
            }
            _ => return Err("invalid block scalar indicator".into()),
        }
    }
    let chomp = chomp.unwrap_or(Chomp::Clip);

    let mut raw_lines: Vec<&str> = Vec::new();
    let mut detected_indent = explicit_indent;
    while *idx < lines.len() {
        let line = lines[*idx];
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        let all_spaces = spaces == line.len();
        if all_spaces {
            raw_lines.push(line);
            *idx += 1;
            continue;
        }
        let indent = match detected_indent {
            Some(n) => n,
            None => {
                if spaces == 0 {
                    break;
                }
                detected_indent = Some(spaces);
                spaces
            }
        };
        if spaces < indent {
            break;
        }
        raw_lines.push(line);
        *idx += 1;
    }

    let indent = detected_indent.unwrap_or(0);
    let stripped: Vec<&str> = raw_lines
        .into_iter()
        .map(|l| {
            let spaces = l.bytes().take_while(|&b| b == b' ').count();
            if spaces == l.len() {
                if spaces > indent {
                    &l[indent..]
                } else {
                    ""
                }
            } else {
                &l[indent..]
            }
        })
        .collect();

    let Some(last_non_empty) = stripped.iter().rposition(|l| !l.is_empty()) else {
        return Ok(match chomp {
            Chomp::Keep => "\n".repeat(stripped.len()),
            Chomp::Strip | Chomp::Clip => String::new(),
        });
    };
    let trailing_empty = stripped.len() - 1 - last_non_empty;
    let content = &stripped[..=last_non_empty];

    let mut out = String::new();
    if !folded {
        for (i, line) in content.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
    } else {
        let mut i = 0;
        while i < content.len() {
            let line = content[i];
            if line.is_empty() {
                let mut blanks = 0;
                while i + blanks < content.len() && content[i + blanks].is_empty() {
                    blanks += 1;
                }
                let prev_more = i > 0 && content[i - 1].starts_with([' ', '\t']);
                let next_more = content
                    .get(i + blanks)
                    .is_some_and(|l| l.starts_with([' ', '\t']));
                let newlines = if i == 0 || prev_more || next_more {
                    blanks + usize::from(i > 0)
                } else {
                    blanks
                };
                for _ in 0..newlines {
                    out.push('\n');
                }
                i += blanks;
                continue;
            }
            if i > 0 && !content[i - 1].is_empty() {
                let prev_more = content[i - 1].starts_with([' ', '\t']);
                let cur_more = line.starts_with([' ', '\t']);
                out.push(if prev_more || cur_more { '\n' } else { ' ' });
            }
            out.push_str(line);
            i += 1;
        }
    }

    match chomp {
        Chomp::Strip => {}
        Chomp::Clip => out.push('\n'),
        Chomp::Keep => {
            out.push('\n');
            for _ in 0..trailing_empty {
                out.push('\n');
            }
        }
    }
    Ok(out)
}

/// Parses a top-level YAML mapping (as used by Rime's `installation.yaml`, #396).
/// Rejects multiple documents, duplicate keys, non-mapping root nodes, and malformed scalars.
fn parse_installation_yaml(text: &str) -> Result<HashMap<String, YamlValue>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut map = HashMap::new();
    let mut anchors: HashMap<String, YamlValue> = HashMap::new();
    let mut seen_doc_start = false;
    let mut seen_content = false;
    let mut seen_null_root = false;
    let mut seen_doc_end = false;
    let mut idx = 0;

    while idx < lines.len() {
        let raw = lines[idx];
        idx += 1;
        let trimmed = raw.trim_matches([' ', '\t']);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if seen_doc_end {
            return Err("not one YAML mapping".into());
        }
        if !seen_doc_start && !seen_content && raw.starts_with('%') {
            continue;
        }
        if is_doc_marker(raw, "---") {
            if seen_doc_start || seen_content {
                return Err("not one YAML mapping".into());
            }
            seen_doc_start = true;
            let rest = raw[3..].trim_start_matches([' ', '\t']);
            if !rest.is_empty() && !rest.starts_with('#') {
                if matches!(
                    strip_plain_comment(rest),
                    "~" | "null" | "Null" | "NULL" | "{}"
                ) {
                    seen_null_root = true;
                    seen_content = true;
                } else {
                    return Err("not one YAML mapping".into());
                }
            }
            continue;
        }
        if is_doc_marker(raw, "...") {
            seen_doc_end = true;
            continue;
        }
        if seen_null_root {
            return Err("not one YAML mapping".into());
        }
        if raw.starts_with([' ', '\t']) {
            return Err("unexpected indentation".into());
        }
        if raw == "-" || raw.starts_with("- ") || raw.starts_with("-\t") || raw.starts_with('[') {
            return Err("not one YAML mapping".into());
        }
        if !seen_content
            && matches!(
                strip_plain_comment(raw),
                "~" | "null" | "Null" | "NULL" | "{}"
            )
        {
            seen_null_root = true;
            seen_content = true;
            continue;
        }

        // Parse top-level key and ':' separator.
        let (key, after_colon) = if raw.starts_with('\'') {
            let (k, rest) = parse_yaml_single_quoted(raw)?;
            let rest = rest.trim_start_matches([' ', '\t']);
            let after = rest
                .strip_prefix(':')
                .filter(|r| r.is_empty() || r.starts_with([' ', '\t']))
                .ok_or_else(|| "not one YAML mapping".to_string())?;
            (k, after)
        } else if raw.starts_with('"') {
            let (k, rest) = parse_yaml_double_quoted(raw)?;
            let rest = rest.trim_start_matches([' ', '\t']);
            let after = rest
                .strip_prefix(':')
                .filter(|r| r.is_empty() || r.starts_with([' ', '\t']))
                .ok_or_else(|| "not one YAML mapping".to_string())?;
            (k, after)
        } else {
            let bytes = raw.as_bytes();
            let colon = (0..bytes.len())
                .find(|&i| {
                    bytes[i] == b':'
                        && (i + 1 == bytes.len() || bytes[i + 1] == b' ' || bytes[i + 1] == b'\t')
                })
                .ok_or_else(|| "not one YAML mapping".to_string())?;
            let k = raw[..colon].trim_end_matches([' ', '\t']);
            if k.is_empty() || k.contains(['[', ']', '{', '}']) {
                return Err("not one YAML mapping".into());
            }
            (k.to_string(), &raw[colon + 1..])
        };

        if map.contains_key(&key) {
            return Err(format!("duplicate key {key:?}"));
        }
        seen_content = true;

        let mut val = after_colon.trim_start_matches([' ', '\t']);
        // Optional YAML node properties (`!tag` and/or `&anchor`, in either order).
        let mut tag: Option<&str> = None;
        let mut anchor: Option<&str> = None;
        loop {
            if val.starts_with('!') && tag.is_none() {
                let end = val.find([' ', '\t']).unwrap_or(val.len());
                tag = Some(&val[..end]);
                val = val[end..].trim_start_matches([' ', '\t']);
            } else if let Some(rest) = val.strip_prefix('&') {
                if anchor.is_some() {
                    return Err("duplicate anchor on node".into());
                }
                let end = rest.find([' ', '\t']).unwrap_or(rest.len());
                let name = &rest[..end];
                if name.is_empty() || name.contains(['[', ']', '{', '}', ',']) {
                    return Err("invalid anchor name".into());
                }
                anchor = Some(name);
                val = rest[end..].trim_start_matches([' ', '\t']);
            } else {
                break;
            }
        }
        let tag_str = matches!(tag, Some("!!str" | "!<tag:yaml.org,2002:str>"));
        let tag_null = matches!(tag, Some("!!null" | "!<tag:yaml.org,2002:null>"));
        let tag_other = tag.is_some() && !tag_str && !tag_null;

        let parsed = if let Some(rest) = val.strip_prefix('*') {
            if tag.is_some() || anchor.is_some() {
                return Err("alias node cannot carry tag or anchor properties".into());
            }
            let end = rest.find([' ', '\t']).unwrap_or(rest.len());
            let name = &rest[..end];
            if name.is_empty()
                || name.contains(['[', ']', '{', '}', ','])
                || !trailing_comment_or_empty(&rest[end..])
            {
                return Err("invalid alias syntax".into());
            }
            anchors
                .get(name)
                .cloned()
                .ok_or_else(|| format!("unknown alias *{name}"))?
        } else if val.starts_with(['|', '>']) {
            let block = parse_yaml_block_scalar(val, &lines, &mut idx)?;
            if tag_other {
                YamlValue::Other
            } else if tag_null {
                YamlValue::Null
            } else {
                YamlValue::Str(block)
            }
        } else if val.is_empty() || val.starts_with('#') {
            // Check for indented nested block under this key (ignored unless referenced as string).
            let mut has_nested = false;
            while idx < lines.len() {
                let next = lines[idx];
                let next_trimmed = next.trim_matches([' ', '\t']);
                if next_trimmed.is_empty() || next_trimmed.starts_with('#') {
                    idx += 1;
                } else if next.starts_with([' ', '\t']) {
                    has_nested = true;
                    idx += 1;
                } else {
                    break;
                }
            }
            if has_nested || tag_other {
                YamlValue::Other
            } else if tag_str {
                YamlValue::Str(String::new())
            } else {
                YamlValue::Null
            }
        } else if val.starts_with('\'') {
            let (s, rest) = parse_yaml_single_quoted(val)?;
            if !trailing_comment_or_empty(rest) {
                return Err("trailing characters after single-quoted string".into());
            }
            if tag_other {
                YamlValue::Other
            } else if tag_null {
                YamlValue::Null
            } else {
                YamlValue::Str(s)
            }
        } else if val.starts_with('"') {
            let (s, rest) = parse_yaml_double_quoted(val)?;
            if !trailing_comment_or_empty(rest) {
                return Err("trailing characters after double-quoted string".into());
            }
            if tag_other {
                YamlValue::Other
            } else if tag_null {
                YamlValue::Null
            } else {
                YamlValue::Str(s)
            }
        } else if val.starts_with(['[', '{']) {
            validate_flow(val)?;
            YamlValue::Other
        } else {
            let plain = strip_plain_comment(val);
            if tag_str {
                YamlValue::Str(plain.to_string())
            } else if tag_null {
                YamlValue::Null
            } else if tag_other {
                YamlValue::Other
            } else {
                classify_plain_scalar(plain)
            }
        };

        if let Some(name) = anchor {
            anchors.insert(name.to_string(), parsed.clone());
        }
        map.insert(key, parsed);
    }

    Ok(map)
}

/// installation.yaml's top-level entries; none when there is no file yet (before Rime's first start). An
/// error when it isn't one YAML mapping (a key twice too): what Rime makes of that isn't guessed.
fn installation(dir: &Path) -> io::Result<HashMap<String, YamlValue>> {
    let file = dir.join("installation.yaml");
    let text = match fs::read_to_string(&file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        r => r?,
    };
    parse_installation_yaml(&text)
        .map_err(|why| io::Error::other(format!("{}: {why}", file.display())))
}

/// Rime's sync folder: installation.yaml's sync_dir, else `<dir>/sync` (Rime's deployment_tasks.cc). Only
/// a missing or null sync_dir is the default and only a text a path: anything else (a tag that doesn't fit,
/// a number, a list) is refused, and a relative path too, which Rime takes from its working directory.
pub fn sync_folder(dir: &Path) -> io::Result<PathBuf> {
    let sync = match installation(dir)?.get("sync_dir") {
        None | Some(YamlValue::Null) => return Ok(dir.join("sync")),
        Some(YamlValue::Str(v)) => PathBuf::from(v),
        Some(other) => {
            return Err(io::Error::other(format!(
                "installation.yaml's sync_dir {other:?} isn't a path"
            )))
        }
    };
    if !sync.is_absolute() {
        return Err(io::Error::other(format!(
            "installation.yaml's sync_dir {sync:?} is relative, so the folder Rime syncs is unknown"
        )));
    }
    Ok(sync)
}

/// The `installation_id` stored in `<dir>/installation.yaml`, if present.
pub fn installation_id(dir: &Path) -> Option<String> {
    match installation(dir).ok()?.get("installation_id")? {
        YamlValue::Str(v) if !v.is_empty() => Some(v.clone()),
        _ => None,
    }
}

/// Ensures `<dir>/installation.yaml` exists with a valid `installation_id` (preserving one from
/// `legacy_rime_dir` if available so sync keeps the same device folder across upgrades).
#[cfg_attr(not(test), allow(dead_code))]
pub fn ensure_installation_id(dir: &Path, legacy_rime_dir: Option<&Path>) -> io::Result<String> {
    if let Some(id) = installation_id(dir) {
        return Ok(id);
    }
    let id = legacy_rime_dir
        .and_then(installation_id)
        .unwrap_or_else(generate_device_id);
    write_file(
        &dir.join("installation.yaml"),
        format!("installation_id: \"{id}\"\n"),
    )?;
    Ok(id)
}

/// Prepares `<bridge>` for `sebtype_sync.py --rime-dir`: when `<bridge>/installation.yaml` does not
/// yet exist and legacy Rime has a sync folder, seeds `<bridge>/sync/<dev>/` once with own & peer
/// `mozc_dictionary.txt` and `zh_my_words.userdb.txt` baselines (plus peer `*.userdb.txt` snapshots
/// when Chinese learned words have not already been forgotten) so the first sync after upgrading
/// preserves 3-way merge baselines and never resurrects locally deleted Japanese or Chinese words.
/// Writes `<bridge>/installation.yaml` last so a partial copy retries cleanly.
pub fn prepare_sync_bridge(
    bridge: &Path,
    zh_dir: &Path,
    legacy_rime_dir: &Path,
) -> io::Result<String> {
    if let Some(id) = installation_id(bridge) {
        return Ok(id);
    }
    let own_id = installation_id(zh_dir)
        .or_else(|| installation_id(legacy_rime_dir))
        .unwrap_or_else(generate_device_id);
    if legacy_rime_dir.is_dir() {
        let rime_sync =
            sync_folder(legacy_rime_dir).unwrap_or_else(|_| legacy_rime_dir.join("sync"));
        let zh_forgotten = zh_dir.join(LEARNED_FORGOTTEN).is_file();
        if rime_sync.is_dir() {
            for dev in fs::read_dir(&rime_sync)? {
                let dev = dev?;
                let dp = dev.path();
                if !dp.is_dir() {
                    continue;
                }
                let dev_name = dev.file_name();
                let is_own = dev_name.to_string_lossy() == own_id.as_str();
                for f in fs::read_dir(&dp)? {
                    let f = f?;
                    let fp = f.path();
                    if !fp.is_file() {
                        continue;
                    }
                    let fname = f.file_name();
                    let name = fname.to_string_lossy();
                    let lower = file_name(&name);
                    let is_baseline = lower == "mozc_dictionary.txt" || lower == SYNCED_WORDS;
                    let is_peer_learned =
                        !is_own && !zh_forgotten && lower.ends_with(".userdb.txt");
                    if !is_baseline && !is_peer_learned {
                        continue;
                    }
                    let dst = bridge.join("sync").join(&dev_name).join(&fname);
                    if !dst.exists() {
                        let bytes = fs::read(&fp)?;
                        write_file(&dst, bytes)?;
                    }
                }
            }
        }
    }
    write_file(
        &bridge.join("installation.yaml"),
        format!("installation_id: \"{own_id}\"\n"),
    )?;
    Ok(own_id)
}

fn generate_device_id() -> String {
    let mut b = [0u8; 16];
    let filled = fs::File::open("/dev/urandom")
        .and_then(|mut f| io::Read::read_exact(&mut f, &mut b))
        .is_ok();
    if !filled {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let pid = u128::from(std::process::id());
        let v = nanos ^ (pid << 64) ^ (pid.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        b = v.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

// --- SebType PinyinStore / WubiStore (`zh_my_words.tsv`, `zh_learned.tsv`, `wb86_learned.tsv`) ---

fn parse_store_words(text: &str) -> (Vec<Word>, String) {
    let (mut words, mut above) = (vec![], String::new());
    for l in text.lines() {
        let trimmed = l.trim_end_matches('\r');
        let mut parts = trimmed.splitn(3, '\t');
        match (parts.next(), parts.next()) {
            (Some(word), Some(pinyin)) if !trimmed.starts_with('#') && !word.trim().is_empty() => {
                words.push(Word {
                    word: word.into(),
                    pinyin: pinyin.into(),
                    rest: parts.next().map_or(String::new(), |r| format!("\t{r}")),
                    above: std::mem::take(&mut above),
                })
            }
            _ => above.push_str(&format!("{trimmed}\n")),
        }
    }
    (words, above)
}

pub fn store_words(dir: &Path) -> Vec<Word> {
    parse_store_words(&read(&dir.join(MY_WORDS))).0
}

/// Bundled rime-ice default phrases in `custom_phrase.txt` (above `# SebType: My words`), filtered out
/// during migration so only user-added phrases above and below the marker are migrated.
const RIME_ICE_DEFAULT_PHRASES: &[(&str, &str)] = &[
    ("噷", "hm"),
    ("呣", "m"),
    ("呒", "m"),
    ("有", "u"),
    ("又", "u"),
    ("由", "u"),
    ("一", "i"),
    ("以", "i"),
    ("已", "i"),
    ("亦", "i"),
    ("一个", "ig"),
    ("有个", "ug"),
    ("是一个", "sig"),
    ("有一个", "uig"),
    ("有一个", "uyig"),
    ("有一个", "uyige"),
    ("有没有", "umu"),
    ("有没有", "umeiu"),
    ("又有", "uu"),
    ("又又又", "uuu"),
    ("又双叒叕", "uuuu"),
    ("go", "go"),
    ("Golang", "golang"),
    ("Hugo", "hugo"),
    ("goto", "goto"),
    ("domain", "domain"),
    ("TODO", "todo"),
    ("Dota", "dota"),
    ("main", "main"),
    ("Amazon", "amazon"),
    ("NASA", "nasa"),
    ("gone", "gone"),
    ("Go程", "gocheng"),
    ("code", "code"),
    ("SOHO", "soho"),
];

/// All user-added phrases in `custom_phrase.txt` for migration: valid entries above `# SebType: My words`
/// (excluding bundled rime-ice defaults) plus every entry below `# SebType: My words`.
pub fn all_custom_phrases(dir: &Path) -> Vec<Word> {
    let text = read(&dir.join(PHRASES));
    let mut out = Vec::new();
    let mut after_marker = false;
    for l in text.lines() {
        let trimmed = l.trim_end_matches('\r');
        if trimmed == MARKER {
            after_marker = true;
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(3, '\t');
        let (Some(word), Some(pinyin)) = (parts.next(), parts.next()) else {
            continue;
        };
        let (word, pinyin) = (word.trim(), pinyin.trim());
        if word.is_empty() || pinyin.is_empty() {
            continue;
        }
        if !after_marker && RIME_ICE_DEFAULT_PHRASES.contains(&(word, pinyin)) {
            continue;
        }
        let w = Word {
            word: word.into(),
            pinyin: pinyin.into(),
            rest: parts.next().map_or(String::new(), |r| format!("\t{r}")),
            above: String::new(),
        };
        if !out.iter().any(|existing: &Word| existing.same(&w)) {
            out.push(w);
        }
    }
    out
}

pub fn save_store_words(dir: &Path, words: &[Word]) -> io::Result<bool> {
    save_store_with(dir, words, "")
}

fn save_store_with(dir: &Path, words: &[Word], orphans: &str) -> io::Result<bool> {
    let path = dir.join(MY_WORDS);
    let old = read(&path);
    let mut text = String::new();
    for w in words {
        text.push_str(&format!(
            "{}{}\t{}{}\n",
            w.above,
            w.word.trim(),
            w.pinyin,
            w.rest
        ));
    }
    text.push_str(orphans);
    text.push_str(&parse_store_words(&old).1);
    write_file(&path, &text)
}

pub fn add_store_word(dir: &Path, word: Word) -> io::Result<Vec<Word>> {
    let mut all = store_words(dir);
    all.push(word);
    save_store_words(dir, &all)?;
    Ok(all)
}

pub fn edit_store_word(
    dir: &Path,
    shown: &[Word],
    i: usize,
    new: Word,
) -> io::Result<Result<Vec<Word>, Vec<Word>>> {
    let mut all = store_words(dir);
    if all != shown {
        return Ok(Err(all));
    }
    let orphans = edit_in(&mut all, i, new);
    save_store_with(dir, &all, &orphans)?;
    Ok(Ok(all))
}

pub fn remove_store_word(dir: &Path, shown: &[Word], i: usize) -> io::Result<bool> {
    let mut all = store_words(dir);
    if all != shown {
        return Ok(false);
    }
    let orphans = take_out(&mut all, i);
    save_store_with(dir, &all, &orphans).map(|_| true)
}

/// Local synced Pinyin learned snapshots in `<dir>/sync/<dev>/` (excluding `zh_my_words.userdb.txt`
/// and Wubi snapshots).
/// Propagates directory enumeration errors so unreadable sync trees are never silently skipped before deletion.
pub fn store_synced_snapshots(dir: &Path) -> io::Result<Vec<PathBuf>> {
    store_synced_snapshots_matching(dir, is_pinyin_snapshot_name)
}

/// Local synced Wubi 86 learned snapshots (`wb86_learned.txt` / `wb86_learned.userdb.txt`) in `<dir>/sync/<dev>/`.
/// Propagates directory enumeration errors so unreadable sync trees are never silently skipped before deletion.
pub fn wubi_store_synced_snapshots(dir: &Path) -> io::Result<Vec<PathBuf>> {
    store_synced_snapshots_matching(dir, is_wubi_snapshot_name)
}

fn store_synced_snapshots_matching(
    dir: &Path,
    matches_name: impl Fn(&str) -> bool,
) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let sync_root = dir.join("sync");
    let devices = match fs::read_dir(&sync_root) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for dev in devices {
        let dev = dev?;
        let dp = dev.path();
        match fs::metadata(&dp) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
        for f in fs::read_dir(&dp)? {
            let f = f?;
            let fp = f.path();
            match fs::metadata(&fp) {
                Ok(m) if m.is_file() => {}
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
            let name = fp.file_name().unwrap_or_default().to_string_lossy();
            if matches_name(&name) {
                out.push(fp);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Pinyin learned files in SebType's Chinese user dir (`zh_learned.{tsv,wal}` and synced Pinyin
/// learned snapshots in `<dir>/sync/<dev>/`). Wubi learned files, watermarks (`*.forgotten`), and
/// My words (`zh_my_words.tsv`, `zh_my_words.userdb.txt`) stay untouched.
pub fn store_learned(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for name in [LEARNED_TSV, LEARNED_WAL] {
        let p = dir.join(name);
        if p.is_file() {
            out.push(p);
        }
    }
    out.extend(store_synced_snapshots(dir)?);
    out.sort();
    Ok(out)
}

/// Wubi 86 learned files in SebType's Chinese user dir (`wb86_learned.{tsv,wal}` and synced Wubi
/// learned snapshots in `<dir>/sync/<dev>/`). Pinyin learned files, watermarks (`*.forgotten`), and
/// My words (`zh_my_words.tsv`, `zh_my_words.userdb.txt`) stay untouched.
pub fn wubi_store_learned(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for name in [WUBI_LEARNED_TSV, WUBI_LEARNED_WAL] {
        let p = dir.join(name);
        if p.is_file() {
            out.push(p);
        }
    }
    out.extend(wubi_store_synced_snapshots(dir)?);
    out.sort();
    Ok(out)
}

#[derive(Default)]
struct ForgottenState {
    here: i64,
    devices: std::collections::BTreeMap<String, i64>,
}

fn parse_forgotten(text: &str) -> ForgottenState {
    let mut state = ForgottenState::default();
    let mut lines = text.lines();
    if let Some(first) = lines.next() {
        if let Ok(t) = first.trim().parse::<i64>() {
            state.here = t;
        }
    }
    for line in lines {
        if let Some((dev, ts)) = line.trim_end_matches('\r').split_once('\t') {
            if !dev.is_empty() {
                if let Ok(t) = ts.trim().parse::<i64>() {
                    state.devices.insert(dev.to_string(), t);
                }
            }
        }
    }
    state
}

fn format_forgotten(state: &ForgottenState) -> String {
    let mut out = format!("{}\n", state.here);
    for (dev, t) in &state.devices {
        out.push_str(&format!("{dev}\t{t}\n"));
    }
    out
}

fn merge_snapshot_watermarks(
    snaps: &[PathBuf],
    zh_wm: &mut ForgottenState,
    wb_wm: &mut ForgottenState,
) -> io::Result<(bool, bool)> {
    let (mut zh_changed, mut wb_changed) = (false, false);
    for snap in snaps {
        let Some(dev) = snap
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
        else {
            continue;
        };
        let fname = snap.file_name().unwrap_or_default().to_string_lossy();
        let lower = file_name(&fname);
        let text = match fs::read_to_string(snap) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if is_wubi_snapshot_name(&fname) {
            let max_t = parse_learned_tsv(&text)
                .iter()
                .map(|e| e.last_time)
                .max()
                .unwrap_or(0);
            let slot = wb_wm.devices.entry(dev).or_insert(0);
            if max_t > *slot || *slot == 0 {
                *slot = (*slot).max(max_t);
                wb_changed = true;
            }
        } else {
            let entries = if lower == ZH_LEARNED_LOCAL_SYNC || lower == ZH_LEARNED_SYNC_FILE {
                parse_learned_tsv(&text)
            } else {
                parse_rime_userdb_txt(&text)
            };
            let max_t = entries.iter().map(|e| e.last_time).max().unwrap_or(0);
            let slot = zh_wm.devices.entry(dev).or_insert(0);
            if max_t > *slot || *slot == 0 {
                *slot = (*slot).max(max_t);
                zh_changed = true;
            }
        }
    }
    Ok((zh_changed, wb_changed))
}

/// Persists per-device watermarks from on-disk synced snapshots into `zh_learned.forgotten` (and
/// `wb86_learned.forgotten` when Wubi snapshots are present) before removing those snapshots.
pub fn record_snapshot_watermarks(dir: &Path, snaps: &[PathBuf]) -> io::Result<()> {
    if snaps.is_empty() {
        return Ok(());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(EARLIEST_TIME, |d| d.as_secs() as i64);
    let mut zh_wm = parse_forgotten(&read_optional(&dir.join(LEARNED_FORGOTTEN))?);
    let mut wb_wm = parse_forgotten(&read_optional(&dir.join(WUBI_LEARNED_FORGOTTEN))?);
    let (zh_changed, wb_changed) = merge_snapshot_watermarks(snaps, &mut zh_wm, &mut wb_wm)?;
    if zh_changed || wb_changed {
        fs::create_dir_all(dir)?;
    }
    if zh_changed {
        if zh_wm.here == 0 {
            zh_wm.here = now;
        }
        write_file(&dir.join(LEARNED_FORGOTTEN), format_forgotten(&zh_wm))?;
    }
    if wb_changed {
        if wb_wm.here == 0 {
            wb_wm.here = now;
        }
        write_file(&dir.join(WUBI_LEARNED_FORGOTTEN), format_forgotten(&wb_wm))?;
    }
    Ok(())
}

/// Deletes SebType's Pinyin learned files (`zh_learned.{tsv,wal}` and synced Pinyin snapshots)
/// when no engine process is running, persisting `zh_learned.forgotten` watermarks so a future
/// sync pull never resurrects forgotten words. Leaves Wubi learned files untouched.
#[cfg_attr(windows, allow(dead_code))]
pub fn forget_store(dir: &Path) -> io::Result<usize> {
    let files = store_learned(dir)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(EARLIEST_TIME, |d| d.as_secs() as i64);

    let mut zh_wm = parse_forgotten(&read_optional(&dir.join(LEARNED_FORGOTTEN))?);
    let max_zh_own = read_store_learned(dir)
        .iter()
        .map(|e| e.last_time)
        .max()
        .unwrap_or(0);
    zh_wm.here = now.max(zh_wm.here + 1).max(max_zh_own);
    let mut wb_wm = ForgottenState::default();
    let snaps = store_synced_snapshots(dir)?;
    merge_snapshot_watermarks(&snaps, &mut zh_wm, &mut wb_wm)?;

    if !files.is_empty() || dir.is_dir() {
        fs::create_dir_all(dir)?;
        write_file(&dir.join(LEARNED_FORGOTTEN), format_forgotten(&zh_wm))?;
    }
    for p in &files {
        remove_if_present(p)?;
    }
    Ok(files.len())
}

/// Deletes SebType's Wubi 86 learned files (`wb86_learned.{tsv,wal}` and synced Wubi snapshots)
/// when no engine process is running, persisting `wb86_learned.forgotten` watermarks so a future
/// sync pull never resurrects forgotten Wubi words. Leaves Pinyin learned files untouched.
#[cfg_attr(windows, allow(dead_code))]
pub fn forget_wubi_store(dir: &Path) -> io::Result<usize> {
    let files = wubi_store_learned(dir)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(EARLIEST_TIME, |d| d.as_secs() as i64);

    let mut wb_wm = parse_forgotten(&read_optional(&dir.join(WUBI_LEARNED_FORGOTTEN))?);
    let max_wb_own = read_store_wubi_learned_raw(dir)
        .iter()
        .map(|e| e.last_time)
        .max()
        .unwrap_or(0);
    wb_wm.here = now.max(wb_wm.here + 1).max(max_wb_own);
    let mut zh_wm = ForgottenState::default();
    let snaps = wubi_store_synced_snapshots(dir)?;
    merge_snapshot_watermarks(&snaps, &mut zh_wm, &mut wb_wm)?;

    if !files.is_empty() || dir.is_dir() {
        fs::create_dir_all(dir)?;
        write_file(&dir.join(WUBI_LEARNED_FORGOTTEN), format_forgotten(&wb_wm))?;
    }
    for p in &files {
        remove_if_present(p)?;
    }
    Ok(files.len())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedEntry {
    pub code: String,
    pub text: String,
    pub commits: i64,
    pub last_time: i64,
    pub deleted: bool,
}

pub fn normalize_rime_time(t: i64) -> i64 {
    if t >= EARLIEST_TIME {
        t
    } else {
        EARLIEST_TIME + t.max(1)
    }
}

/// Parses one Rime userdb entry (`code \ttext` -> `c=N d=F t=T`) from LevelDB or `.userdb.txt`.
pub fn parse_rime_userdb_entry(key: &str, value: &str) -> Option<LearnedEntry> {
    if key.is_empty() || key.starts_with('\x01') || key.starts_with('#') {
        return None;
    }
    let (raw_code, raw_text) = key.split_once('\t')?;
    let code: String = raw_code.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = raw_text.trim_end_matches('\r');
    if code.is_empty() || text.is_empty() || text.contains(['\t', '\n', '\r']) {
        return None;
    }
    let (mut c, mut t, mut saw_c) = (0i64, 0i64, false);
    for tok in value.split_whitespace() {
        if let Some(v) = tok.strip_prefix("c=") {
            if let Ok(n) = v.parse::<i64>() {
                c = n;
                saw_c = true;
            }
        } else if let Some(v) = tok.strip_prefix("t=") {
            if let Ok(n) = v.parse::<i64>() {
                t = n;
            }
        }
    }
    if !saw_c {
        return None;
    }
    let deleted = c <= 0;
    Some(LearnedEntry {
        code,
        text: text.to_string(),
        commits: if deleted {
            0
        } else {
            c.clamp(1, i32::MAX as i64)
        },
        last_time: normalize_rime_time(t),
        deleted,
    })
}

/// Parses a `# Rime user dictionary` snapshot (`.userdb.txt`).
pub fn parse_rime_userdb_txt(content: &str) -> Vec<LearnedEntry> {
    let mut out = Vec::new();
    for line in content.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') || line.starts_with('\x01') {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(code), Some(text), Some(meta)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let key = format!("{code}\t{text}");
        if let Some(entry) = parse_rime_userdb_entry(&key, meta) {
            out.push(entry);
        }
    }
    out
}

/// Parses `zh_learned.tsv` or `zh_learned.wal` (`code\ttext\tcommits\tlast_time\tdeleted`).
pub fn parse_learned_tsv(content: &str) -> Vec<LearnedEntry> {
    let mut out = Vec::new();
    for line in content.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(5, '\t');
        let (Some(code), Some(text), Some(c), Some(t), Some(del)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let code = code.trim();
        if code.is_empty() || text.is_empty() {
            continue;
        }
        let (Ok(commits), Ok(last_time), Ok(deleted)) =
            (c.parse::<i64>(), t.parse::<i64>(), del.parse::<i64>())
        else {
            continue;
        };
        out.push(LearnedEntry {
            code: code.to_string(),
            text: text.to_string(),
            commits: commits.clamp(0, i32::MAX as i64),
            last_time,
            deleted: deleted != 0,
        });
    }
    out
}

fn try_read_learned_pair(dir: &Path, tsv: &str, wal: &str) -> io::Result<Vec<LearnedEntry>> {
    let mut map: std::collections::BTreeMap<(String, String), LearnedEntry> =
        std::collections::BTreeMap::new();
    for e in parse_learned_tsv(&read_optional(&dir.join(tsv))?) {
        let key = (e.code.clone(), e.text.clone());
        match map.get(&key) {
            Some(old) if old.last_time > e.last_time => {}
            _ => {
                map.insert(key, e);
            }
        }
    }
    for e in parse_learned_tsv(&read_optional(&dir.join(wal))?) {
        map.insert((e.code.clone(), e.text.clone()), e);
    }
    Ok(map.into_values().collect())
}

fn read_learned_pair(dir: &Path, tsv: &str, wal: &str) -> Vec<LearnedEntry> {
    let mut map: std::collections::BTreeMap<(String, String), LearnedEntry> =
        std::collections::BTreeMap::new();
    for e in parse_learned_tsv(&read(&dir.join(tsv))) {
        let key = (e.code.clone(), e.text.clone());
        match map.get(&key) {
            Some(old) if old.last_time > e.last_time => {}
            _ => {
                map.insert(key, e);
            }
        }
    }
    for e in parse_learned_tsv(&read(&dir.join(wal))) {
        map.insert((e.code.clone(), e.text.clone()), e);
    }
    map.into_values().collect()
}

/// Reads this PC's learned Pinyin entries from `zh_learned.tsv` + `zh_learned.wal`.
pub fn read_store_learned(dir: &Path) -> Vec<LearnedEntry> {
    read_learned_pair(dir, LEARNED_TSV, LEARNED_WAL)
}

#[cfg_attr(windows, allow(dead_code))]
fn read_store_wubi_learned_raw(dir: &Path) -> Vec<LearnedEntry> {
    read_learned_pair(dir, WUBI_LEARNED_TSV, WUBI_LEARNED_WAL)
}

/// Reads this PC's learned Wubi 86 entries from `wb86_learned.tsv` + `wb86_learned.wal`,
/// filtering out entries at or before the `wb86_learned.forgotten` local cutoff (`here`).
/// Propagates real I/O errors (treating only `NotFound` as absent) so sync export aborts
/// instead of uploading forgotten words or overwriting the remote snapshot with an empty file.
pub fn read_store_wubi_learned(dir: &Path) -> io::Result<Vec<LearnedEntry>> {
    let here = parse_forgotten(&read_optional(&dir.join(WUBI_LEARNED_FORGOTTEN))?).here;
    let mut entries = try_read_learned_pair(dir, WUBI_LEARNED_TSV, WUBI_LEARNED_WAL)?;
    entries.retain(|e| e.last_time > here);
    Ok(entries)
}

fn format_learned_tsv_with_header(header: &str, entries: &[LearnedEntry]) -> String {
    let mut sorted: Vec<&LearnedEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| (&a.code, &a.text).cmp(&(&b.code, &b.text)));
    let mut out = String::from(header);
    for e in sorted {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            e.code,
            e.text,
            e.commits,
            e.last_time,
            u8::from(e.deleted)
        ));
    }
    out
}

/// Formats entries into SebType's `zh_learned.tsv` format (sorted by `(code, text)`).
pub fn format_learned_tsv(entries: &[LearnedEntry]) -> String {
    format_learned_tsv_with_header("# SebType zh_learned 1\n", entries)
}

/// Formats entries into SebType's `wb86_learned.tsv` / `wb86_learned.userdb.txt` format
/// (matching `sebtype_wubi::WubiStore::format_learned_tsv`).
pub fn format_wubi_learned_tsv(entries: &[LearnedEntry]) -> String {
    format_learned_tsv_with_header("# SebType wb86_learned 1\n", entries)
}

/// Exports `zh_learned.tsv` entries into Rime's `# Rime user dictionary` snapshot format so
/// `sebtype_sync.py` can share them across Linux, Windows, and Android devices.
pub fn export_learned_as_rime_userdb(device: &str, entries: &[LearnedEntry]) -> String {
    let mut sorted: Vec<&LearnedEntry> = entries
        .iter()
        .filter(|e| !e.deleted && e.commits > 0)
        .collect();
    sorted.sort_by(|a, b| (&a.code, &a.text).cmp(&(&b.code, &b.text)));
    let tick = sorted.iter().map(|e| e.last_time).max().unwrap_or(0);
    let mut out = format!(
        "# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1\n#@/tick\t{tick}\n#@/user_id\t{device}\n"
    );
    for e in sorted {
        out.push_str(&format!(
            "{} \t{}\tc={} d=1 t={}\n",
            e.code, e.text, e.commits, e.last_time
        ));
    }
    out
}

// --- Android-parity migration, word-list, fuzzy, and learned-store helpers (#564, #918, #923) ---

pub const ANDROID_ZH_MIGRATED_MARKER: &str = ".sebtype-zh-migrated";
pub const ANDROID_FUZZY_MIGRATED_MARKER: &str = ".sebtype-fuzzy-migrated";
pub const USER_WORDS_TSV: &str = "zh_user_words.tsv";
pub const LEGACY_WORD_LIST_YAML: &str = "sebtype_words.dict.yaml";
pub const RIME_USERDB_COMPAT_HEADER: &str =
    "# Rime user dictionary\n#@/db_name\trime_ice\n#@/db_type\tuserdb\n#@/rime_version\t1.16.1\n#@/tick\t1\n";

fn clean_code(raw: &str) -> String {
    raw.trim()
        .split(' ')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn has_control_char(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r' | 0))
}

/// Extracts user's My words strictly after `# SebType: My words` in legacy `custom_phrase.txt`,
/// or `None` if the marker line is absent.
pub fn parse_legacy_custom_phrases(text: &str) -> Option<Vec<Word>> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let idx = lines.iter().position(|&l| l == MARKER)?;
    let mut out = Vec::new();
    for line in &lines[idx + 1..] {
        let mut f = line.split('\t');
        let (Some(w), Some(p)) = (f.next(), f.next()) else {
            continue;
        };
        let (w, p) = (w.trim(), p.trim());
        if !w.is_empty() && !p.is_empty() {
            out.push(Word {
                word: w.to_string(),
                pinyin: p.to_string(),
                rest: String::new(),
                above: String::new(),
            });
        }
    }
    Some(out)
}

/// Parses `zh_my_words.tsv` lines (`word\tpinyin`), trimming fields and skipping blanks/comments.
pub fn parse_my_words_tsv(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut f = line.split('\t');
        let (Some(w), Some(p)) = (f.next(), f.next()) else {
            continue;
        };
        let (w, p) = (w.trim(), p.trim());
        if !w.is_empty() && !p.is_empty() {
            out.push(Word {
                word: w.to_string(),
                pinyin: p.to_string(),
                rest: String::new(),
                above: String::new(),
            });
        }
    }
    out
}

/// Formats My words with the `# SebType: My words` header line.
pub fn format_my_words_marker(words: &[Word]) -> String {
    let mut out = String::from(MARKER);
    out.push('\n');
    for w in words {
        out.push_str(&w.word);
        out.push('\t');
        out.push_str(&w.pinyin);
        out.push('\n');
    }
    out
}

/// Parses a YAML `columns:` declaration from Rime `*.dict.yaml` header lines, supporting both
/// block sequence (`columns:\n  - text\n  - code`) and inline flow (`columns: [text, code]`).
pub fn parse_yaml_columns(header_lines: &[&str]) -> Option<Vec<String>> {
    let idx = header_lines.iter().position(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("columns:") && trimmed.len() == line.len()
    })?;
    let after = header_lines[idx]
        .split_once(':')
        .map_or("", |(_, r)| r)
        .split_once('#')
        .map_or_else(
            || header_lines[idx].split_once(':').map_or("", |(_, r)| r),
            |(l, _)| l,
        )
        .trim();
    if let Some(inner) = after.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let cols = inner
            .split(',')
            .filter_map(|part| {
                let item = part
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_ascii_lowercase();
                (!item.is_empty()).then_some(item)
            })
            .collect();
        return Some(cols);
    }
    let mut cols = Vec::new();
    for raw in &header_lines[idx + 1..] {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            let item = rest
                .split_once('#')
                .map_or(rest, |(l, _)| l)
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_ascii_lowercase();
            if !item.is_empty() {
                cols.push(item);
            }
        } else {
            break;
        }
    }
    Some(cols)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WordListError {
    UnsupportedColumns(Vec<String>),
}

impl std::fmt::Display for WordListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedColumns(cols) => {
                write!(
                    f,
                    "Word list columns {cols:?} must include both 'text' and 'code'"
                )
            }
        }
    }
}

impl std::error::Error for WordListError {}

/// Converts a Rime `*.dict.yaml` or TSV word list to `PinyinStore`'s `word\tcode[\tweight]` TSV.
pub fn convert_word_list(text: &str) -> Result<String, WordListError> {
    let normalized = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let header_end = lines.iter().position(|l| l.trim_end() == "...");
    let columns = header_end.and_then(|end| parse_yaml_columns(&lines[..end]));
    let (text_idx, code_idx, weight_idx) = if let Some(cols) = columns {
        let ti = cols.iter().position(|c| c == "text");
        let ci = cols.iter().position(|c| c == "code");
        let wi = cols.iter().position(|c| c == "weight");
        match (ti, ci) {
            (Some(t), Some(c)) => (t, c, wi),
            _ => return Err(WordListError::UnsupportedColumns(cols)),
        }
    } else {
        (0, 1, Some(2))
    };
    let body = match header_end {
        Some(end) => &lines[end + 1..],
        None => &lines[..],
    };
    let min_cols = text_idx.max(code_idx) + 1;
    let mut out = String::new();
    for raw in body {
        let line = raw.trim_end();
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < min_cols {
            continue;
        }
        let word = fields[text_idx].trim();
        let code = fields[code_idx].trim();
        if word.is_empty() || code.is_empty() {
            continue;
        }
        out.push_str(word);
        out.push('\t');
        out.push_str(code);
        if let Some(wi) = weight_idx {
            if let Some(w) = fields.get(wi) {
                let w = w.trim();
                if !w.is_empty() {
                    out.push('\t');
                    out.push_str(w);
                }
            }
        }
        out.push('\n');
    }
    Ok(out)
}

/// Parses one Rime userdb entry (`code`, `text`, `"c=N d=D t=T"`) with `now_sec` clamping:
/// `c < 0` -> tombstone (`deleted = true, commits = 0`), `c == 0` -> skipped (`None`),
/// `c > 0` -> alive.
pub fn parse_rime_entry_at(
    code_raw: &str,
    text_raw: &str,
    meta: &str,
    now_sec: i64,
) -> Option<LearnedEntry> {
    let code = clean_code(code_raw);
    let text = text_raw.trim();
    if code.is_empty() || text.is_empty() || has_control_char(&code) || has_control_char(text) {
        return None;
    }
    let mut commits = 0i64;
    let mut tick = 0i64;
    for tok in meta.trim().split(' ') {
        if let Some(v) = tok.strip_prefix("c=") {
            if let Ok(n) = v.parse::<i64>() {
                commits = n;
            }
        } else if let Some(v) = tok.strip_prefix("t=") {
            if let Ok(n) = v.parse::<i64>() {
                tick = n;
            }
        }
    }
    let clamped_now = now_sec.max(EARLIEST_TIME + 1);
    let norm_time = if tick >= EARLIEST_TIME {
        tick.min(clamped_now)
    } else {
        (EARLIEST_TIME + tick.max(1)).min(clamped_now)
    };
    if commits < 0 {
        return Some(LearnedEntry {
            code,
            text: text.to_string(),
            commits: 0,
            last_time: norm_time,
            deleted: true,
        });
    }
    if commits == 0 {
        return None;
    }
    Some(LearnedEntry {
        code,
        text: text.to_string(),
        commits: commits.min(i32::MAX as i64),
        last_time: norm_time,
        deleted: false,
    })
}

/// Parses Rime's `rime_ice.userdb.txt` snapshot format using [`parse_rime_entry_at`].
pub fn parse_rime_userdb_text_at(content: &str, now_sec: i64) -> Vec<LearnedEntry> {
    let mut out = Vec::new();
    for raw in content.lines() {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') || line.starts_with('\x01') {
            continue;
        }
        let Some((c, rest)) = line.split_once('\t') else {
            continue;
        };
        if c.is_empty() {
            continue;
        }
        let Some((t, meta)) = rest.split_once('\t') else {
            continue;
        };
        if let Some(entry) = parse_rime_entry_at(c, t, meta, now_sec) {
            out.push(entry);
        }
    }
    out
}

/// Strict `zh_learned.tsv` parser (cleans spaces in code and rejects control characters).
pub fn parse_learned_tsv_strict(content: &str) -> Vec<LearnedEntry> {
    let mut out = Vec::new();
    for raw in content.lines() {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 5 {
            continue;
        }
        let code = clean_code(f[0]);
        let text = f[1];
        let (Ok(commits), Ok(last_time), Ok(del)) = (
            f[2].parse::<i64>(),
            f[3].parse::<i64>(),
            f[4].parse::<i64>(),
        ) else {
            continue;
        };
        if code.is_empty() || text.is_empty() || has_control_char(&code) || has_control_char(text) {
            continue;
        }
        out.push(LearnedEntry {
            code,
            text: text.to_string(),
            commits: commits.clamp(0, i32::MAX as i64),
            last_time,
            deleted: del != 0,
        });
    }
    out
}

/// Strict `wb86_learned.tsv` parser (5 exact columns, `[a-y]{1,4}` Wubi code, no control chars).
pub fn parse_wubi_learned_tsv_strict(content: &str) -> Vec<LearnedEntry> {
    let mut out = Vec::new();
    for raw in content.lines() {
        let line = raw.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 5 {
            continue;
        }
        let code = f[0].trim();
        let text = f[1];
        let (Ok(commits), Ok(last_time), Ok(del)) = (
            f[2].parse::<i64>(),
            f[3].parse::<i64>(),
            f[4].parse::<i64>(),
        ) else {
            continue;
        };
        let valid_code =
            (1..=4).contains(&code.len()) && code.bytes().all(|b| (b'a'..=b'y').contains(&b));
        let valid_text = !text.is_empty()
            && !text
                .chars()
                .any(|c| (c as u32) < 0x20 || (c as u32) == 0x7f);
        if !valid_code || !valid_text {
            continue;
        }
        out.push(LearnedEntry {
            code: code.to_string(),
            text: text.to_string(),
            commits: commits.clamp(0, i32::MAX as i64),
            last_time,
            deleted: del != 0,
        });
    }
    out
}

/// Formats entries as a Rime-compatible `rime_ice.userdb.txt` snapshot with `#@/tick\t1` and
/// `d=0 t=0` (Android rollout compatibility with legacy librime PCs).
pub fn format_rime_userdb_snapshot_compat(entries: &[LearnedEntry]) -> String {
    let mut sorted: Vec<&LearnedEntry> = entries
        .iter()
        .filter(|e| !e.deleted && e.commits > 0)
        .collect();
    sorted.sort_by(|a, b| (&a.code, &a.text).cmp(&(&b.code, &b.text)));
    let mut out = String::from(RIME_USERDB_COMPAT_HEADER);
    for e in sorted {
        out.push_str(&format!(
            "{} \t{}\tc={} d=0 t=0\n",
            e.code, e.text, e.commits
        ));
    }
    out
}

/// Merges `incoming` into `existing`:
/// - `overwrite_existing == false` (migration): existing wins; missing entries (alive & tombstones) added.
/// - `overwrite_existing == true` (manual import): sums commits & takes latest timestamp; newer alive
///   entry revives a tombstone; incoming tombstones/zero-commit rows skipped.
pub fn merge_learned_entries(
    existing: &[LearnedEntry],
    incoming: &[LearnedEntry],
    overwrite_existing: bool,
    now_sec: i64,
) -> Vec<LearnedEntry> {
    let mut map: std::collections::BTreeMap<(String, String), LearnedEntry> =
        std::collections::BTreeMap::new();
    for e in existing {
        let key = (e.code.clone(), e.text.clone());
        match map.get(&key) {
            Some(prev) if e.last_time < prev.last_time => {}
            _ => {
                map.insert(key, e.clone());
            }
        }
    }
    let clamped_now = now_sec.max(EARLIEST_TIME + 1);
    for raw in incoming {
        if overwrite_existing && (raw.deleted || raw.commits <= 0) {
            continue;
        }
        let e = LearnedEntry {
            code: raw.code.clone(),
            text: raw.text.clone(),
            commits: if raw.deleted { 0 } else { raw.commits.max(1) },
            last_time: raw.last_time.clamp(EARLIEST_TIME, clamped_now),
            deleted: raw.deleted,
        };
        let key = (e.code.clone(), e.text.clone());
        match map.get_mut(&key) {
            None => {
                map.insert(key, e);
            }
            Some(prev) if overwrite_existing => {
                if prev.deleted {
                    if e.last_time > prev.last_time {
                        *prev = e;
                    }
                } else {
                    prev.commits = (prev.commits + e.commits).min(i32::MAX as i64);
                    prev.last_time = prev.last_time.max(e.last_time);
                }
            }
            Some(_) => {}
        }
    }
    map.into_values().collect()
}

/// Parses comma-separated fuzzy pinyin pair names (case-insensitive) into a 12-bit mask matching
/// [`FUZZY_NAMES`].
pub fn parse_fuzzy_names(names: &str) -> u32 {
    let mut mask = 0u32;
    for tok in names.split(',') {
        let clean = tok.trim();
        if let Some(i) = FUZZY_NAMES
            .iter()
            .position(|&n| n.eq_ignore_ascii_case(clean))
        {
            mask |= 1u32 << i;
        }
    }
    mask
}

/// Formats a 12-bit fuzzy mask as comma-separated canonical names (`uppercase = false` for
/// `sebtype.conf`, `uppercase = true` for Android `Prefs.FUZZY`).
pub fn format_fuzzy_names(mask: u32, uppercase: bool) -> String {
    let mut out = Vec::new();
    for (i, &name) in FUZZY_NAMES.iter().enumerate() {
        if (mask & (1u32 << i)) != 0 {
            out.push(if uppercase {
                name.to_ascii_uppercase()
            } else {
                name.to_string()
            });
        }
    }
    out.join(",")
}

/// Parses legacy `rime_ice.custom.yaml` fuzzy rules into a 12-bit mask matching [`FUZZY_NAMES`].
pub fn parse_fuzzy_from_rime_custom_yaml(yaml: &str) -> u32 {
    const RULES: [(&str, usize); 12] = [
        ("derive/^zh/z/", 0),
        ("derive/^ch/c/", 1),
        ("derive/^sh/s/", 2),
        ("derive/^n/l/", 3),
        ("derive/^f/h/", 4),
        ("derive/^r/l/", 5),
        ("derive/^k/g/", 6),
        ("derive/ang$/an/", 7),
        ("derive/eng$/en/", 8),
        ("derive/ing$/in/", 9),
        ("derive/iang$/ian/", 10),
        ("derive/uang$/uan/", 11),
    ];
    let mut mask = 0u32;
    for line in yaml.lines() {
        let trimmed = line.trim().strip_prefix('-').unwrap_or(line.trim()).trim();
        if let Some(&(_, idx)) = RULES.iter().find(|&&(r, _)| r == trimmed) {
            mask |= 1u32 << idx;
        }
    }
    mask
}

fn read_to_string_lossy(path: &Path) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

/// Resolves legacy fuzzy pinyin settings when `sebtype.conf` does not already set `[Chinese] Fuzzy=...`.
/// Returns `None` when `conf_fuzzy` is `Some(_)` (including explicit empty `Some("")`) or when no
/// legacy pairs are enabled.
pub fn resolve_migrated_fuzzy(
    user_dir: &Path,
    conf_fuzzy: Option<&str>,
    pref_fuzzy: &str,
) -> Option<u32> {
    if conf_fuzzy.is_some() {
        return None;
    }
    let from_prefs = parse_fuzzy_names(pref_fuzzy);
    if from_prefs != 0 {
        return Some(from_prefs);
    }
    let yaml = read_to_string_lossy(&user_dir.join(SCHEMA_PATCH)).ok()?;
    let from_yaml = parse_fuzzy_from_rime_custom_yaml(&yaml);
    (from_yaml != 0).then_some(from_yaml)
}

/// Reads `installation_id` from `<user_dir>/installation.yaml` if present and valid per
/// `sync_client::is_valid_name`. Returns `Ok(None)` only when the file does not exist or has no
/// valid ID; propagates all other I/O errors so callers never overwrite an unreadable file.
pub fn read_installation_id_strict(user_dir: &Path) -> io::Result<Option<String>> {
    let bytes = match fs::read(user_dir.join("installation.yaml")) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        if let Some(rest) = line.split_once("installation_id:").map(|(_, r)| r) {
            let token = rest
                .trim_start()
                .trim_start_matches('"')
                .split(|c: char| c == '"' || c.is_whitespace())
                .next()
                .unwrap_or("");
            if crate::sync_client::is_valid_name(token) {
                return Ok(Some(token.to_string()));
            }
        }
    }
    Ok(None)
}

/// Returns this device's sync ID from `<user_dir>/installation.yaml`, generating a UUID v4 and
/// atomically writing `installation.yaml` on fresh installs. Propagates non-`NotFound` I/O errors
/// instead of overwriting an unreadable file.
pub fn ensure_installation_id_strict(user_dir: &Path) -> io::Result<String> {
    if let Some(id) = read_installation_id_strict(user_dir)? {
        return Ok(id);
    }
    let id = generate_device_id();
    crate::sync_client::write_file_atomic(
        &user_dir.join("installation.yaml"),
        format!("installation_id: \"{id}\"\n").as_bytes(),
    )?;
    Ok(id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserDirMigration {
    AlreadyDone,
    Migrated,
}

/// One-time, idempotent, fail-closed in-place migration of an Android `rime/user` directory from
/// v0.3.x Rime (`rime_ice.userdb/` LevelDB + `rime_ice.userdb.txt` + `custom_phrase.txt` +
/// `sebtype_words.dict.yaml`) into SebType's `PinyinStore` files (`zh_my_words.tsv`,
/// `zh_user_words.tsv`, `zh_learned.tsv`).
pub fn migrate_user_dir_in_place(
    user_dir: &Path,
    legacy_shared_dir: Option<&Path>,
    now_sec: i64,
) -> io::Result<UserDirMigration> {
    let marker = user_dir.join(ANDROID_ZH_MIGRATED_MARKER);
    if marker.is_file() {
        return Ok(UserDirMigration::AlreadyDone);
    }
    fs::create_dir_all(user_dir)?;

    // 1. My words: custom_phrase.txt -> zh_my_words.tsv (lossy UTF-8 for legacy GBK/mixed files)
    let my_words_file = user_dir.join(MY_WORDS);
    let legacy_phrases = user_dir.join(PHRASES);
    if !my_words_file.is_file() && legacy_phrases.is_file() {
        let text = read_to_string_lossy(&legacy_phrases)?;
        if let Some(words) = parse_legacy_custom_phrases(&text) {
            crate::sync_client::write_file_atomic(
                &my_words_file,
                format_my_words_marker(&words).as_bytes(),
            )?;
        }
    }

    // 2. Imported word list: sebtype_words.dict.yaml -> zh_user_words.tsv
    let user_words_file = user_dir.join(USER_WORDS_TSV);
    let legacy_word_list = user_dir.join(LEGACY_WORD_LIST_YAML);
    let mut migrated_word_list = false;
    if !user_words_file.is_file() && legacy_word_list.is_file() {
        let text = read_to_string_lossy(&legacy_word_list)?;
        if let Ok(converted) = convert_word_list(&text) {
            crate::sync_client::write_file_atomic(&user_words_file, converted.as_bytes())?;
            migrated_word_list = true;
        }
    }

    // 3. Learned words: rime_ice.userdb/ + rime_ice.userdb.txt + sync/<own>/rime_ice.userdb.txt
    let own_id = read_installation_id_strict(user_dir)?;
    let own_sync_snap = own_id
        .as_deref()
        .map(|id| user_dir.join("sync").join(id).join("rime_ice.userdb.txt"));
    let forgotten_file = user_dir.join(LEARNED_FORGOTTEN);
    if !forgotten_file.is_file() {
        let mut migrated: std::collections::BTreeMap<(String, String), LearnedEntry> =
            std::collections::BTreeMap::new();
        let mut from_live_db: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();

        let db_dir = user_dir.join("rime_ice.userdb");
        if db_dir.is_dir() {
            let raw = crate::leveldb::read_db_strict(&db_dir)?;
            for (k_bytes, v_bytes) in raw {
                let k = String::from_utf8_lossy(&k_bytes);
                let v = String::from_utf8_lossy(&v_bytes);
                let Some((code_raw, text_raw)) = k.split_once('\t') else {
                    continue;
                };
                if code_raw.is_empty() || text_raw.is_empty() {
                    continue;
                }
                let Some(entry) = parse_rime_entry_at(code_raw, text_raw, &v, now_sec) else {
                    continue;
                };
                let key = (entry.code.clone(), entry.text.clone());
                from_live_db.insert(key.clone());
                match migrated.get(&key) {
                    Some(prev) if entry.last_time < prev.last_time => {}
                    _ => {
                        migrated.insert(key, entry);
                    }
                }
            }
        }

        let mut collect_snapshot = |entries: Vec<LearnedEntry>| {
            for e in entries {
                let key = (e.code.clone(), e.text.clone());
                match migrated.get_mut(&key) {
                    None => {
                        migrated.insert(key, e);
                    }
                    Some(prev) if from_live_db.contains(&key) => {
                        if !prev.deleted && !e.deleted && e.last_time > prev.last_time {
                            prev.commits = prev.commits.max(e.commits);
                            prev.last_time = e.last_time;
                        }
                    }
                    Some(prev) if e.last_time > prev.last_time => {
                        *prev = e;
                    }
                    Some(prev) if e.last_time == prev.last_time => {
                        if e.deleted {
                            *prev = e;
                        } else if !prev.deleted {
                            prev.commits = prev.commits.max(e.commits);
                        }
                    }
                    Some(_) => {}
                }
            }
        };

        let text_db = user_dir.join("rime_ice.userdb.txt");
        if text_db.is_file() {
            let text = read_to_string_lossy(&text_db)?;
            collect_snapshot(parse_rime_userdb_text_at(&text, now_sec));
        }
        if let Some(ref snap) = own_sync_snap {
            if snap.is_file() {
                let text = read_to_string_lossy(snap)?;
                collect_snapshot(parse_rime_userdb_text_at(&text, now_sec));
            }
        }

        let to_write: Vec<LearnedEntry> = migrated
            .into_values()
            .map(|mut e| {
                if e.deleted {
                    e.commits = 0;
                }
                e
            })
            .collect();
        if !to_write.is_empty() {
            let learned_file = user_dir.join(LEARNED_TSV);
            let existing = if learned_file.is_file() {
                parse_learned_tsv_strict(&read_to_string_lossy(&learned_file)?)
            } else {
                Vec::new()
            };
            let merged = merge_learned_entries(&existing, &to_write, false, now_sec);
            crate::sync_client::write_file_atomic(
                &learned_file,
                format_learned_tsv(&merged).as_bytes(),
            )?;
        }
    }

    // Remove this device's own legacy sync snapshot after migration.
    if let Some(ref snap) = own_sync_snap {
        let _ = remove_if_present(snap);
    }
    if let Some(ref id) = own_id {
        let _ = remove_if_present(&user_dir.join("sync").join(id).join(ZH_LEARNED_LOCAL_SYNC));
    }

    // Write marker atomically only after all data migrations succeeded.
    crate::sync_client::write_file_atomic(&marker, b"1\n")?;

    // Preserve original LevelDB as .migrated and clean up migrated legacy text files & caches.
    let db_dir = user_dir.join("rime_ice.userdb");
    if db_dir.exists() {
        let preserved = user_dir.join("rime_ice.userdb.migrated");
        if preserved.exists() {
            let _ = fs::remove_dir_all(&preserved);
        }
        let _ = fs::rename(&db_dir, &preserved);
    }
    let _ = remove_if_present(&user_dir.join("rime_ice.userdb.txt"));
    let _ = remove_if_present(&legacy_phrases);
    if migrated_word_list || user_words_file.is_file() {
        let _ = remove_if_present(&legacy_word_list);
    }
    if let Some(shared) = legacy_shared_dir {
        if shared.exists() {
            let _ = fs::remove_dir_all(shared);
        }
    }
    let build_dir = user_dir.join("build");
    if build_dir.is_dir() {
        let _ = fs::remove_dir_all(&build_dir);
    }
    Ok(UserDirMigration::Migrated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        // In the crate's target/, not /tmp (#211); each test removes its folder when it passes.
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn legacy_rime_patch_reads_settings_and_drops_old_learning() {
        let d = temp("rime");
        let setup = "patch:\n  schema/name: \".中文\"  # SebType (#69)\n  menu/page_size: 6  # SebType: 6 candidates per page (#163)\n";
        fs::write(d.join(SCHEMA_PATCH), setup).unwrap();
        assert_eq!(load(&d), Chinese::default());
        assert_eq!(load(&d).page_size, 6);

        let custom = "patch:\n  switches/@1/reset: 1\n  switches/@2/reset: 1\n  switches/@3/reset: 0\n  menu/page_size: 7\n  speller/algebra/+:\n    - derive/^z/zh/\n    - derive/^zh/z/\n    - derive/^r/l/\n";
        fs::write(d.join(SCHEMA_PATCH), custom).unwrap();
        let mut want = Chinese {
            traditional: true,
            full_width_punctuation: false,
            emoji: false,
            page_size: 7,
            ..Chinese::default()
        };
        want.fuzzy[0] = true;
        want.fuzzy[5] = true;
        assert_eq!(load(&d), want);

        // An older Configurator's learning off (#374): drop_old_learning removes only SebType's line.
        let sized = "patch:\n  menu/page_size: 7\n  schema/name: \".中文\"  # SebType (#69)\n";
        let old = format!("{sized}  {OLD_LEARNING_OFF}\n");
        fs::write(d.join(SCHEMA_PATCH), &old).unwrap();
        assert!(old_learning_off(&d));
        assert!(drop_old_learning(&d).unwrap());
        assert!(!old_learning_off(&d));
        assert!(!drop_old_learning(&d).unwrap());
        assert_eq!(read(&d.join(SCHEMA_PATCH)), sized);

        // One written by hand, without SebType's comment, is the person's own: kept (#374).
        let own = format!("{setup}  translator/enable_user_dict: false\n");
        fs::write(d.join(SCHEMA_PATCH), &own).unwrap();
        assert!(!old_learning_off(&d));
        assert!(!drop_old_learning(&d).unwrap());
        assert_eq!(read(&d.join(SCHEMA_PATCH)), own);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn sync_bridge_words_and_installation_yaml_parse_cleanly() {
        let d = temp("words");
        let w = vec![Word {
            word: "小明".into(),
            pinyin: normalize_pinyin("Xiao'Ming"),
            ..Default::default()
        }];
        save_words(&d, &w).unwrap();
        assert_eq!(words(&d), w);
        assert!(
            valid_word("小明", "xiaoming")
                && !valid_word("小\t明", "xiaoming")
                && !valid_word("小明", "")
        );

        let home = d.with_extension("home#rime");
        fs::create_dir_all(&home).unwrap();
        let path = home.display().to_string();
        let escaped = path.replace('\\', "\\\\");
        for (yaml, want) in [
            (format!("sync_dir: '{path}'"), Some(home.clone())),
            (format!("sync_dir: \"{escaped}\""), Some(home.clone())),
            (format!("sync_dir: !!str '{path}'"), Some(home.clone())),
            ("sync_dir: ~".into(), Some(d.join("sync"))),
            ("sync_dir: null".into(), Some(d.join("sync"))),
            ("installation_id: abc".into(), Some(d.join("sync"))),
            ("".into(), Some(d.join("sync"))),
            ("sync_dir: sync".into(), None),
            ("sync_dir: ~/sync".into(), None),
            ("sync_dir: \"\"".into(), None),
            (format!("sync_dir: !!int {path}"), None),
            ("sync_dir: 5".into(), None),
            (format!("sync_dir: ['{path}']"), None),
            (format!("sync_dir: '{path}'\nsync_dir: '{path}'"), None),
            (format!("sync_dir: '{path}'\n---\n["), None),
            (format!("sync_dir: '{path}'\n---\na: b"), None),
            (format!("- sync_dir: '{path}'"), None),
            ("sync_dir: [".into(), None),
        ] {
            fs::write(d.join("installation.yaml"), &yaml).unwrap();
            assert_eq!(sync_folder(&d).ok(), want, "{yaml}");
        }

        // Real-world installation.yaml features: BOM, CRLF, leading/trailing markers, comments,
        // single-quote escaping, unicode escapes, and unrelated nested keys.
        let realistic = format!(
            "\u{feff}---\r\n# Rime installation\r\ndistribution_code_name: Weasel\r\n\
             distribution_name: \"\\u5c0f\\u72fc\\u6beb\" # comment\r\n\
             installation_id: 'sebtype-pc-1' # device id\r\n\
             extra:\r\n  nested: 1\r\n\
             sync_dir: '{path}'  # keep #rime inside quotes\r\n...\r\n"
        );
        fs::write(d.join("installation.yaml"), &realistic).unwrap();
        assert_eq!(installation_id(&d).as_deref(), Some("sebtype-pc-1"));
        assert_eq!(sync_folder(&d).unwrap(), home);
        assert_eq!(
            parse_installation_yaml("a: 'it''s here'\n")
                .unwrap()
                .get("a"),
            Some(&YamlValue::Str("it's here".into()))
        );
        assert!(parse_installation_yaml("a: 'unterminated\n").is_err());
        assert!(parse_installation_yaml("a: \"unterminated\n").is_err());
        assert!(parse_installation_yaml("---\na: 1\n...\nb: 2\n").is_err());

        // Block scalars (literal/folded, chomping/indent indicators) under both sync_dir and unrelated keys.
        let with_blocks = format!(
            "notes: |\n  first line\n  second line\n\
             folded: >2-\n  hello\n  world\n\
             sync_dir: |-\n  {path}\n\
             installation_id: >-\n  block-pc\n"
        );
        fs::write(d.join("installation.yaml"), &with_blocks).unwrap();
        assert_eq!(sync_folder(&d).unwrap(), home);
        assert_eq!(installation_id(&d).as_deref(), Some("block-pc"));
        let parsed_blocks = parse_installation_yaml(&with_blocks).unwrap();
        assert_eq!(
            parsed_blocks.get("notes"),
            Some(&YamlValue::Str("first line\nsecond line\n".into()))
        );
        assert_eq!(
            parsed_blocks.get("folded"),
            Some(&YamlValue::Str("hello world".into()))
        );
        assert_eq!(
            parse_installation_yaml("k: |+\n  hi\n\n\n")
                .unwrap()
                .get("k"),
            Some(&YamlValue::Str("hi\n\n\n".into()))
        );
        assert_eq!(
            parse_installation_yaml("k: >-\n  a\n  b\n\n  c\n")
                .unwrap()
                .get("k"),
            Some(&YamlValue::Str("a b\nc".into()))
        );

        // Anchors (&anchor) and aliases (*alias), including combined with explicit tags.
        let with_anchors = format!(
            "installation_id: &id desktop\n\
             alias_id: *id\n\
             base_dir: &sd !!str '{path}'\n\
             sync_dir: *sd\n"
        );
        fs::write(d.join("installation.yaml"), &with_anchors).unwrap();
        assert_eq!(installation_id(&d).as_deref(), Some("desktop"));
        assert_eq!(sync_folder(&d).unwrap(), home);
        assert_eq!(
            parse_installation_yaml(&with_anchors)
                .unwrap()
                .get("alias_id"),
            Some(&YamlValue::Str("desktop".into()))
        );
        assert!(parse_installation_yaml("sync_dir: *unknown\n").is_err());

        // bridge_snapshots finds Pinyin .userdb.txt snapshots and excludes zh_my_words & Wubi;
        // wubi_bridge_snapshots finds only wb86_learned.userdb.txt.
        fs::create_dir_all(d.join("sync/phone")).unwrap();
        fs::write(d.join("sync/phone/rime_ice.userdb.txt"), "x").unwrap();
        fs::write(d.join("sync/phone").join(WUBI_SYNC_FILE), "y").unwrap();
        fs::write(d.join("sync/phone").join(SYNCED_WORDS), "x").unwrap();
        let snaps = bridge_snapshots(&d).unwrap();
        assert_eq!(snaps, vec![d.join("sync/phone/rime_ice.userdb.txt")]);
        let wb_snaps = wubi_bridge_snapshots(&d).unwrap();
        assert_eq!(wb_snaps, vec![d.join("sync/phone").join(WUBI_SYNC_FILE)]);

        fs::remove_dir_all(&home).unwrap();
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn snapshot_read_error_fails_forget_without_deleting_snapshot() {
        let d = temp("snap-err");
        // Invalid UTF-8 bytes make fs::read_to_string return InvalidData so record_snapshot_watermarks
        // and forget_store must fail instead of deleting the snapshot with watermark 0.
        let snap = d.join("sync/phone/rime_ice.userdb.txt");
        fs::create_dir_all(snap.parent().unwrap()).unwrap();
        fs::write(&snap, [0xffu8, 0xfe, 0xfd]).unwrap();
        assert!(record_snapshot_watermarks(&d, std::slice::from_ref(&snap)).is_err());
        assert!(forget_store(&d).is_err());
        assert!(snap.is_file(), "unreadable snapshot must not be deleted");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn store_words_and_learned_round_trip() {
        let d = temp("store-words");
        let w1 = Word {
            word: "小明".into(),
            pinyin: "xiaoming".into(),
            ..Default::default()
        };
        let w2 = Word {
            word: "噗莫".into(),
            pinyin: "pumo".into(),
            ..Default::default()
        };
        assert_eq!(add_store_word(&d, w1.clone()).unwrap(), vec![w1.clone()]);
        assert_eq!(
            add_store_word(&d, w2.clone()).unwrap(),
            vec![w1.clone(), w2.clone()]
        );
        let w1_new = Word {
            word: "小敏".into(),
            pinyin: "xiaomin".into(),
            ..Default::default()
        };
        let shown = store_words(&d);
        assert_eq!(
            edit_store_word(&d, &shown, 0, w1_new.clone()).unwrap(),
            Ok(vec![w1_new.clone(), w2.clone()])
        );
        let shown = store_words(&d);
        assert!(remove_store_word(&d, &shown, 0).unwrap());
        assert_eq!(store_words(&d), vec![w2.clone()]);

        // Rime userdb entry parsing & TSV / Rime export round trip
        let parsed = parse_rime_userdb_entry("mo fu ji \t莫福姬", "c=3 d=1 t=5").unwrap();
        assert_eq!(parsed.code, "mo fu ji");
        assert_eq!(parsed.text, "莫福姬");
        assert_eq!(parsed.commits, 3);
        assert_eq!(parsed.last_time, EARLIEST_TIME + 5);
        assert!(!parsed.deleted);
        let tsv = format_learned_tsv(std::slice::from_ref(&parsed));
        fs::write(d.join(LEARNED_TSV), &tsv).unwrap();
        assert_eq!(read_store_learned(&d), vec![parsed.clone()]);
        let exported = export_learned_as_rime_userdb("dev-1", std::slice::from_ref(&parsed));
        assert_eq!(parse_rime_userdb_txt(&exported), vec![parsed]);

        // Separate forget: forgetting Pinyin leaves Wubi learned files and snapshots intact,
        // and forgetting Wubi leaves Pinyin learned files and snapshots intact.
        let wb_entry = LearnedEntry {
            code: "ggll".into(),
            text: "五笔词".into(),
            commits: 2,
            last_time: 1_700_000_555,
            deleted: false,
        };
        fs::write(
            d.join(WUBI_LEARNED_TSV),
            format_wubi_learned_tsv(std::slice::from_ref(&wb_entry)),
        )
        .unwrap();
        fs::create_dir_all(d.join("sync/phone")).unwrap();
        fs::write(
            d.join("sync/phone/rime_ice.userdb.txt"),
            "# Rime user dictionary\npu lu mo \t普噜莫\tc=2 d=1 t=1700000123\n",
        )
        .unwrap();
        fs::write(
            d.join("sync/phone").join(WUBI_LOCAL_SYNC),
            "# SebType wb86_learned 1\nwwtt\t同伴词\t1\t1700000777\t0\n",
        )
        .unwrap();
        fs::write(d.join("sync/phone").join(SYNCED_WORDS), "x").unwrap();

        // Forget Pinyin only: Wubi files and Wubi snapshot stay untouched.
        assert_eq!(forget_store(&d).unwrap(), 2);
        assert!(d.join(MY_WORDS).exists());
        assert!(d.join("sync/phone").join(SYNCED_WORDS).exists());
        assert!(!d.join(LEARNED_TSV).exists());
        assert!(!d.join("sync/phone/rime_ice.userdb.txt").exists());
        assert!(d.join(WUBI_LEARNED_TSV).is_file());
        assert!(d.join("sync/phone").join(WUBI_LOCAL_SYNC).is_file());
        assert!(!d.join(WUBI_LEARNED_FORGOTTEN).exists());
        let wm = parse_forgotten(&read(&d.join(LEARNED_FORGOTTEN)));
        assert!(wm.here >= EARLIEST_TIME);
        assert_eq!(wm.devices.get("phone"), Some(&1_700_000_123));
        assert_eq!(store_learned(&d).unwrap().len(), 0);
        assert_eq!(wubi_store_learned(&d).unwrap().len(), 2);

        // Forget Wubi only: clears Wubi learned files and records wb86_learned.forgotten watermarks.
        assert_eq!(read_store_wubi_learned(&d).unwrap(), vec![wb_entry]);
        assert_eq!(forget_wubi_store(&d).unwrap(), 2);
        assert!(!d.join(WUBI_LEARNED_TSV).exists());
        assert!(!d.join("sync/phone").join(WUBI_LOCAL_SYNC).exists());
        assert!(d.join(MY_WORDS).exists());
        let wb_wm = parse_forgotten(&read(&d.join(WUBI_LEARNED_FORGOTTEN)));
        assert!(wb_wm.here >= 1_700_000_555);
        assert_eq!(wb_wm.devices.get("phone"), Some(&1_700_000_777));
        assert_eq!(wubi_store_learned(&d).unwrap().len(), 0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn migrate_user_dir_handles_invalid_utf8_bytes_lossily() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/rime-mig-lossy-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();

        // Invalid UTF-8 (e.g. legacy GBK bytes) mixed alongside valid entries in all three legacy files.
        let mut phrases = format!("{MARKER}\n").into_bytes();
        phrases.extend_from_slice(b"\xc4\xe3\xba\xc3\tnihao\n");
        phrases.extend_from_slice("小明\txiaoming\n".as_bytes());
        fs::write(d.join(PHRASES), phrases).unwrap();

        let mut word_list = b"---\nname: sebtype_words\nversion: \"1\"\n...\n".to_vec();
        word_list.extend_from_slice(b"\xc4\xe3\xba\xc3\tgbk\t10\n");
        word_list.extend_from_slice("测试词\tceshici\t100\n".as_bytes());
        fs::write(d.join(LEGACY_WORD_LIST_YAML), word_list).unwrap();

        let mut userdb = b"# Rime user dictionary\n#@/db_name\trime_ice\n".to_vec();
        userdb.extend_from_slice(b"bad \t\xff\xfe\tc=1 d=0 t=1750000001\n");
        userdb.extend_from_slice("ni hao \t你好\tc=2 d=0 t=1750000010\n".as_bytes());
        fs::write(d.join("rime_ice.userdb.txt"), userdb).unwrap();

        let res = migrate_user_dir_in_place(&d, None, 1_750_000_100).unwrap();
        assert_eq!(res, UserDirMigration::Migrated);
        assert!(d.join(ANDROID_ZH_MIGRATED_MARKER).is_file());
        let my_words = parse_my_words_tsv(&read_to_string_lossy(&d.join(MY_WORDS)).unwrap());
        assert!(my_words
            .iter()
            .any(|w| w.word == "小明" && w.pinyin == "xiaoming"));
        let user_words = read_to_string_lossy(&d.join(USER_WORDS_TSV)).unwrap();
        assert!(user_words.contains("测试词\tceshici"));
        let learned =
            parse_learned_tsv_strict(&read_to_string_lossy(&d.join(LEARNED_TSV)).unwrap());
        assert!(learned
            .iter()
            .any(|e| e.code == "ni hao" && e.text == "你好"));

        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn ensure_installation_id_strict_propagates_non_not_found_io_error() {
        let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/rime-inst-err-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        // Make installation.yaml a directory so fs::read fails with IsADirectory (not NotFound).
        fs::create_dir_all(d.join("installation.yaml")).unwrap();

        assert!(read_installation_id_strict(&d).is_err());
        assert!(ensure_installation_id_strict(&d).is_err());
        assert!(d.join("installation.yaml").is_dir());

        fs::remove_dir_all(&d).unwrap();
    }
}
