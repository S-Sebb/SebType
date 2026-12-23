//! TSV / legacy Rime userdb parsing, formatting, and custom word list loaders for [`super::UserStore`].

use std::fmt::Write as _;
use std::path::Path;

use sebtype_core::storage::{parse_i64_strict, read_file_bytes, trim_ascii_ws as trim_ws};

use super::{LearnedEntry, UserMatch, UserStore};
use crate::dict::{initial_id_of, pack_abbr_key, PinyinDict};

#[derive(Clone, Debug)]
pub(super) struct CustomEntry {
    pub code: String,
    pub compact: String,
    pub text: String,
    pub weight: i32,
    pub my_word: bool,
}

pub(super) fn split_spaces(s: &str) -> Vec<String> {
    s.split(|c| c == ' ' || c == '\'')
        .filter(|tok| !tok.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) fn strip_spaces(s: &str) -> String {
    s.chars().filter(|&c| c != ' ' && c != '\'').collect()
}

pub(super) fn abbr_key_of_code(space_code: &str) -> u32 {
    let parts = split_spaces(space_code);
    if !(2..=4).contains(&parts.len()) {
        return 0;
    }
    let mut inits = [0u8; 4];
    for (i, part) in parts.iter().enumerate() {
        inits[i] = initial_id_of(part);
        if inits[i] == 0 {
            return 0;
        }
    }
    pack_abbr_key(&inits[..parts.len()])
}

pub(super) fn sort_matches(v: &mut [UserMatch]) {
    v.sort_by(|a, b| {
        b.my_word.cmp(&a.my_word).then_with(|| {
            if a.my_word {
                b.weight.cmp(&a.weight).then_with(|| a.text.cmp(&b.text))
            } else {
                b.learned
                    .cmp(&a.learned)
                    .then_with(|| b.last_time.cmp(&a.last_time))
                    .then_with(|| b.commits.cmp(&a.commits))
                    .then_with(|| a.text.cmp(&b.text))
            }
        })
    });
}

/// Iterates over complete `'\n'`-terminated lines in `content`, ignoring any trailing
/// unterminated fragment so torn WAL writes are safely skipped.
fn complete_lines(content: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = content;
    std::iter::from_fn(move || {
        let nl = rest.iter().position(|&b| b == b'\n')?;
        let raw = &rest[..nl];
        rest = &rest[nl + 1..];
        Some(raw.strip_suffix(b"\r").unwrap_or(raw))
    })
}

pub(super) fn parse_learned_tsv_bytes(content: &[u8]) -> Vec<LearnedEntry> {
    complete_lines(content)
        .filter(|raw| !raw.is_empty() && raw[0] != b'#')
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let (Some(p0), Some(p1), Some(p2), Some(p3), Some(p4), None) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                return None;
            };
            let code = trim_ws(p0);
            if code.is_empty() || p1.is_empty() {
                return None;
            }
            let commits = parse_i64_strict(p2)?;
            let last_time = parse_i64_strict(p3)?;
            let del = parse_i64_strict(p4)?;
            Some(LearnedEntry {
                code: code.to_owned(),
                text: p1.to_owned(),
                commits: commits.clamp(0, i32::MAX as i64) as i32,
                last_time,
                deleted: del != 0,
            })
        })
        .collect()
}

pub(super) fn parse_rime_userdb_txt_bytes(content: &[u8], earliest_time: i64) -> Vec<LearnedEntry> {
    content
        .split(|&b| b == b'\n')
        .map(|raw| raw.strip_suffix(b"\r").unwrap_or(raw))
        .filter(|raw| !raw.is_empty() && raw[0] != b'#' && raw[0] != 0x01)
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .filter_map(|line| {
            let (p0, rest) = line.split_once('\t')?;
            let (p1, meta) = rest.split_once('\t')?;
            let code = trim_ws(p0);
            if code.is_empty() || p1.is_empty() {
                return None;
            }
            let mut c = 0i64;
            let mut t = 0i64;
            for kv in meta.split(' ').map(|s| s.trim_end_matches('\r')) {
                if let Some(v) = kv.strip_prefix("c=") {
                    if let Some(parsed) = parse_i64_strict(v) {
                        c = parsed;
                    }
                } else if let Some(v) = kv.strip_prefix("t=") {
                    if let Some(parsed) = parse_i64_strict(v) {
                        t = parsed;
                    }
                }
            }
            let norm_time = if t >= earliest_time {
                t
            } else {
                earliest_time.saturating_add(t.max(1))
            };
            Some(LearnedEntry {
                code: code.to_owned(),
                text: p1.to_owned(),
                commits: c.clamp(0, i32::MAX as i64) as i32,
                last_time: norm_time,
                deleted: c <= 0,
            })
        })
        .collect()
}

pub(super) fn format_learned_tsv(entries: &[LearnedEntry]) -> String {
    let mut sorted: Vec<&LearnedEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.code.cmp(&b.code).then_with(|| a.text.cmp(&b.text)));
    let mut out = String::with_capacity(UserStore::HEADER.len() + sorted.len() * 48);
    out.push_str(UserStore::HEADER);
    for e in sorted {
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}",
            e.code,
            e.text,
            e.commits,
            e.last_time,
            u8::from(e.deleted)
        );
    }
    out
}

pub(super) fn load_custom_tsv(
    path: &Path,
    dict: Option<&PinyinDict>,
    default_weight: i64,
    my_word: bool,
    strip_yaml_header: bool,
) -> Vec<CustomEntry> {
    let Ok(Some(content)) = read_file_bytes(path) else {
        return Vec::new();
    };
    let mut slice = content.as_slice();
    if strip_yaml_header && slice.starts_with(b"---") {
        if let Some(dots) = slice.windows(5).position(|w| w == b"\n...\n") {
            slice = &slice[dots + 5..];
        }
    }
    let mut out = Vec::new();
    for raw_line in slice.split(|&b| b == b'\n') {
        let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if raw_line.is_empty() || raw_line[0] == b'#' {
            continue;
        }
        let Ok(line) = std::str::from_utf8(raw_line) else {
            continue;
        };
        let Some((p0, rest)) = line.split_once('\t') else {
            continue;
        };
        let (p1, p2_opt) = match rest.split_once('\t') {
            Some((c, w)) => (c, Some(w)),
            None => (rest, None),
        };
        let word = trim_ws(p0);
        let code = trim_ws(p1);
        if word.is_empty() || code.is_empty() {
            continue;
        }
        let weight = p2_opt
            .and_then(|p2| parse_i64_strict(trim_ws(p2)))
            .unwrap_or(default_weight);
        let canonical = UserStore::resolve_canonical_code(dict, code, word);
        out.push(CustomEntry {
            code: if canonical.is_empty() {
                code.to_owned()
            } else {
                canonical
            },
            compact: strip_spaces(code),
            text: word.to_owned(),
            weight: weight.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            my_word,
        });
    }
    out
}
