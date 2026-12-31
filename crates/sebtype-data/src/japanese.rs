//! Builds SebType's openly licensed Japanese binary lexicon (`ja.dict`, SBJA v1) — zero GPL.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use crate::util::{
    crc32, default_home_cache, expand_tilde, fetch_source, repo_root, sha256_bytes, sha256_file,
    zip_read_file, SourceSpec, StringPool,
};

pub const MAGIC: &[u8; 4] = b"SBJA";
pub const VERSION: u32 = 1;
pub const K_TRIE_LEAF_BIT: u32 = 0x8000_0000;
pub const K_SURF_EQ_READING: u32 = 0x8000_0000;
pub const K_SURF_EQ_KATAKANA: u32 = 0x4000_0000;
pub const CONN_RESOLUTION: i32 = 64;
pub const CONN_INVALID_BYTE: u8 = 255;

pub const SOURCES: &[SourceSpec] = &[
    SourceSpec {
        key: "sudachi_small",
        url: "https://sudachi.s3.ap-northeast-1.amazonaws.com/sudachidict-raw/20261015/small_lex.zip",
        sha256: "e14eb78decd7b059218735738a626c618388da3f1faedb62e5509a1ca1657041",
        filename: "sudachi-20261015-small_lex.zip",
        license: "Apache-2.0",
        desc: "WorksApplications SudachiDict 20261015 small_lex.csv",
    },
    SourceSpec {
        key: "sudachi_core",
        url: "https://sudachi.s3.ap-northeast-1.amazonaws.com/sudachidict-raw/20261015/core_lex.zip",
        sha256: "32c1dc51db66218fdd68975ec3ecbd806628bc1f027ba4834baabd548fae2bae",
        filename: "sudachi-20261015-core_lex.zip",
        license: "Apache-2.0",
        desc: "WorksApplications SudachiDict 20261015 core_lex.csv",
    },
    SourceSpec {
        key: "sudachi_legal",
        url: "https://raw.githubusercontent.com/WorksApplications/SudachiDict/v20261015/LEGAL",
        sha256: "725a8776b38e058b185e905594bc9a2437dbf3787df022fffeefedb9a84e4665",
        filename: "sudachi-20261015-LEGAL",
        license: "Apache-2.0 + UniDic BSD-3 + NEologd notice",
        desc: "WorksApplications SudachiDict v20261015 LEGAL notice",
    },
    SourceSpec {
        key: "jmdict",
        url: "https://github.com/scriptin/jmdict-simplified/releases/download/3.6.2%2B20261201004531/jmdict-eng-3.6.2%2B20261201004531.json.zip",
        sha256: "2fcb30973bd818c0202c445f8206901375a1f574a829a350a27c1d5c7688fc3f",
        filename: "jmdict-eng-3.6.2+20261201004531.json.zip",
        license: "CC BY-SA 4.0",
        desc: "EDRDG JMdict via jmdict-simplified (3.6.2+20261201004531)",
    },
];

fn mozc_pos_enum(name: &str) -> Option<u16> {
    Some(match name {
        "NO_POS" => 0,
        "NOUN" => 1,
        "ABBREVIATION" => 2,
        "SUGGESTION_ONLY" => 3,
        "PROPER_NOUN" => 4,
        "PERSONAL_NAME" => 5,
        "FAMILY_NAME" => 6,
        "FIRST_NAME" => 7,
        "ORGANIZATION_NAME" => 8,
        "PLACE_NAME" => 9,
        "SA_IRREGULAR_CONJUGATION_NOUN" => 10,
        "ADJECTIVE_VERBAL_NOUN" => 11,
        "NUMBER" => 12,
        "ALPHABET" => 13,
        "SYMBOL" => 14,
        "EMOTICON" => 15,
        "ADVERB" => 16,
        "PRENOUN_ADJECTIVAL" => 17,
        "CONJUNCTION" => 18,
        "INTERJECTION" => 19,
        "PREFIX" => 20,
        "COUNTER_SUFFIX" => 21,
        "GENERIC_SUFFIX" => 22,
        "PERSON_NAME_SUFFIX" => 23,
        "PLACE_NAME_SUFFIX" => 24,
        "WA_GROUP1_VERB" => 25,
        "KA_GROUP1_VERB" => 26,
        "SA_GROUP1_VERB" => 27,
        "TA_GROUP1_VERB" => 28,
        "NA_GROUP1_VERB" => 29,
        "MA_GROUP1_VERB" => 30,
        "RA_GROUP1_VERB" => 31,
        "GA_GROUP1_VERB" => 32,
        "BA_GROUP1_VERB" => 33,
        "HA_GROUP1_VERB" => 34,
        "GROUP2_VERB" => 35,
        "KURU_GROUP3_VERB" => 36,
        "SURU_GROUP3_VERB" => 37,
        "ZURU_GROUP3_VERB" => 38,
        "RU_GROUP3_VERB" => 39,
        "ADJECTIVE" => 40,
        "SENTENCE_ENDING_PARTICLE" => 41,
        "PUNCTUATION" => 42,
        "FREE_STANDING_WORD" => 43,
        "SUPPRESSION_WORD" => 44,
        _ => return None,
    })
}

fn is_bracket_pair(s: &str) -> bool {
    matches!(
        s,
        "「」"
            | "『』"
            | "（）"
            | "()"
            | "【】"
            | "〔〕"
            | "〈〉"
            | "《》"
            | "［］"
            | "[]"
            | "｛｝"
            | "{}"
            | "“”"
            | "‘’"
            | "\"\""
            | "''"
    )
}

pub fn katakana_to_hiragana(s: &str) -> String {
    s.chars()
        .map(|ch| {
            let cp = ch as u32;
            if (0x30A1..=0x30F6).contains(&cp) {
                char::from_u32(cp - 0x60).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect()
}

pub fn hiragana_to_katakana(s: &str) -> String {
    s.chars()
        .map(|ch| {
            let cp = ch as u32;
            if (0x3041..=0x3096).contains(&cp) {
                char::from_u32(cp + 0x60).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect()
}

pub fn char_to_kana_id(ch: char) -> u8 {
    let mut cp = ch as u32;
    if (0x30A1..=0x30F6).contains(&cp) {
        cp -= 0x60;
    }
    if (0x3041..=0x3096).contains(&cp) {
        return ((cp - 0x3041) + 1) as u8;
    }
    match cp {
        0x30FC => 87,
        0x30FB => 88,
        0x3001 => 89,
        0x3002 => 90,
        0x300C => 91,
        0x300D => 92,
        0x301C => 93,
        0xFF01 => 94,
        0xFF1F => 95,
        0x3005 => 96,
        0x20..=0x7E => {
            if (0x41..=0x5A).contains(&cp) {
                cp += 32;
            }
            (97 + (cp - 0x20)) as u8
        }
        _ => 0,
    }
}

pub fn encode_reading(reading: &str) -> Option<Vec<u8>> {
    if reading.is_empty() || reading.chars().count() > 64 {
        return None;
    }
    let mut buf = Vec::with_capacity(reading.len());
    for ch in reading.chars() {
        let kid = char_to_kana_id(ch);
        if kid == 0 {
            return None;
        }
        buf.push(kid);
    }
    Some(buf)
}

fn has_kanji(s: &str) -> bool {
    s.chars().any(|ch| {
        let cp = ch as u32;
        (0x4E00..=0x9FFF).contains(&cp) || (0x3400..=0x4DBF).contains(&cp) || cp == 0x3005
    })
}

fn is_all_hiragana(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            let cp = c as u32;
            (0x3041..=0x3096).contains(&cp) || cp == 0x30FC
        })
}

fn is_all_katakana(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            let cp = c as u32;
            (0x30A1..=0x30F6).contains(&cp) || cp == 0x30FC
        })
}

fn is_pure_ascii_alpha(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn load_id_def(path: &Path) -> Result<Vec<String>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut features = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let idx_s = parts.next().unwrap_or("");
        let feat = parts.next().unwrap_or("").trim_start();
        let idx: usize = idx_s
            .parse()
            .map_err(|e| format!("invalid id.def index {idx_s:?}: {e}"))?;
        if idx != features.len() {
            return Err(format!("Non-sequential id.def index {idx}"));
        }
        features.push(feat.to_string());
    }
    Ok(features)
}

pub fn compile_boundary_def(
    path: &Path,
    features: &[String],
) -> Result<(Vec<u16>, Vec<u16>), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let pat_to_re = |p: &str| -> Result<Regex, String> {
        let mut r = format!("^{}", p.replace('*', "[^,]+"));
        if !r.ends_with(',') {
            r.push_str("(?:,|$)");
        }
        Regex::new(&r).map_err(|e| format!("boundary.def regex {r:?}: {e}"))
    };

    let mut prefix_rules: Vec<(Regex, u16)> = Vec::new();
    let mut suffix_rules: Vec<(Regex, u16)> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let cost: u16 = parts[2]
            .parse()
            .map_err(|e| format!("boundary.def cost {:?}: {e}", parts[2]))?;
        match parts[0] {
            "PREFIX" => prefix_rules.push((pat_to_re(parts[1])?, cost)),
            "SUFFIX" => suffix_rules.push((pat_to_re(parts[1])?, cost)),
            _ => {}
        }
    }

    let mut prefix_pen = Vec::with_capacity(features.len());
    let mut suffix_pen = Vec::with_capacity(features.len());
    for feat in features {
        let mut pp = 0u16;
        for (pat, cost) in &prefix_rules {
            if pat.is_match(feat) {
                pp = *cost;
                break;
            }
        }
        let mut sp = 0u16;
        for (pat, cost) in &suffix_rules {
            if pat.is_match(feat) {
                sp = *cost;
                break;
            }
        }
        prefix_pen.push(pp);
        suffix_pen.push(sp);
    }
    Ok((prefix_pen, suffix_pen))
}

fn normalize_fullwidth_ascii(s: &str) -> String {
    s.chars()
        .map(|ch| {
            let cp = ch as u32;
            if (0xFF10..=0xFF19).contains(&cp)
                || (0xFF21..=0xFF3A).contains(&cp)
                || (0xFF41..=0xFF5A).contains(&cp)
            {
                char::from_u32(cp - 0xFEE0).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect()
}

fn sudachi_display_surface(row: &[String]) -> &str {
    let raw = row[0].as_str();
    for idx in [4usize, 12usize] {
        if let Some(cand) = row.get(idx) {
            if !cand.is_empty() && cand != raw && cand.eq_ignore_ascii_case(raw) {
                return cand.as_str();
            }
        }
    }
    raw
}

type SegmenterTable = (Vec<u16>, Vec<u16>, usize, usize, Vec<u8>);
type SegmenterRule = (Option<HashSet<usize>>, Option<HashSet<usize>>, bool);
type JmdictEntries = (
    HashSet<(String, String)>,
    HashSet<(String, String)>,
    HashSet<(String, String)>,
    HashSet<(String, String)>,
    Vec<(String, String, bool)>,
);
type SudachiCandidate = (String, u16, u16, i32, String, i32);
type SourceInfoTuple = (String, String, String, Option<String>, Option<String>);

/// JMdict word IDs are assigned chronologically; entries at or above this threshold
/// capture modern post-2015 vocabulary (e.g. 生成AI, 大規模言語モデル, オンライン会議, 深層学習).
const JMDICT_MODERN_ID: u32 = 2_800_000;

pub fn compile_segmenter_def(path: &Path, features: &[String]) -> Result<SegmenterTable, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let pos_count = features.len();

    let mut rules: Vec<SegmenterRule> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let l_pat = parts[0];
        let r_pat = parts[1];
        let is_bnd = parts[2].eq_ignore_ascii_case("true");

        let l_set = if l_pat != "*" {
            let pat = format!(r"\A(?:{})", l_pat.replace('*', "[^,]+"));
            let rx = Regex::new(&pat).map_err(|e| format!("segmenter.def regex {pat:?}: {e}"))?;
            Some(
                features
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| rx.is_match(f))
                    .map(|(i, _)| i)
                    .collect(),
            )
        } else {
            None
        };
        let r_set = if r_pat != "*" {
            let pat = format!(r"\A(?:{})", r_pat.replace('*', "[^,]+"));
            let rx = Regex::new(&pat).map_err(|e| format!("segmenter.def regex {pat:?}: {e}"))?;
            Some(
                features
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| rx.is_match(f))
                    .map(|(i, _)| i)
                    .collect(),
            )
        } else {
            None
        };
        rules.push((l_set, r_set, is_bnd));
    }

    let mut rid_sig_map: HashMap<Vec<i32>, usize> = HashMap::new();
    let mut rid_map = vec![0u16; pos_count];
    let mut rid_repr: Vec<usize> = Vec::new();
    for (rid, slot) in rid_map.iter_mut().enumerate() {
        let sig: Vec<i32> = if rid == 0 {
            vec![-1]
        } else {
            rules
                .iter()
                .enumerate()
                .filter_map(|(idx, (ls, _, _))| {
                    ls.as_ref()
                        .and_then(|s| s.contains(&rid).then_some(idx as i32))
                })
                .collect()
        };
        let cls = *rid_sig_map.entry(sig).or_insert_with(|| {
            let c = rid_repr.len();
            rid_repr.push(rid);
            c
        });
        *slot = cls as u16;
    }

    let mut lid_sig_map: HashMap<Vec<i32>, usize> = HashMap::new();
    let mut lid_map = vec![0u16; pos_count];
    let mut lid_repr: Vec<usize> = Vec::new();
    for (lid, slot) in lid_map.iter_mut().enumerate() {
        let sig: Vec<i32> = if lid == 0 {
            vec![-1]
        } else {
            rules
                .iter()
                .enumerate()
                .filter_map(|(idx, (_, rs, _))| {
                    rs.as_ref()
                        .and_then(|s| s.contains(&lid).then_some(idx as i32))
                })
                .collect()
        };
        let cls = *lid_sig_map.entry(sig).or_insert_with(|| {
            let c = lid_repr.len();
            lid_repr.push(lid);
            c
        });
        *slot = cls as u16;
    }

    let r_classes = rid_repr.len();
    let l_classes = lid_repr.len();
    let total_bits = r_classes * l_classes;
    let mut bits = vec![0u8; total_bits.div_ceil(8)];
    for (rc, &rid) in rid_repr.iter().enumerate() {
        for (lc, &lid) in lid_repr.iter().enumerate() {
            let mut val = true;
            if rid != 0 && lid != 0 {
                for (ls, rs, is_bnd) in &rules {
                    let lm = ls.as_ref().is_none_or(|s| s.contains(&rid));
                    let rm = rs.as_ref().is_none_or(|s| s.contains(&lid));
                    if lm && rm {
                        val = *is_bnd;
                        break;
                    }
                }
            }
            if val {
                let bit_idx = rc * l_classes + lc;
                bits[bit_idx >> 3] |= 1 << (bit_idx & 7);
            }
        }
    }

    Ok((rid_map, lid_map, r_classes, l_classes, bits))
}

pub fn compile_connection_matrix(path: &Path, pos_count: usize) -> Result<Vec<u8>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut lines = text.lines();
    let n: usize = lines
        .next()
        .ok_or("empty connection matrix")?
        .trim()
        .parse()
        .map_err(|e| format!("invalid connection matrix size: {e}"))?;
    if n != pos_count {
        return Err(format!(
            "Connection matrix size {n} != id.def size {pos_count}"
        ));
    }
    let mut vals = Vec::with_capacity(n * n);
    for line in lines {
        let s = line.trim();
        if s.is_empty() {
            continue;
        }
        vals.push(
            s.parse::<i32>()
                .map_err(|e| format!("invalid connection cost {s:?}: {e}"))?,
        );
    }
    if vals.len() != n * n {
        return Err(format!(
            "Expected {} connection entries, got {}",
            n * n,
            vals.len()
        ));
    }
    if !vals.is_empty() {
        vals[0] = 0; // BOS -> EOS
    }

    let words_per_row = n.div_ceil(64);
    let blocks_per_row = words_per_row.div_ceil(4);

    let mut row_modes: Vec<i16> = Vec::with_capacity(n);
    let mut row_val_starts: Vec<u32> = Vec::with_capacity(n);
    let mut row_block_ranks: Vec<u16> = Vec::with_capacity(n * blocks_per_row);
    let mut bit_words: Vec<u64> = Vec::with_capacity(n * words_per_row);
    let mut non_mode_vals: Vec<u8> = Vec::new();

    for r in 0..n {
        let row = &vals[r * n..(r + 1) * n];
        // Pick mode matching Python Counter.most_common(1) (ties broken by first seen order).
        let mut counts: HashMap<i32, (usize, usize)> = HashMap::new(); // val -> (count, first_idx)
        for (idx, &v) in row.iter().enumerate() {
            if v < 29000 {
                counts.entry(v).and_modify(|e| e.0 += 1).or_insert((1, idx));
            }
        }
        let mode_val = counts
            .into_iter()
            .max_by(|a, b| a.1 .0.cmp(&b.1 .0).then_with(|| b.1 .1.cmp(&a.1 .1)))
            .map(|(v, _)| v)
            .unwrap_or(0);
        let mode_q =
            ((mode_val + CONN_RESOLUTION / 2).div_euclid(CONN_RESOLUTION)).clamp(0, 254) as u8;
        row_modes.push(mode_val as i16);
        row_val_starts.push(non_mode_vals.len() as u32);

        let mut row_non_mode = 0u16;
        for b in 0..blocks_per_row {
            row_block_ranks.push(row_non_mode);
            let w_start = b * 4;
            let w_end = (w_start + 4).min(words_per_row);
            for w in w_start..w_end {
                let mut word = 0u64;
                let c_start = w * 64;
                let c_end = (c_start + 64).min(n);
                for (offset, &v) in row[c_start..c_end].iter().enumerate() {
                    if v >= 29000 {
                        word |= 1u64 << offset;
                        non_mode_vals.push(CONN_INVALID_BYTE);
                        row_non_mode += 1;
                    } else if v != mode_val {
                        let q = ((v + CONN_RESOLUTION / 2).div_euclid(CONN_RESOLUTION))
                            .clamp(0, 254) as u8;
                        if q != mode_q {
                            word |= 1u64 << offset;
                            non_mode_vals.push(q);
                            row_non_mode += 1;
                        }
                    }
                }
                bit_words.push(word);
            }
        }
    }

    let mut buf = Vec::new();
    for v in [
        n as u32,
        words_per_row as u32,
        blocks_per_row as u32,
        non_mode_vals.len() as u32,
        CONN_RESOLUTION as u32,
        0u32,
        0u32,
        0u32,
    ] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    for m in row_modes {
        buf.extend_from_slice(&m.to_le_bytes());
    }
    for s in row_val_starts {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    for r in row_block_ranks {
        buf.extend_from_slice(&r.to_le_bytes());
    }
    while buf.len() % 8 != 0 {
        buf.push(0);
    }
    for w in bit_words {
        buf.extend_from_slice(&w.to_le_bytes());
    }
    buf.extend_from_slice(&non_mode_vals);
    Ok(buf)
}

pub fn load_user_pos_def(
    path: &Path,
    features: &[String],
) -> Result<Vec<(u16, u16, u16, i16)>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let find_pos_id = |pattern: &str| -> u16 {
        let pat_s = pattern.replace("<cform>", "基本形");
        if let Some(i) = features.iter().position(|f| f == &pat_s) {
            return i as u16;
        }
        let parts: Vec<&str> = pat_s.split(',').collect();
        for (i, f) in features.iter().enumerate() {
            let fp: Vec<&str> = f.split(',').collect();
            if fp.len() >= parts.len()
                && parts
                    .iter()
                    .enumerate()
                    .all(|(k, &pk)| pk == "*" || fp[k] == pk)
            {
                return i as u16;
            }
        }
        let prefix2 = parts[..parts.len().min(2)].join(",");
        if let Some(i) = features.iter().position(|f| f.starts_with(&prefix2)) {
            return i as u16;
        }
        if let Some(i) = features.iter().position(|f| f.starts_with("名詞,一般,")) {
            return i as u16;
        }
        1
    };

    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let Some(enum_id) = mozc_pos_enum(cols[1].trim()) else {
            continue;
        };
        let pos_id = find_pos_id(cols[3].trim());
        let mut cost: i16 = cols[4]
            .trim()
            .parse()
            .map_err(|e| format!("user_pos.def cost {:?}: {e}", cols[4]))?;
        if cost == 0 {
            cost = 5000;
        }
        out.push((enum_id, pos_id, pos_id, cost));
    }
    out.sort_unstable();
    Ok(out)
}

#[derive(Clone, Copy)]
struct CanonPos {
    noun_general: u16,
    noun_sahen: u16,
    noun_adjectival: u16,
    noun_adverbial: u16,
    noun_proper: u16,
    noun_person: u16,
    noun_family: u16,
    noun_given: u16,
    noun_place: u16,
    noun_org: u16,
    noun_num: u16,
    noun_pronoun: u16,
    noun_suffix: u16,
    noun_counter: u16,
    adverb: u16,
    conj: u16,
    interj: u16,
    rentaishi: u16,
    prefix: u16,
    symbol: u16,
}

fn build_sudachi_pos_mapper(features: &[String]) -> CanonPos {
    let first = |prefix: &str| -> u16 {
        features
            .iter()
            .position(|f| f.starts_with(prefix))
            .map(|i| i as u16)
            .unwrap_or(1)
    };
    CanonPos {
        noun_general: first("名詞,一般,*,*,*,*"),
        noun_sahen: first("名詞,サ変接続,*,*,*,*"),
        noun_adjectival: first("名詞,形容動詞語幹,*,*,*,*"),
        noun_adverbial: first("名詞,副詞可能,*,*,*,*"),
        noun_proper: first("名詞,固有名詞,一般,*,*,*"),
        noun_person: first("名詞,固有名詞,人名,一般,*,*"),
        noun_family: first("名詞,固有名詞,人名,姓,*,*"),
        noun_given: first("名詞,固有名詞,人名,名,*,*"),
        noun_place: first("名詞,固有名詞,地域,一般,*,*"),
        noun_org: first("名詞,固有名詞,組織,*,*,*"),
        noun_num: first("名詞,数,*,*,*,*"),
        noun_pronoun: first("名詞,代名詞,一般,*,*,*"),
        noun_suffix: first("名詞,接尾,一般,*,*,*"),
        noun_counter: first("名詞,接尾,助数詞,*,*,*"),
        adverb: first("副詞,一般,*,*,*,*"),
        conj: first("接続詞,*,*,*,*,*"),
        interj: first("感動詞,*,*,*,*,*"),
        rentaishi: first("連体詞,*,*,*,*,*"),
        prefix: first("接頭詞,名詞接続,*,*,*,*"),
        symbol: first("記号,一般,*,*,*,*"),
    }
}

fn map_sudachi_pos(pos6: &[&str], c: &CanonPos) -> Option<u16> {
    let p0 = pos6.first().copied().unwrap_or("");
    let p1 = pos6.get(1).copied().unwrap_or("");
    let p2 = pos6.get(2).copied().unwrap_or("");
    let p3 = pos6.get(3).copied().unwrap_or("");

    match p0 {
        "名詞" => {
            if p1 == "固有名詞" {
                if p2 == "人名" {
                    return Some(match p3 {
                        "姓" => c.noun_family,
                        "名" => c.noun_given,
                        _ => c.noun_person,
                    });
                }
                if p2 == "地名" {
                    return Some(c.noun_place);
                }
                if p2 == "組織" {
                    return Some(c.noun_org);
                }
                return Some(c.noun_proper);
            }
            if p1 == "普通名詞" {
                if p2.contains("サ変") {
                    return Some(c.noun_sahen);
                }
                if p2.contains("形状詞") {
                    return Some(c.noun_adjectival);
                }
                if p2.contains("副詞可能") {
                    return Some(c.noun_adverbial);
                }
                if p2.contains("助数詞") {
                    return Some(c.noun_counter);
                }
                return Some(c.noun_general);
            }
            if p1 == "数詞" {
                return Some(c.noun_num);
            }
            Some(c.noun_general)
        }
        "代名詞" => Some(c.noun_pronoun),
        "形状詞" => Some(c.noun_adjectival),
        "副詞" => Some(c.adverb),
        "接続詞" => Some(c.conj),
        "感動詞" => Some(c.interj),
        "連体詞" => Some(c.rentaishi),
        "接頭辞" => Some(c.prefix),
        "接尾辞" => Some(c.noun_suffix),
        "記号" => Some(c.symbol),
        _ => None,
    }
}

fn load_jmdict(zip_path: &Path) -> Result<JmdictEntries, String> {
    let (_name, raw) = zip_read_file(zip_path, None)?;
    let data: Value =
        serde_json::from_slice(&raw).map_err(|e| format!("JMdict JSON parse error: {e}"))?;

    let mut common_pairs = HashSet::new();
    let mut uk_kanji_pairs = HashSet::new();
    let mut all_pairs = HashSet::new();
    let mut modern_pairs = HashSet::new();
    let mut extra_common = Vec::new();
    let mut extra_other = Vec::new();

    const SKIP_ENTRY_TAGS: &[&str] = &["sK", "sk", "oK", "ok", "iK", "ik", "rK", "rk"];
    const SKIP_SENSE_MISC: &[&str] = &["arch", "obs"];

    let has_skip_tag = |item: &Value| {
        item.get("tags")
            .and_then(|v| v.as_array())
            .is_some_and(|tags| {
                tags.iter()
                    .any(|t| t.as_str().is_some_and(|s| SKIP_ENTRY_TAGS.contains(&s)))
            })
    };

    if let Some(words) = data.get("words").and_then(|v| v.as_array()) {
        for word in words {
            let is_modern = word
                .get("id")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|id| id >= JMDICT_MODERN_ID);
            let kanji_list = word
                .get("kanji")
                .and_then(|v| v.as_array())
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            let kana_list = word
                .get("kana")
                .and_then(|v| v.as_array())
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            let senses = word
                .get("sense")
                .and_then(|v| v.as_array())
                .map(|v| v.as_slice())
                .unwrap_or(&[]);

            let has_uk = |s: &Value| {
                s.get("misc")
                    .and_then(|v| v.as_array())
                    .is_some_and(|m| m.iter().any(|x| x.as_str() == Some("uk")))
            };
            let is_deprecated = !senses.is_empty()
                && senses.iter().all(|s| {
                    s.get("misc").and_then(|v| v.as_array()).is_some_and(|m| {
                        m.iter()
                            .any(|x| x.as_str().is_some_and(|t| SKIP_SENSE_MISC.contains(&t)))
                    })
                });
            let is_uk = !senses.is_empty() && senses.iter().all(has_uk);
            let first_uk = !senses.is_empty() && has_uk(&senses[0]);

            for k in kana_list {
                let r_raw = k.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let r_norm = normalize_fullwidth_ascii(r_raw);
                let r_hira = katakana_to_hiragana(&r_norm);
                if encode_reading(&r_hira).is_none() {
                    continue;
                }
                let r_common = k.get("common").and_then(|v| v.as_bool()).unwrap_or(false);
                let r_skip = has_skip_tag(k);
                let applies: HashSet<&str> =
                    match k.get("appliesToKanji").and_then(|v| v.as_array()) {
                        Some(arr) => arr.iter().filter_map(|x| x.as_str()).collect(),
                        None => HashSet::from(["*"]),
                    };
                if r_common {
                    common_pairs.insert((r_hira.clone(), r_norm.clone()));
                    all_pairs.insert((r_hira.clone(), r_norm.clone()));
                    if r_norm != r_hira {
                        extra_common.push((r_hira.clone(), r_norm.clone(), true));
                    } else if is_uk || first_uk {
                        extra_common.push((r_hira.clone(), r_hira.clone(), true));
                    }
                } else if !r_skip && !is_deprecated && (r_norm != r_hira || kanji_list.is_empty()) {
                    let pair = (r_hira.clone(), r_norm.clone());
                    all_pairs.insert(pair.clone());
                    if is_modern && (kanji_list.is_empty() || is_uk || first_uk) {
                        modern_pairs.insert(pair);
                    }
                    if kanji_list.is_empty() || is_uk || first_uk {
                        extra_other.push((r_hira.clone(), r_norm.clone(), false));
                    }
                }
                for kj in kanji_list {
                    let raw_surf = kj.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    if raw_surf.is_empty() {
                        continue;
                    }
                    if !applies.contains("*") && !applies.contains(raw_surf) {
                        continue;
                    }
                    let surf = normalize_fullwidth_ascii(raw_surf);
                    let k_common =
                        kj.get("common").and_then(|v| v.as_bool()).unwrap_or(false) && r_common;
                    if k_common {
                        common_pairs.insert((r_hira.clone(), surf.clone()));
                        all_pairs.insert((r_hira.clone(), surf.clone()));
                        extra_common.push((r_hira.clone(), surf.clone(), true));
                    } else if !r_skip && !has_skip_tag(kj) && !is_deprecated {
                        let pair = (r_hira.clone(), surf.clone());
                        all_pairs.insert(pair.clone());
                        if is_modern {
                            modern_pairs.insert(pair);
                        }
                        extra_other.push((r_hira.clone(), surf.clone(), false));
                    }
                    if (is_uk || first_uk) && has_kanji(&surf) {
                        uk_kanji_pairs.insert((r_hira.clone(), surf));
                    }
                }
            }
        }
    }
    extra_common.extend(extra_other);
    Ok((
        common_pairs,
        uk_kanji_pairs,
        all_pairs,
        modern_pairs,
        extra_common,
    ))
}

/// Minimal RFC 4180 CSV parser (matches Python `csv.reader` on SudachiDict CSV files).
fn parse_csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    field.push('"');
                    i += 2;
                } else {
                    in_quotes = false;
                    i += 1;
                }
            } else {
                let start = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                field.push_str(&text[start..i]);
            }
        } else if b == b'"' && field.is_empty() {
            in_quotes = true;
            i += 1;
        } else if b == b',' {
            row.push(std::mem::take(&mut field));
            i += 1;
        } else if b == b'\r' || b == b'\n' {
            row.push(std::mem::take(&mut field));
            if !(row.len() == 1 && row[0].is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
            if b == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            let start = i;
            while i < bytes.len() && !matches!(bytes[i], b',' | b'\r' | b'\n') {
                i += 1;
            }
            field.push_str(&text[start..i]);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn load_sudachi_entries(
    zip_paths: &[PathBuf],
    canon_pos: &CanonPos,
    existing_pairs: &HashSet<(String, String)>,
    jmdict_all: &HashSet<(String, String)>,
    corpus_pair: &HashMap<(String, String), i64>,
    max_additions: usize,
) -> Result<Vec<SudachiCandidate>, String> {
    let mut candidates: HashMap<(String, String, u16), (i32, i32)> = HashMap::new();
    for zp in zip_paths {
        let (_name, raw) = zip_read_file(zp, None)?;
        let text = String::from_utf8(raw)
            .map_err(|e| format!("Sudachi CSV {} invalid UTF-8: {e}", zp.display()))?;
        for row in parse_csv_rows(&text) {
            if row.len() < 13 {
                continue;
            }
            if row[1] == "-1" || row[2] == "-1" {
                continue;
            }
            let raw_surface = &row[0];
            let surface = sudachi_display_surface(&row);
            let Ok(scost) = row[3].parse::<i32>() else {
                continue;
            };
            let pos6: Vec<&str> = row[5..11].iter().map(|s| s.as_str()).collect();
            let reading_kata = &row[11];
            if surface.is_empty() || reading_kata.is_empty() || reading_kata == "*" {
                continue;
            }
            if surface.chars().count() > 24 || reading_kata.chars().count() > 32 {
                continue;
            }
            if surface.chars().any(|c| (c as u32) < 0x21) {
                continue;
            }
            let reading = katakana_to_hiragana(reading_kata);
            if encode_reading(&reading).is_none() {
                continue;
            }
            let pair = (reading.clone(), surface.to_string());
            if existing_pairs.contains(&pair) {
                continue;
            }
            let Some(pos_id) = map_sudachi_pos(&pos6, canon_pos) else {
                continue;
            };
            let ccnt = corpus_pair
                .get(&pair)
                .copied()
                .or_else(|| {
                    (surface != raw_surface.as_str())
                        .then(|| {
                            corpus_pair
                                .get(&(reading.clone(), raw_surface.clone()))
                                .copied()
                        })
                        .flatten()
                })
                .unwrap_or(0);
            let in_jmdict = jmdict_all.contains(&pair);
            if scost > 9500 && ccnt < 3 && !in_jmdict {
                continue;
            }
            let mut mozc_cost = (4500.0 + scost as f64 * 0.38).round_ties_even() as i32;
            mozc_cost = mozc_cost.clamp(4800, 8200);
            if in_jmdict && scost > 9500 {
                mozc_cost = mozc_cost.min(7000);
            }
            if ccnt >= 15 && !is_pure_ascii_alpha(surface) {
                let boost = (260.0 * (1.0 + ccnt as f64 / 15.0).ln()).min(1800.0) as i32;
                mozc_cost = (mozc_cost - boost).max(3400);
            } else if pos6.get(1).copied() == Some("固有名詞") && ccnt < 15 && scost > 4000 {
                mozc_cost = (mozc_cost + 900).clamp(7400, 9500);
            }
            if is_pure_ascii_alpha(surface) {
                mozc_cost = (mozc_cost + 1800).min(12000);
            }
            let key = (reading, surface.to_string(), pos_id);
            candidates
                .entry(key)
                .and_modify(|prev| {
                    if mozc_cost < prev.0 {
                        prev.0 = mozc_cost;
                    }
                    if scost < prev.1 {
                        prev.1 = scost;
                    }
                })
                .or_insert((mozc_cost, scost));
        }
    }

    type RankedSudachiEntry = ((String, String, u16), (i32, i32));
    let mut ranked: Vec<RankedSudachiEntry> = candidates.into_iter().collect();
    ranked.sort_by(|a, b| {
        let pair_a = (a.0 .0.clone(), a.0 .1.clone());
        let pair_b = (b.0 .0.clone(), b.0 .1.clone());
        let adj_a = a.1 .0
            - if corpus_pair.get(&pair_a).copied().unwrap_or(0) >= 3 {
                2000
            } else if jmdict_all.contains(&pair_a) {
                1000
            } else {
                0
            };
        let adj_b = b.1 .0
            - if corpus_pair.get(&pair_b).copied().unwrap_or(0) >= 3 {
                2000
            } else if jmdict_all.contains(&pair_b) {
                1000
            } else {
                0
            };
        adj_a
            .cmp(&adj_b)
            .then_with(|| a.0 .0.cmp(&b.0 .0))
            .then_with(|| a.0 .1.cmp(&b.0 .1))
            .then_with(|| a.0 .2.cmp(&b.0 .2))
    });

    Ok(ranked
        .into_iter()
        .take(max_additions)
        .map(|((reading, surface, pos_id), (cost, scost))| {
            (reading, pos_id, pos_id, cost, surface, scost)
        })
        .collect())
}

#[derive(Default, Debug)]
pub struct JaCorpusCounts {
    pub uni_pair: HashMap<(String, String), i64>,
    pub uni_surf: HashMap<String, i64>,
    pub bi_surf: HashMap<(String, String), i64>,
}

pub fn load_corpus_counts(path: Option<&Path>) -> Result<JaCorpusCounts, String> {
    let mut out = JaCorpusCounts::default();
    let Some(p) = path else {
        return Ok(out);
    };
    if !p.is_file() {
        return Ok(out);
    }
    let text = fs::read_to_string(p).map_err(|e| format!("read({}): {e}", p.display()))?;
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        match parts[0] {
            "U" if parts.len() == 3 => {
                let cnt: i64 = parts[2]
                    .parse()
                    .map_err(|e| format!("corpus count U3: {e}"))?;
                *out.uni_surf.entry(parts[1].to_string()).or_insert(0) += cnt;
            }
            "U" if parts.len() >= 4 => {
                let cnt: i64 = parts[3]
                    .parse()
                    .map_err(|e| format!("corpus count U4: {e}"))?;
                *out.uni_pair
                    .entry((parts[1].to_string(), parts[2].to_string()))
                    .or_insert(0) += cnt;
                *out.uni_surf.entry(parts[2].to_string()).or_insert(0) += cnt;
            }
            "B" if parts.len() >= 4 => {
                let cnt: i64 = parts[3]
                    .parse()
                    .map_err(|e| format!("corpus count B: {e}"))?;
                *out.bi_surf
                    .entry((parts[1].to_string(), parts[2].to_string()))
                    .or_insert(0) += cnt;
            }
            _ => {}
        }
    }
    Ok(out)
}

pub fn build_roma_section(mozc_data: &Path) -> Result<Vec<u8>, String> {
    let desktop_path = mozc_data.join("preedit/romanji-hiragana.tsv");
    let mobile_path = mozc_data.join("preedit/qwerty_mobile-hiragana.tsv");

    let mut mobile_inputs = HashSet::new();
    let mobile_text = fs::read_to_string(&mobile_path)
        .map_err(|e| format!("read({}): {e}", mobile_path.display()))?;
    for line in mobile_text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(inp) = line.split('\t').next() {
            if !inp.is_empty() {
                mobile_inputs.insert(inp.to_string());
            }
        }
    }

    let mut rules: Vec<(String, String, String, u8)> = Vec::new();
    let desktop_text = fs::read_to_string(&desktop_path)
        .map_err(|e| format!("read({}): {e}", desktop_path.display()))?;
    for line in desktop_text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let inp = parts.first().copied().unwrap_or("");
        if inp.is_empty() {
            continue;
        }
        let out = parts.get(1).copied().unwrap_or("");
        let nxt = parts.get(2).copied().unwrap_or("");
        let flags = if mobile_inputs.contains(inp) {
            0u8
        } else {
            1u8
        };
        rules.push((inp.to_string(), out.to_string(), nxt.to_string(), flags));
    }
    rules.sort_by(|a, b| a.0.cmp(&b.0));

    let mut pool = StringPool::new();
    let mut recs = Vec::with_capacity(rules.len() * 16);
    for (inp, out, nxt, flags) in &rules {
        let (ioff, ilen) = pool.intern(inp);
        let (ooff, olen) = pool.intern(out);
        let (noff, nlen) = pool.intern(nxt);
        recs.extend_from_slice(&ioff.to_le_bytes());
        recs.extend_from_slice(&ooff.to_le_bytes());
        recs.extend_from_slice(&noff.to_le_bytes());
        recs.extend_from_slice(&[ilen as u8, olen as u8, nlen as u8, *flags]);
    }
    let pbytes = pool.into_bytes();
    let mut buf = Vec::with_capacity(16 + recs.len() + pbytes.len());
    for v in [rules.len() as u32, pbytes.len() as u32, 0u32, 0u32] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf.extend_from_slice(&recs);
    buf.extend_from_slice(&pbytes);
    Ok(buf)
}

pub fn build_sufx_section(mozc_data: &Path) -> Result<Vec<u8>, String> {
    let path = mozc_data.join("dictionary_oss/suffix.txt");
    let text = fs::read_to_string(&path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut items: Vec<(i16, String, String, u16, u16)> = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 5 {
            continue;
        }
        let lid: u16 = parts[1].parse().map_err(|e| format!("suffix lid: {e}"))?;
        let rid: u16 = parts[2].parse().map_err(|e| format!("suffix rid: {e}"))?;
        let cost: i16 = parts[3].parse().map_err(|e| format!("suffix cost: {e}"))?;
        items.push((cost, parts[0].to_string(), parts[4].to_string(), lid, rid));
    }
    items.sort();

    let mut pool = StringPool::new();
    let mut recs = Vec::with_capacity(items.len() * 20);
    for (cost, reading, surf, lid, rid) in &items {
        let (roff, rlen) = pool.intern(reading);
        let (soff, slen) = pool.intern(surf);
        recs.extend_from_slice(&roff.to_le_bytes());
        recs.extend_from_slice(&soff.to_le_bytes());
        recs.extend_from_slice(&(rlen as u16).to_le_bytes());
        recs.extend_from_slice(&(slen as u16).to_le_bytes());
        recs.extend_from_slice(&lid.to_le_bytes());
        recs.extend_from_slice(&rid.to_le_bytes());
        recs.extend_from_slice(&cost.to_le_bytes());
        recs.extend_from_slice(&0u16.to_le_bytes());
    }
    let pbytes = pool.into_bytes();
    let mut buf = Vec::with_capacity(16 + recs.len() + pbytes.len());
    for v in [items.len() as u32, pbytes.len() as u32, 0u32, 0u32] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf.extend_from_slice(&recs);
    buf.extend_from_slice(&pbytes);
    Ok(buf)
}

pub fn build_rcor_section(mozc_data: &Path) -> Result<Vec<u8>, String> {
    let path = mozc_data.join("dictionary_oss/reading_correction.tsv");
    let text = fs::read_to_string(&path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut items: Vec<(String, String, String)> = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let word = parts[0].trim();
        let err_r = parts[1].trim();
        let corr_r = parts[2].trim();
        if !word.is_empty() && !err_r.is_empty() && !corr_r.is_empty() {
            items.push((err_r.to_string(), corr_r.to_string(), word.to_string()));
        }
    }
    items.sort();

    let mut pool = StringPool::new();
    let mut recs = Vec::with_capacity(items.len() * 20);
    for (err_r, corr_r, word) in &items {
        let (eoff, elen) = pool.intern(err_r);
        let (coff, clen) = pool.intern(corr_r);
        let (woff, wlen) = pool.intern(word);
        recs.extend_from_slice(&eoff.to_le_bytes());
        recs.extend_from_slice(&coff.to_le_bytes());
        recs.extend_from_slice(&woff.to_le_bytes());
        recs.extend_from_slice(&(elen as u16).to_le_bytes());
        recs.extend_from_slice(&(clen as u16).to_le_bytes());
        recs.extend_from_slice(&(wlen as u16).to_le_bytes());
        recs.extend_from_slice(&0u16.to_le_bytes());
    }
    let pbytes = pool.into_bytes();
    let mut buf = Vec::with_capacity(16 + recs.len() + pbytes.len());
    for v in [items.len() as u32, pbytes.len() as u32, 0u32, 0u32] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf.extend_from_slice(&recs);
    buf.extend_from_slice(&pbytes);
    Ok(buf)
}

pub fn build_sknj_section(mozc_data: &Path) -> Result<Vec<u8>, String> {
    let sk_path = mozc_data.join("single_kanji/single_kanji.tsv");
    let vr_path = mozc_data.join("single_kanji/variant_rule.txt");

    let mut readings: Vec<(String, String)> = Vec::new();
    let sk_text =
        fs::read_to_string(&sk_path).map_err(|e| format!("read({}): {e}", sk_path.display()))?;
    for line in sk_text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 2 && !parts[0].is_empty() && !parts[1].is_empty() {
            readings.push((parts[0].to_string(), parts[1].to_string()));
        }
    }
    readings.sort_by(|a, b| a.0.cmp(&b.0));

    let mut variants: BTreeMap<String, String> = BTreeMap::new();
    let mut cur_type = String::new();
    let vr_text =
        fs::read_to_string(&vr_path).map_err(|e| format!("read({}): {e}", vr_path.display()))?;
    for line in vr_text.lines() {
        let s = line.trim();
        if s.is_empty() {
            cur_type.clear();
            continue;
        }
        if s.starts_with('#') {
            continue;
        }
        if !s.contains('\t') {
            cur_type = s.to_string();
        } else if !cur_type.is_empty() {
            let parts: Vec<&str> = s.split('\t').collect();
            if parts.len() >= 2 && !parts[0].is_empty() && !parts[1].is_empty() {
                variants
                    .entry(parts[0].to_string())
                    .or_insert_with(|| format!("{}の{cur_type}", parts[1]));
            }
        }
    }

    let mut pool = StringPool::new();
    let mut r_recs = Vec::with_capacity(readings.len() * 12);
    for (r, chars) in &readings {
        let (roff, rlen) = pool.intern(r);
        let (coff, clen) = pool.intern(chars);
        r_recs.extend_from_slice(&roff.to_le_bytes());
        r_recs.extend_from_slice(&coff.to_le_bytes());
        r_recs.extend_from_slice(&(rlen as u16).to_le_bytes());
        r_recs.extend_from_slice(&(clen as u16).to_le_bytes());
    }
    let mut v_recs = Vec::with_capacity(variants.len() * 12);
    for (tgt, desc) in &variants {
        let (toff, tlen) = pool.intern(tgt);
        let (doff, dlen) = pool.intern(desc);
        v_recs.extend_from_slice(&toff.to_le_bytes());
        v_recs.extend_from_slice(&doff.to_le_bytes());
        v_recs.extend_from_slice(&(tlen as u16).to_le_bytes());
        v_recs.extend_from_slice(&(dlen as u16).to_le_bytes());
    }
    let pbytes = pool.into_bytes();
    let mut buf = Vec::with_capacity(16 + r_recs.len() + v_recs.len() + pbytes.len());
    for v in [
        readings.len() as u32,
        variants.len() as u32,
        pbytes.len() as u32,
        0u32,
    ] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf.extend_from_slice(&r_recs);
    buf.extend_from_slice(&v_recs);
    buf.extend_from_slice(&pbytes);
    Ok(buf)
}

pub fn build_symb_section(mozc_data: &Path, cldr_emoji_path: &Path) -> Result<Vec<u8>, String> {
    let mut entries: Vec<(String, u8, usize, String, String, i8)> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut order = 0usize;

    let mut add_sym = |reading: &str, val: &str, desc: &str, kind: u8| {
        let reading = reading.trim();
        let val = val.trim();
        if reading.is_empty() || val.is_empty() {
            return;
        }
        let pair = (reading.to_string(), val.to_string());
        if !seen.insert(pair.clone()) {
            return;
        }
        let coff = if is_bracket_pair(val) { -1i8 } else { 0i8 };
        entries.push((pair.0, kind, order, pair.1, desc.trim().to_string(), coff));
        order += 1;
    };

    // 1. Mozc symbol.tsv
    let sym_path = mozc_data.join("symbol/symbol.tsv");
    let sym_text =
        fs::read_to_string(&sym_path).map_err(|e| format!("read({}): {e}", sym_path.display()))?;
    for (i, line) in sym_text.lines().enumerate() {
        if i == 0 || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let val = parts[1];
        let desc = parts.get(3).copied().unwrap_or("");
        for r in parts[2].split_whitespace() {
            add_sym(&katakana_to_hiragana(r), val, desc, 0);
        }
    }

    // 2. Mozc emoticon.tsv
    let emo_path = mozc_data.join("emoticon/emoticon.tsv");
    let emo_text =
        fs::read_to_string(&emo_path).map_err(|e| format!("read({}): {e}", emo_path.display()))?;
    for (i, line) in emo_text.lines().enumerate() {
        if i == 0 || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let val = parts[0];
        for r in parts[1].split_whitespace() {
            add_sym(&katakana_to_hiragana(r), val, "顔文字", 1);
        }
    }

    // 3. Mozc emoji_data.tsv
    let mozc_emoji = mozc_data.join("emoji/emoji_data.tsv");
    if mozc_emoji.is_file() {
        let txt = fs::read_to_string(&mozc_emoji)
            .map_err(|e| format!("read({}): {e}", mozc_emoji.display()))?;
        for line in txt.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 {
                continue;
            }
            let val = parts[1];
            let desc = match parts.get(4).copied() {
                Some(d) if !d.is_empty() => d,
                _ => "絵文字",
            };
            for r in parts[2].split_whitespace() {
                add_sym(&katakana_to_hiragana(r), val, desc, 2);
            }
        }
    }

    // 4. Unicode CLDR Japanese annotations
    if cldr_emoji_path.is_file() {
        let txt = fs::read_to_string(cldr_emoji_path)
            .map_err(|e| format!("read({}): {e}", cldr_emoji_path.display()))?;
        for line in txt.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 4 {
                continue;
            }
            let val = parts[0];
            let ja_name = parts[3];
            let mut kws = vec![ja_name];
            if let Some(kw_col) = parts.get(7) {
                if !kw_col.is_empty() {
                    kws.extend(kw_col.split('|'));
                }
            }
            let desc = if ja_name.is_empty() {
                "絵文字"
            } else {
                ja_name
            };
            for kw in kws {
                let kw = kw.trim();
                if kw.is_empty() {
                    continue;
                }
                let hira = katakana_to_hiragana(kw);
                if is_all_hiragana(&hira) {
                    add_sym(&hira, val, desc, 2);
                }
            }
        }
    }

    entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut pool = StringPool::new();
    let mut recs = Vec::with_capacity(entries.len() * 20);
    for (reading, kind, _ord, val, desc, coff) in &entries {
        let (roff, rlen) = pool.intern(reading);
        let (voff, vlen) = pool.intern(val);
        let (doff, dlen) = pool.intern(desc);
        recs.extend_from_slice(&roff.to_le_bytes());
        recs.extend_from_slice(&voff.to_le_bytes());
        recs.extend_from_slice(&doff.to_le_bytes());
        recs.extend_from_slice(&(rlen as u16).to_le_bytes());
        recs.extend_from_slice(&(vlen as u16).to_le_bytes());
        recs.extend_from_slice(&(dlen as u16).to_le_bytes());
        recs.push(*kind);
        recs.push(*coff as u8);
    }
    let pbytes = pool.into_bytes();
    let mut buf = Vec::with_capacity(16 + recs.len() + pbytes.len());
    for v in [entries.len() as u32, pbytes.len() as u32, 0u32, 0u32] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf.extend_from_slice(&recs);
    buf.extend_from_slice(&pbytes);
    Ok(buf)
}

pub fn build_trie_and_postings(
    postings_by_key: &BTreeMap<Vec<u8>, Vec<u32>>,
) -> (Vec<u8>, Vec<u8>, usize, usize, usize) {
    let mut nodes_children: Vec<BTreeMap<u8, usize>> = vec![BTreeMap::new()];
    let mut nodes_posts: Vec<Vec<u32>> = vec![Vec::new()];

    for (key, posts) in postings_by_key {
        let mut cur = 0usize;
        for &b in key {
            let nxt = if let Some(&id) = nodes_children[cur].get(&b) {
                id
            } else {
                let id = nodes_children.len();
                nodes_children[cur].insert(b, id);
                nodes_children.push(BTreeMap::new());
                nodes_posts.push(Vec::new());
                id
            };
            cur = nxt;
        }
        nodes_posts[cur] = posts.clone();
    }

    let is_direct_leaf: Vec<bool> = (0..nodes_children.len())
        .map(|i| i != 0 && nodes_children[i].is_empty() && nodes_posts[i].len() == 1)
        .collect();
    let mut old_to_new: Vec<usize> = vec![usize::MAX; nodes_children.len()];
    let mut kept_nodes: Vec<usize> = Vec::new();
    for i in 0..nodes_children.len() {
        if !is_direct_leaf[i] {
            old_to_new[i] = kept_nodes.len();
            kept_nodes.push(i);
        }
    }

    let mut trie_nodes = Vec::with_capacity(kept_nodes.len() * 12);
    let mut edge_targets: Vec<u32> = Vec::new();
    let mut edge_keys: Vec<u8> = Vec::new();
    let mut postings_arr: Vec<u32> = Vec::new();

    for &old_idx in &kept_nodes {
        let child_start = edge_targets.len() as u32;
        for (&k, &c_old) in &nodes_children[old_idx] {
            if is_direct_leaf[c_old] {
                let eid = nodes_posts[c_old][0];
                assert_eq!(eid & K_TRIE_LEAF_BIT, 0);
                edge_targets.push(K_TRIE_LEAF_BIT | eid);
            } else {
                edge_targets.push(old_to_new[c_old] as u32);
            }
            edge_keys.push(k);
        }
        let child_count = nodes_children[old_idx].len();
        let post_start = postings_arr.len() as u32;
        postings_arr.extend_from_slice(&nodes_posts[old_idx]);
        let post_count = nodes_posts[old_idx].len();
        assert!(child_count <= 0xFFFF && post_count <= 0xFFFF);

        trie_nodes.extend_from_slice(&child_start.to_le_bytes());
        trie_nodes.extend_from_slice(&post_start.to_le_bytes());
        trie_nodes.extend_from_slice(&(child_count as u16).to_le_bytes());
        trie_nodes.extend_from_slice(&(post_count as u16).to_le_bytes());
    }

    let node_count = kept_nodes.len();
    let edge_count = edge_targets.len();
    let mut trie_buf = Vec::with_capacity(16 + trie_nodes.len() + edge_count * 5);
    for v in [node_count as u32, edge_count as u32, 0u32, 0u32] {
        trie_buf.extend_from_slice(&v.to_le_bytes());
    }
    trie_buf.extend_from_slice(&trie_nodes);
    for t in &edge_targets {
        trie_buf.extend_from_slice(&t.to_le_bytes());
    }
    trie_buf.extend_from_slice(&edge_keys);

    let mut post_buf = Vec::with_capacity(postings_arr.len() * 4);
    for p in &postings_arr {
        post_buf.extend_from_slice(&p.to_le_bytes());
    }
    (
        trie_buf,
        post_buf,
        node_count,
        edge_count,
        postings_arr.len(),
    )
}

pub fn pack_ja_dict(sections: &[(&str, Vec<u8>, u32)]) -> Vec<u8> {
    let header_size = 24usize;
    let table_size = 16 * sections.len();
    let mut cur = header_size + table_size;
    if !cur.is_multiple_of(8) {
        cur += 8 - (cur % 8);
    }

    let mut descs = Vec::with_capacity(table_size);
    let mut payload = Vec::new();
    for (tag, data, count) in sections {
        assert_eq!(tag.len(), 4);
        if !cur.is_multiple_of(8) {
            let pad = 8 - (cur % 8);
            payload.resize(payload.len() + pad, 0);
            cur += pad;
        }
        descs.extend_from_slice(tag.as_bytes());
        descs.extend_from_slice(&(cur as u32).to_le_bytes());
        descs.extend_from_slice(&(data.len() as u32).to_le_bytes());
        descs.extend_from_slice(&count.to_le_bytes());
        payload.extend_from_slice(data);
        cur += data.len();
    }

    let table_pad_len = (8 - ((header_size + table_size) % 8)) % 8;
    let total_size = header_size + table_size + table_pad_len + payload.len();
    assert_eq!(total_size, cur);

    let mut buf = Vec::with_capacity(total_size);
    buf.extend_from_slice(MAGIC);
    for v in [
        VERSION,
        0u32,
        total_size as u32,
        0u32,
        sections.len() as u32,
    ] {
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf.extend_from_slice(&descs);
    buf.resize(buf.len() + table_pad_len, 0);
    buf.extend_from_slice(&payload);

    let crc = crc32(&buf);
    buf[16..20].copy_from_slice(&crc.to_le_bytes());
    buf
}

fn default_cache_dir() -> PathBuf {
    let t3_parent = Path::new("/home/tony/t3-apps/SebType/scratch");
    if t3_parent.exists() {
        return t3_parent.join("cache/japanese");
    }
    default_home_cache().join("japanese")
}

struct JaBuildStats {
    file_bytes: usize,
    sha256: String,
    entries: usize,
    entries_eq_reading: usize,
    entries_eq_katakana: usize,
    unique_readings: usize,
    trie_nodes: usize,
    trie_edges: usize,
    postings: usize,
    pos_count: usize,
    bigrams: usize,
    sudachi_added: usize,
    jmdict_added: usize,
}

fn write_manifests(
    out_dir: &Path,
    mozc_data: &Path,
    sudachi_legal_path: &Path,
    corpus_counts: Option<&Path>,
    stats: &JaBuildStats,
) -> Result<(), String> {
    let root = repo_root();
    let mut sources_info: Vec<SourceInfoTuple> = Vec::new();
    let mut sorted_specs: Vec<&SourceSpec> = SOURCES.iter().collect();
    sorted_specs.sort_by_key(|s| s.key);
    for meta in sorted_specs {
        sources_info.push((
            meta.key.to_string(),
            meta.desc.to_string(),
            meta.license.to_string(),
            Some(meta.url.to_string()),
            Some(meta.sha256.to_string()),
        ));
    }
    let mozc_disp = mozc_data
        .strip_prefix(&root)
        .unwrap_or(mozc_data)
        .display()
        .to_string();
    sources_info.push((
        "mozc_oss_data".into(),
        format!("Mozc OSS dictionary/POS/connection/rules/preedit/symbol/emoticon/single_kanji/emoji from {mozc_disp}"),
        "BSD-3-Clause + NAIST IPAdic/ICOT + Okinawa Dictionary (PD)".into(),
        Some("https://github.com/google/mozc".into()),
        None,
    ));
    sources_info.push((
        "unicode_cldr_emoji".into(),
        "Unicode CLDR Japanese emoji annotations (android/app/src/main/assets/emoji/emoji.txt)"
            .into(),
        "Unicode-3.0".into(),
        Some("https://github.com/unicode-org/cldr-json".into()),
        None,
    ));
    if let Some(cc) = corpus_counts {
        let cc_sha = sha256_file(cc).map_err(|e| format!("sha256({}): {e}", cc.display()))?;
        let name = cc
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("corpus-counts.tsv");
        sources_info.push((
            "corpus_counts".into(),
            format!("SebType open Japanese train-split counts ({name})"),
            "CC BY-SA 4.0".into(),
            None,
            Some(cc_sha),
        ));
    }

    let mut lines = vec![
        "SebType Japanese Binary Dictionary (ja.dict, SBJA v1)".to_string(),
        "Compiled Output License: CC BY-SA 4.0 (zero GPL/AGPL/NC sources)".to_string(),
        String::new(),
        "Compiled from the following openly licensed sources:".to_string(),
        String::new(),
    ];
    for (name, desc, lic, url, sha) in &sources_info {
        lines.push(format!("- {name}: {desc}"));
        lines.push(format!("  License: {lic}"));
        if let Some(u) = url {
            lines.push(format!("  URL: {u}"));
        }
        if let Some(s) = sha {
            lines.push(format!("  SHA-256: {s}"));
        }
    }

    let apache_license = root.join("LICENSE-SebType");
    let unicode_license = root.join("android/app/src/main/assets/emoji/LICENSE.txt");
    let mozc_license = mozc_data
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("LICENSE"))
        .unwrap_or_else(|| PathBuf::from("LICENSE"));

    let read_req = |label: &str, p: &Path| -> Result<String, String> {
        if !p.is_file() {
            return Err(format!(
                "Required upstream license file ({label}) not found at {}",
                p.display()
            ));
        }
        fs::read_to_string(p)
            .map(|s| s.trim_end().to_string())
            .map_err(|e| format!("read({}): {e}", p.display()))
    };
    let sudachi_legal_txt = read_req("SudachiDict LEGAL", sudachi_legal_path)?;
    let apache_txt = read_req("Apache-2.0 LICENSE-SebType", &apache_license)?;
    let unicode_txt = read_req("Unicode LICENSE.txt", &unicode_license)?;
    let mozc_txt = read_req("Mozc/NAIST/ICOT LICENSE", &mozc_license)?;

    lines.extend([
        String::new(),
        "========================================================================".into(),
        "UPSTREAM COPYRIGHT NOTICES AND LICENSE TERMS".into(),
        "========================================================================".into(),
        String::new(),
        "--- WorksApplications SudachiDict LEGAL Notice (Apache-2.0, UniDic, NEologd) ---".into(),
        sudachi_legal_txt,
        String::new(),
        "--- Apache License, Version 2.0 (applies to SudachiDict) ---".into(),
        apache_txt,
        String::new(),
        "--- EDRDG JMdict (CC BY-SA 4.0) ---".into(),
        "This dictionary uses the JMdict dictionary files, the property of the Electronic".into(),
        "Dictionary Research and Development Group (EDRDG), used in conformance with the".into(),
        "Group's licence (Creative Commons Attribution-ShareAlike 4.0 International,".into(),
        "https://creativecommons.org/licenses/by-sa/4.0/).".into(),
        String::new(),
        "--- Unicode CLDR Emoji Annotations (Unicode-3.0) ---".into(),
        unicode_txt,
        String::new(),
        "--- Mozc OSS, NAIST IPAdic, ICOT Free Software & Okinawa Dictionary ---".into(),
        mozc_txt,
    ]);
    let mut lic_out = lines.join("\n");
    lic_out.push('\n');
    fs::write(out_dir.join("LICENSE"), lic_out).map_err(|e| format!("write LICENSE: {e}"))?;

    let file_mb = format!("{:.2} MB", stats.file_bytes as f64 / (1024.0 * 1024.0));
    let mut src_lines = vec![
        "SebType Japanese Binary Lexicon (ja.dict, SBJA v1) — Source Manifest".to_string(),
        "====================================================================".to_string(),
        String::new(),
        "Output license: CC BY-SA 4.0 (0% GPL).".to_string(),
        "Build script license: Apache-2.0.".to_string(),
        String::new(),
        "Pinned upstream sources:".to_string(),
    ];
    for (name, desc, lic, url, sha) in &sources_info {
        src_lines.push(format!("- {name}: {desc}"));
        src_lines.push(format!("  License: {lic}"));
        if let Some(u) = url {
            src_lines.push(format!("  URL:     {u}"));
        }
        if let Some(s) = sha {
            src_lines.push(format!("  SHA-256: {s}"));
        }
    }
    src_lines.extend([
        String::new(),
        "Build summary:".into(),
        format!("  file_bytes: {}", stats.file_bytes),
        format!("  file_mb: {file_mb}"),
        format!("  sha256: {}", stats.sha256),
        format!("  entries: {}", stats.entries),
        format!("  entries_eq_reading: {}", stats.entries_eq_reading),
        format!("  entries_eq_katakana: {}", stats.entries_eq_katakana),
        format!("  unique_readings: {}", stats.unique_readings),
        format!("  trie_nodes: {}", stats.trie_nodes),
        format!("  trie_edges: {}", stats.trie_edges),
        format!("  postings: {}", stats.postings),
        format!("  pos_count: {}", stats.pos_count),
        format!("  bigrams: {}", stats.bigrams),
        format!("  sudachi_added: {}", stats.sudachi_added),
        format!("  jmdict_added: {}", stats.jmdict_added),
    ]);
    let mut src_out = src_lines.join("\n");
    src_out.push('\n');
    fs::write(out_dir.join("SOURCE.txt"), src_out).map_err(|e| format!("write SOURCE.txt: {e}"))
}

pub struct JaBuildOptions {
    pub out_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub mozc_data: PathBuf,
    pub corpus_counts: Option<PathBuf>,
    pub max_entries: usize,
    pub max_sudachi: usize,
    pub max_bigrams: usize,
    pub offline: bool,
}

pub fn build_japanese(opts: &JaBuildOptions) -> Result<(), String> {
    fs::create_dir_all(&opts.out_dir)
        .map_err(|e| format!("create_dir_all({}): {e}", opts.out_dir.display()))?;
    if !opts.mozc_data.join("dictionary_oss/id.def").is_file() {
        return Err(format!(
            "error: --mozc-data {} is missing dictionary_oss/id.def (pass src/data from upstream google/mozc 3.35.6354, commit 0136c35782536cb43d710575c311cd4185982738)",
            opts.mozc_data.display()
        ));
    }

    let root = repo_root();
    let cldr_emoji = root.join("android/app/src/main/assets/emoji/emoji.txt");

    let mut fetched: HashMap<&'static str, PathBuf> = HashMap::new();
    for spec in SOURCES {
        let p = fetch_source(&opts.cache_dir, spec, opts.offline)?;
        fetched.insert(spec.key, p);
    }

    let features = load_id_def(&opts.mozc_data.join("dictionary_oss/id.def"))?;
    let pos_count = features.len();
    eprintln!("Loaded {pos_count} POS IDs from id.def");

    let (prefix_pen, suffix_pen) =
        compile_boundary_def(&opts.mozc_data.join("rules/boundary.def"), &features)?;
    let (seg_rid_map, seg_lid_map, seg_rc, seg_lc, seg_bits) =
        compile_segmenter_def(&opts.mozc_data.join("rules/segmenter.def"), &features)?;
    let conn_bytes = compile_connection_matrix(
        &opts
            .mozc_data
            .join("dictionary_oss/connection_single_column.txt"),
        pos_count,
    )?;
    let user_pos_entries =
        load_user_pos_def(&opts.mozc_data.join("rules/user_pos.def"), &features)?;

    let (jmdict_common, jmdict_uk_kanji, jmdict_all, jmdict_modern, jmdict_extras) =
        load_jmdict(&fetched["jmdict"])?;
    eprintln!(
        "Loaded JMdict: {} common pairs, {} uk-kanji pairs, {} modern pairs, {} total pairs",
        jmdict_common.len(),
        jmdict_uk_kanji.len(),
        jmdict_modern.len(),
        jmdict_all.len()
    );

    let corpus = load_corpus_counts(opts.corpus_counts.as_deref())?;
    let mut reading_total: HashMap<String, i64> = HashMap::new();
    let mut reading_top2: HashMap<String, (i64, i64)> = HashMap::new();
    for ((r, _s), &cnt) in &corpus.uni_pair {
        *reading_total.entry(r.clone()).or_insert(0) += cnt;
        let t2 = reading_top2.entry(r.clone()).or_insert((0, 0));
        if cnt > t2.0 {
            t2.1 = t2.0;
            t2.0 = cnt;
        } else if cnt > t2.1 {
            t2.1 = cnt;
        }
    }
    let reading_second_share: HashMap<String, f64> = reading_top2
        .into_iter()
        .filter_map(|(r, (_t1, t2))| {
            let tot = reading_total.get(&r).copied().unwrap_or(0);
            if t2 > 0 && tot > 0 {
                Some((r, t2 as f64 / tot as f64))
            } else {
                None
            }
        })
        .collect();

    const ALWAYS_KEEP_PREFIXES: &[&str] = &[
        "助詞,",
        "助動詞,",
        "接続詞,",
        "感動詞,",
        "連体詞,",
        "接頭詞,",
        "フィラー,",
        "記号,",
        "その他,",
        "名詞,接尾,",
        "名詞,代名詞,",
        "名詞,非自立,",
        "名詞,数,",
        "動詞,非自立,",
        "形容詞,非自立,",
        "副詞,",
    ];
    let is_always_keep_pos: Vec<bool> = features
        .iter()
        .map(|feat| ALWAYS_KEEP_PREFIXES.iter().any(|p| feat.starts_with(p)))
        .collect();

    let mut always_entries: HashMap<(String, String, u16, u16), i32> = HashMap::new();
    let mut ranked_entries: HashMap<(String, String, u16, u16), i32> = HashMap::new();
    let mut existing_pairs: HashSet<(String, String)> = HashSet::new();

    for i in 0..10 {
        let dpath = opts
            .mozc_data
            .join(format!("dictionary_oss/dictionary0{i}.txt"));
        let text =
            fs::read_to_string(&dpath).map_err(|e| format!("read({}): {e}", dpath.display()))?;
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 5 {
                continue;
            }
            let reading = parts[0];
            let Ok(lid) = parts[1].parse::<u16>() else {
                continue;
            };
            let Ok(rid) = parts[2].parse::<u16>() else {
                continue;
            };
            let Ok(mut cost) = parts[3].parse::<i32>() else {
                continue;
            };
            let surf = parts[4];
            if (lid as usize) >= pos_count || (rid as usize) >= pos_count {
                continue;
            }
            if encode_reading(reading).is_none() || surf.is_empty() {
                continue;
            }
            let pair = (reading.to_string(), surf.to_string());
            existing_pairs.insert(pair.clone());

            let is_always = is_always_keep_pos[lid as usize] || is_always_keep_pos[rid as usize];

            if is_all_hiragana(reading) {
                if is_pure_ascii_alpha(surf) {
                    cost = (cost + 1800).min(15000);
                } else if is_ascii_digits(surf)
                    && features[lid as usize].starts_with("名詞,数,アラビア数字")
                {
                    cost = (cost + 2200).min(15000);
                }
            }

            if jmdict_uk_kanji.contains(&pair) && !jmdict_common.contains(&pair) {
                cost = (cost + 900).min(15000);
            } else if jmdict_common.contains(&pair) {
                cost = (cost - 120).max(0);
            }

            let feat_lid = &features[lid as usize];
            let is_noun_or_kata = feat_lid.starts_with("名詞,一般,")
                || feat_lid.starts_with("名詞,固有名詞,")
                || feat_lid.starts_with("名詞,サ変接続,")
                || feat_lid.starts_with("名詞,形容動詞語幹,")
                || is_all_katakana(surf);
            if !corpus.uni_pair.is_empty()
                && !is_always
                && is_noun_or_kata
                && !is_pure_ascii_alpha(surf)
                && !is_ascii_digits(surf)
            {
                let rtot = reading_total.get(reading).copied().unwrap_or(0);
                let cnt = corpus.uni_pair.get(&pair).copied().unwrap_or(0);
                if rtot >= 15 {
                    let share = cnt as f64 / rtot as f64;
                    let hira_cnt = corpus
                        .uni_pair
                        .get(&(reading.to_string(), reading.to_string()))
                        .copied()
                        .unwrap_or(0);
                    let hira_share = hira_cnt as f64 / rtot as f64;
                    let second_share = reading_second_share.get(reading).copied().unwrap_or(0.0);
                    if cnt >= 15
                        && share >= 0.45
                        && second_share < 0.16
                        && !jmdict_uk_kanji.contains(&pair)
                        && !(has_kanji(surf) && hira_share >= 0.25)
                    {
                        let scale = (share / 0.6).min(1.0);
                        let boost =
                            (65.0 * (1.0 + cnt as f64 / 15.0).ln() * scale).min(480.0) as i32;
                        cost = (cost - boost).max(500);
                    } else if feat_lid.starts_with("名詞,固有名詞,") && rtot >= 100 && cnt == 0
                    {
                        cost = (cost + 350).min(15000);
                    } else if has_kanji(surf) && hira_share >= 0.65 && share < 0.12 && rtot >= 30 {
                        cost = (cost + 650).min(15000);
                    }
                }
            }

            let key = (pair.0, pair.1, lid, rid);
            let target = if is_always {
                &mut always_entries
            } else {
                &mut ranked_entries
            };
            target
                .entry(key)
                .and_modify(|prev| {
                    if cost < *prev {
                        *prev = cost;
                    }
                })
                .or_insert(cost);
        }
    }

    // 5b. Mozc aux_dictionary.tsv
    let aux_path = opts.mozc_data.join("dictionary_oss/aux_dictionary.tsv");
    if aux_path.is_file() {
        let mut by_pair: HashMap<(String, String), (u16, u16, i32, bool)> = HashMap::new();
        for ((r, s, lid, rid), &c) in &always_entries {
            let k = (r.clone(), s.clone());
            by_pair
                .entry(k)
                .and_modify(|prev| {
                    if c < prev.2 {
                        *prev = (*lid, *rid, c, true);
                    }
                })
                .or_insert((*lid, *rid, c, true));
        }
        for ((r, s, lid, rid), &c) in &ranked_entries {
            let k = (r.clone(), s.clone());
            by_pair
                .entry(k)
                .and_modify(|prev| {
                    if c < prev.2 {
                        *prev = (*lid, *rid, c, false);
                    }
                })
                .or_insert((*lid, *rid, c, false));
        }
        let aux_text = fs::read_to_string(&aux_path)
            .map_err(|e| format!("read({}): {e}", aux_path.display()))?;
        for line in aux_text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 5 {
                continue;
            }
            let (r, surf, base_r, base_s) = (cols[0], cols[1], cols[2], cols[3]);
            if encode_reading(r).is_none() {
                continue;
            }
            let Some(&(lid, rid, base_cost, base_always)) =
                by_pair.get(&(base_r.to_string(), base_s.to_string()))
            else {
                continue;
            };
            let delta: i32 = cols[4]
                .parse()
                .map_err(|e| format!("aux_dictionary delta {:?}: {e}", cols[4]))?;
            let new_cost = (base_cost + delta).clamp(0, 15000);
            existing_pairs.insert((r.to_string(), surf.to_string()));
            let target = if base_always {
                &mut always_entries
            } else {
                &mut ranked_entries
            };
            target
                .entry((r.to_string(), surf.to_string(), lid, rid))
                .and_modify(|prev| {
                    if new_cost < *prev {
                        *prev = new_cost;
                    }
                })
                .or_insert(new_cost);
        }
    }

    // 6. Merge modern SudachiDict vocabulary
    let canon_pos = build_sudachi_pos_mapper(&features);
    let sudachi_added = load_sudachi_entries(
        &[
            fetched["sudachi_small"].clone(),
            fetched["sudachi_core"].clone(),
        ],
        &canon_pos,
        &existing_pairs,
        &jmdict_all,
        &corpus.uni_pair,
        opts.max_sudachi,
    )?;
    eprintln!(
        "Merged {} modern entries from SudachiDict core/small",
        sudachi_added.len()
    );
    let sudachi_added_count = sudachi_added.len();
    let mut protected_low_scost_proper: HashSet<(String, String)> = HashSet::new();
    for (reading, lid, rid, cost, surf, scost) in sudachi_added {
        let pair = (reading.clone(), surf.clone());
        if scost <= 4000 && features[lid as usize].starts_with("名詞,固有名詞,") {
            protected_low_scost_proper.insert(pair.clone());
        }
        existing_pairs.insert(pair);
        ranked_entries
            .entry((reading, surf, lid, rid))
            .and_modify(|prev| {
                if cost < *prev {
                    *prev = cost;
                }
            })
            .or_insert(cost);
    }

    // 7. Merge missing JMdict entries (common first, then non-common at higher cost)
    let mut jmdict_added = 0usize;
    let noun_id = canon_pos.noun_general;
    for (reading, surf, is_common) in jmdict_extras {
        if surf.is_empty() || surf.chars().count() > 24 || surf.chars().any(|c| (c as u32) < 0x21) {
            continue;
        }
        let pair = (reading.clone(), surf.clone());
        if existing_pairs.contains(&pair) {
            continue;
        }
        existing_pairs.insert(pair);
        let cost = if is_common {
            if is_all_hiragana(&surf) || is_all_katakana(&surf) {
                5600
            } else {
                6200
            }
        } else if is_all_hiragana(&surf) || is_all_katakana(&surf) {
            6800
        } else {
            7000
        };
        let key = (reading, surf, noun_id, noun_id);
        if let std::collections::hash_map::Entry::Vacant(v) = ranked_entries.entry(key) {
            v.insert(cost);
            jmdict_added += 1;
        }
    }
    eprintln!("Merged {jmdict_added} supplementary entries from JMdict");

    // 8. Select final entry budget
    let always_list: Vec<(String, String, u16, u16, i32)> = always_entries
        .into_iter()
        .map(|((r, s, l, ri), c)| (r, s, l, ri, c))
        .collect();
    let remaining_budget = opts.max_entries.saturating_sub(always_list.len());

    let mut ranked_vec: Vec<((String, String, u16, u16), i32)> =
        ranked_entries.into_iter().collect();
    ranked_vec.sort_by(|a, b| {
        let score = |item: &((String, String, u16, u16), i32)| -> i32 {
            let ((r, s, lid, _rid), cost) = item;
            let mut adj = *cost;
            let pair = (r.clone(), s.clone());
            if jmdict_common.contains(&pair) {
                adj -= 800;
            } else if jmdict_modern.contains(&pair) {
                adj -= 1800;
            } else if jmdict_all.contains(&pair) {
                adj -= 350;
            }
            let ccnt = corpus.uni_pair.get(&pair).copied().unwrap_or(0);
            if ccnt >= 2 {
                adj -= (500.0 * (1.0 + ccnt as f64).ln()).min(3000.0) as i32;
            } else if features[*lid as usize].starts_with("名詞,固有名詞,")
                && !protected_low_scost_proper.contains(&pair)
            {
                adj += 450;
            }
            adj
        };
        score(a)
            .cmp(&score(b))
            .then_with(|| a.0 .0.cmp(&b.0 .0))
            .then_with(|| a.0 .1.cmp(&b.0 .1))
            .then_with(|| a.0 .2.cmp(&b.0 .2))
            .then_with(|| a.0 .3.cmp(&b.0 .3))
    });

    let mut final_entries = always_list;
    for ((r, s, l, ri), c) in ranked_vec.into_iter().take(remaining_budget) {
        final_entries.push((r, s, l, ri, c));
    }
    final_entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.4.cmp(&b.4))
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    // 9. Pack ENTR + STRP + TRIE + POST
    let mut strp = StringPool::new();
    let mut entr_recs = Vec::with_capacity(final_entries.len() * 12);
    let mut postings_by_key: BTreeMap<Vec<u8>, Vec<u32>> = BTreeMap::new();
    let mut surf_to_best_eid: HashMap<String, u32> = HashMap::new();
    let mut surf_best_cost: HashMap<String, i16> = HashMap::new();
    let mut eq_read_cnt = 0usize;
    let mut eq_kata_cnt = 0usize;

    for (eid, (reading, surf, lid, rid, cost)) in final_entries.iter().enumerate() {
        let eid_u32 = eid as u32;
        let cost_i16 = (*cost).clamp(-32768, 32767) as i16;
        let (surf_off, surf_len) = if surf == reading {
            eq_read_cnt += 1;
            (K_SURF_EQ_READING, 0u16)
        } else if surf == &hiragana_to_katakana(reading) {
            eq_kata_cnt += 1;
            (K_SURF_EQ_KATAKANA, 0u16)
        } else {
            let (off, len) = strp.intern(surf);
            assert_eq!(off & (K_SURF_EQ_READING | K_SURF_EQ_KATAKANA), 0);
            assert!(len <= 0xFFFF);
            (off, len as u16)
        };
        entr_recs.extend_from_slice(&surf_off.to_le_bytes());
        entr_recs.extend_from_slice(&surf_len.to_le_bytes());
        entr_recs.extend_from_slice(&lid.to_le_bytes());
        entr_recs.extend_from_slice(&rid.to_le_bytes());
        entr_recs.extend_from_slice(&cost_i16.to_le_bytes());

        let rkey = encode_reading(reading).ok_or("unexpected invalid reading")?;
        postings_by_key.entry(rkey).or_default().push(eid_u32);

        let replace = surf_best_cost
            .get(surf)
            .is_none_or(|&prev_c| cost_i16 < prev_c);
        if replace {
            surf_best_cost.insert(surf.clone(), cost_i16);
            surf_to_best_eid.insert(surf.clone(), eid_u32);
        }
    }

    let mut entr_bytes = Vec::with_capacity(16 + entr_recs.len());
    for v in [final_entries.len() as u32, 0u32, 0u32, 0u32] {
        entr_bytes.extend_from_slice(&v.to_le_bytes());
    }
    entr_bytes.extend_from_slice(&entr_recs);
    let strp_bytes = strp.into_bytes();
    let (trie_bytes, post_bytes, node_count, edge_count, post_count) =
        build_trie_and_postings(&postings_by_key);

    // 10. Pack BIGR
    let mut bigr_map: BTreeMap<u32, Vec<(u32, i16)>> = BTreeMap::new();
    const KATA_PARTICLE_NOISE: &[&str] =
        &["ノ", "ハ", "ガ", "ヲ", "ニ", "ト", "デ", "ヘ", "モ", "ヤ"];
    if !corpus.bi_surf.is_empty() {
        let mut prev_tot: HashMap<u32, i64> = HashMap::new();
        let mut filtered_bi: Vec<(i64, u32, u32)> = Vec::new();
        for ((w1, w2), &cnt) in &corpus.bi_surf {
            if cnt < 10 {
                continue;
            }
            if KATA_PARTICLE_NOISE.contains(&w1.as_str())
                || KATA_PARTICLE_NOISE.contains(&w2.as_str())
            {
                continue;
            }
            if let (Some(&id1), Some(&id2)) = (surf_to_best_eid.get(w1), surf_to_best_eid.get(w2)) {
                *prev_tot.entry(id1).or_insert(0) += cnt;
                filtered_bi.push((cnt, id1, id2));
            }
        }
        filtered_bi.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        for (cnt, id1, id2) in filtered_bi.into_iter().take(opts.max_bigrams) {
            let prob = cnt as f64 / (prev_tot[&id1] as f64 + 10.0);
            let raw_bonus = ((prob.max(1e-9).ln() + 7.0) * 115.0)
                .clamp(0.0, 950.0)
                .round_ties_even() as i32;
            let bonus = -raw_bonus;
            if bonus < 0 {
                bigr_map
                    .entry(id1)
                    .or_default()
                    .push((id2, bonus.clamp(-32768, 32767) as i16));
            }
        }
    }

    let mut bigr_index = Vec::with_capacity(bigr_map.len() * 12);
    let mut bigr_targets = Vec::new();
    let mut total_bigrams = 0u32;
    let bigr_prev_count = bigr_map.len() as u32;
    for (pid, mut tlist) in bigr_map {
        tlist.sort_by_key(|x| x.0);
        bigr_index.extend_from_slice(&pid.to_le_bytes());
        bigr_index.extend_from_slice(&total_bigrams.to_le_bytes());
        bigr_index.extend_from_slice(&(tlist.len() as u16).to_le_bytes());
        bigr_index.extend_from_slice(&0u16.to_le_bytes());
        for (nid, delta) in &tlist {
            bigr_targets.extend_from_slice(&nid.to_le_bytes());
            bigr_targets.extend_from_slice(&delta.to_le_bytes());
            bigr_targets.extend_from_slice(&0u16.to_le_bytes());
        }
        total_bigrams += tlist.len() as u32;
    }
    let mut bigr_bytes = Vec::with_capacity(16 + bigr_index.len() + bigr_targets.len());
    for v in [bigr_prev_count, total_bigrams, 0u32, 0u32] {
        bigr_bytes.extend_from_slice(&v.to_le_bytes());
    }
    bigr_bytes.extend_from_slice(&bigr_index);
    bigr_bytes.extend_from_slice(&bigr_targets);

    // 11. Pack BNDS, SUFX, RCOR, ROMA, SKNJ, SYMB, USRP
    let mut bnds_bytes = Vec::with_capacity(16 + pos_count * 8 + seg_bits.len());
    for v in [
        pos_count as u32,
        seg_rc as u32,
        seg_lc as u32,
        seg_bits.len() as u32,
    ] {
        bnds_bytes.extend_from_slice(&v.to_le_bytes());
    }
    for &x in &prefix_pen {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    for &x in &suffix_pen {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    for &x in &seg_rid_map {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    for &x in &seg_lid_map {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    bnds_bytes.extend_from_slice(&seg_bits);

    let sufx_bytes = build_sufx_section(&opts.mozc_data)?;
    let rcor_bytes = build_rcor_section(&opts.mozc_data)?;
    let roma_bytes = build_roma_section(&opts.mozc_data)?;
    let sknj_bytes = build_sknj_section(&opts.mozc_data)?;
    let symb_bytes = build_symb_section(&opts.mozc_data, &cldr_emoji)?;

    let mut usrp_bytes = Vec::with_capacity(16 + user_pos_entries.len() * 8);
    for v in [user_pos_entries.len() as u32, 0u32, 0u32, 0u32] {
        usrp_bytes.extend_from_slice(&v.to_le_bytes());
    }
    for (pt, lid, rid, cost) in &user_pos_entries {
        usrp_bytes.extend_from_slice(&pt.to_le_bytes());
        usrp_bytes.extend_from_slice(&lid.to_le_bytes());
        usrp_bytes.extend_from_slice(&rid.to_le_bytes());
        usrp_bytes.extend_from_slice(&cost.to_le_bytes());
    }

    let first_u32 = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let sufx_cnt = first_u32(&sufx_bytes);
    let rcor_cnt = first_u32(&rcor_bytes);
    let roma_cnt = first_u32(&roma_bytes);
    let sknj_cnt = first_u32(&sknj_bytes);
    let symb_cnt = first_u32(&symb_bytes);
    let strp_len = strp_bytes.len() as u32;

    let sections: Vec<(&str, Vec<u8>, u32)> = vec![
        ("TRIE", trie_bytes, node_count as u32),
        ("POST", post_bytes, post_count as u32),
        ("ENTR", entr_bytes, final_entries.len() as u32),
        ("STRP", strp_bytes, strp_len),
        ("CONN", conn_bytes, pos_count as u32),
        ("BIGR", bigr_bytes, total_bigrams),
        ("BNDS", bnds_bytes, pos_count as u32),
        ("SUFX", sufx_bytes, sufx_cnt),
        ("RCOR", rcor_bytes, rcor_cnt),
        ("ROMA", roma_bytes, roma_cnt),
        ("SKNJ", sknj_bytes, sknj_cnt),
        ("SYMB", symb_bytes, symb_cnt),
        ("USRP", usrp_bytes, user_pos_entries.len() as u32),
    ];

    let blob = pack_ja_dict(&sections);
    let out_path = opts.out_dir.join("ja.dict");
    let tmp_path = opts.out_dir.join("ja.dict.tmp");
    fs::write(&tmp_path, &blob).map_err(|e| format!("write({}): {e}", tmp_path.display()))?;
    fs::rename(&tmp_path, &out_path).map_err(|e| format!("rename({}): {e}", out_path.display()))?;

    let digest = sha256_bytes(&blob);
    let stats = JaBuildStats {
        file_bytes: blob.len(),
        sha256: digest.clone(),
        entries: final_entries.len(),
        entries_eq_reading: eq_read_cnt,
        entries_eq_katakana: eq_kata_cnt,
        unique_readings: postings_by_key.len(),
        trie_nodes: node_count,
        trie_edges: edge_count,
        postings: post_count,
        pos_count,
        bigrams: total_bigrams as usize,
        sudachi_added: sudachi_added_count,
        jmdict_added,
    };
    write_manifests(
        &opts.out_dir,
        &opts.mozc_data,
        &fetched["sudachi_legal"],
        opts.corpus_counts.as_deref(),
        &stats,
    )?;

    let mb = blob.len() as f64 / (1024.0 * 1024.0);
    println!(
        "Built {} ({mb:.2} MB, sha256={}...)",
        out_path.display(),
        &digest[..16]
    );
    for (tag, data, _) in &sections {
        println!("  {tag}: {:.1} KB", data.len() as f64 / 1024.0);
    }
    Ok(())
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    let mut out_dir = repo_root().join("build/ja-dict");
    let mut cache_dir = default_cache_dir();
    let mut mozc_data: Option<PathBuf> = None;
    let mut corpus_counts: Option<PathBuf> = None;
    let mut max_entries = 560_000usize;
    let mut max_sudachi = 120_000usize;
    let mut max_bigrams = 150_000usize;
    let mut offline = false;
    let mut dump_corpus_counts: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out_dir = expand_tilde(args.get(i).ok_or("--out requires a path")?);
            }
            "--cache" => {
                i += 1;
                cache_dir = expand_tilde(args.get(i).ok_or("--cache requires a path")?);
            }
            "--mozc-data" => {
                i += 1;
                mozc_data = Some(expand_tilde(
                    args.get(i).ok_or("--mozc-data requires a path")?,
                ));
            }
            "--corpus-counts" => {
                i += 1;
                corpus_counts = Some(expand_tilde(
                    args.get(i).ok_or("--corpus-counts requires a path")?,
                ));
            }
            "--max-entries" => {
                i += 1;
                max_entries = args
                    .get(i)
                    .ok_or("--max-entries requires an int")?
                    .parse()
                    .map_err(|e| format!("invalid --max-entries: {e}"))?;
            }
            "--max-sudachi" => {
                i += 1;
                max_sudachi = args
                    .get(i)
                    .ok_or("--max-sudachi requires an int")?
                    .parse()
                    .map_err(|e| format!("invalid --max-sudachi: {e}"))?;
            }
            "--max-bigrams" => {
                i += 1;
                max_bigrams = args
                    .get(i)
                    .ok_or("--max-bigrams requires an int")?
                    .parse()
                    .map_err(|e| format!("invalid --max-bigrams: {e}"))?;
            }
            "--offline" => offline = true,
            "--dump-corpus-counts" => {
                i += 1;
                dump_corpus_counts = Some(expand_tilde(
                    args.get(i).ok_or("--dump-corpus-counts requires a path")?,
                ));
            }
            other => {
                return Err(format!(
                    "unknown argument for japanese: {other}\nusage: sebtype-data japanese [--out DIR] [--cache DIR] --mozc-data DIR [--corpus-counts FILE] [--max-entries N] [--max-sudachi N] [--max-bigrams N] [--offline]"
                ));
            }
        }
        i += 1;
    }

    if let Some(cc_path) = dump_corpus_counts {
        let cc = load_corpus_counts(Some(&cc_path))?;
        let uni_pair: BTreeMap<String, i64> = cc
            .uni_pair
            .into_iter()
            .map(|((r, s), c)| (format!("{r}\t{s}"), c))
            .collect();
        let uni_surf: BTreeMap<String, i64> = cc.uni_surf.into_iter().collect();
        let bi_surf: BTreeMap<String, i64> = cc
            .bi_surf
            .into_iter()
            .map(|((w1, w2), c)| (format!("{w1}\t{w2}"), c))
            .collect();
        let obj = serde_json::json!({
            "uni_pair": uni_pair,
            "uni_surf": uni_surf,
            "bi_surf": bi_surf,
        });
        println!("{}", serde_json::to_string(&obj).unwrap());
        return Ok(());
    }

    let Some(mozc_dir) = mozc_data else {
        return Err(
            "error: --mozc-data <path/to/google-mozc/src/data> is required when rebuilding ja.dict (upstream google/mozc 3.35.6354, commit 0136c35782536cb43d710575c311cd4185982738)"
                .to_string(),
        );
    };

    build_japanese(&JaBuildOptions {
        out_dir,
        cache_dir,
        mozc_data: mozc_dir,
        corpus_counts,
        max_entries,
        max_sudachi,
        max_bigrams,
        offline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_fullwidth_ascii_preserves_japanese_punctuation() {
        assert_eq!(normalize_fullwidth_ascii("生成ＡＩ"), "生成AI");
        assert_eq!(normalize_fullwidth_ascii("Ｗｅｂ３．０"), "Web3．0");
        assert_eq!(normalize_fullwidth_ascii("すごい！"), "すごい！");
        assert_eq!(normalize_fullwidth_ascii("（例）"), "（例）");
    }

    #[test]
    fn sudachi_display_surface_uses_ascii_cased_variant() {
        let mut row = vec![String::new(); 13];
        row[0] = "生成ai".into();
        row[4] = "生成AI".into();
        row[12] = "生成AI".into();
        assert_eq!(sudachi_display_surface(&row), "生成AI");

        // When row[4] differs beyond ASCII case, fall back to row[0] unless row[12] matches.
        row[4] = "生成エーアイ".into();
        row[12] = "生成AI".into();
        assert_eq!(sudachi_display_surface(&row), "生成AI");

        row[12] = "生成エーアイ".into();
        assert_eq!(sudachi_display_surface(&row), "生成ai");
    }
}
