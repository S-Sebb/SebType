//! Builds SebType's openly licensed Wubi 86 binary lexicon (`wb86.dict`, SBWB v1) — zero GPL,
//! zero CC BY-SA (strictly LGPL-2.1+/LGPL-3.0+ + MIT + Apache-2.0 sources).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::util::{
    align8, crc32, default_home_cache, expand_tilde, extract_zst_tar_member, fetch_source,
    load_opencc_table, pack_conv_section, repo_root, sha256_bytes, sha256_file, split_lines,
    SourceSpec,
};

const LIBIME_TABLE_VER: &str = "20240108";
const OPENCC_VERSION: &str = "1.1.9";

/// Maximum number of newly discovered (`jieba` / `THUOCL`) phrases added per 4-key Wubi code
/// (curated `modern_phrases.tsv` and `reading_overrides.tsv` entries are never dropped by this cap).
const MAX_ADDED_PER_4KEY: usize = 10;

pub const FLAG_SINGLE_CHAR: u8 = 1 << 0;
pub const FLAG_PHRASE: u8 = 1 << 1;
pub const FLAG_SYMBOL: u8 = 1 << 2;

/// Valid Simplified Chinese (GB2312) characters that OpenCC `TSCharacters.txt` maps to another
/// Simplified character and must not be treated as Traditional-only.
const TRAD_ONLY_SIMP_EXEMPT: &[char] = &[
    '乾', '吒', '夥', '徵', '捱', '摺', '於', '榘', '甯', '菸', '薹', '醣', '麴',
];

/// Per-file `(source_key, min_freq, domain_weight)` configuration for THUOCL so high-volume domain
/// lists (e.g. `THUOCL_law.txt` max 13.2M) cannot skew general frequency ranking and noisy tails
/// (e.g. `THUOCL_animal.txt` zero-count species) are filtered cleanly.
const THUOCL_SPECS: &[(&str, i64, f64)] = &[
    ("thuocl_THUOCL_chengyu.txt", 1, 1.00),
    ("thuocl_THUOCL_IT.txt", 10, 1.00),
    ("thuocl_THUOCL_food.txt", 10, 1.00),
    ("thuocl_THUOCL_caijing.txt", 10, 0.95),
    ("thuocl_THUOCL_car.txt", 10, 0.95),
    ("thuocl_THUOCL_law.txt", 10, 0.80),
    ("thuocl_THUOCL_medical.txt", 25, 0.82),
    ("thuocl_THUOCL_diming.txt", 20, 0.85),
    ("thuocl_THUOCL_lishimingren.txt", 25, 0.80),
    ("thuocl_THUOCL_animal.txt", 50, 0.80),
];

pub const SOURCES: &[SourceSpec] = &[
    SourceSpec {
        key: "libime_table",
        url: "https://download.fcitx-im.org/data/table-20240108.tar.zst",
        sha256: "3e9d87b04a393f131723472c8eaa860dd23c378a3d4f6a9005513b2a95b3614b",
        filename: "wubi/table-20240108.tar.zst",
        license: "LGPL-2.1-or-later",
        desc: "fcitx/libime table-20240108.tar.zst (wbx.txt)",
    },
    SourceSpec {
        key: "jieba",
        url: "https://raw.githubusercontent.com/fxsjy/jieba/67fa2e36e72f69d9134b8a1037b83fbb070b9775/jieba/dict.txt",
        sha256: "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8",
        filename: "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8-dict.txt",
        license: "MIT",
        desc: "jieba dict.txt (commit 67fa2e36e72f)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_chengyu.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_chengyu.txt",
        sha256: "c339d5d6e37d4f8ecdcb82f2a02b7fdfc66796f0a5215155f2aff8a77e89a7eb",
        filename: "thuocl/THUOCL_chengyu.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_chengyu.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_IT.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_IT.txt",
        sha256: "e8cd42c9f5559735fa3bfb91515cbe051f991efd4a803038a1d5c0da85af3526",
        filename: "thuocl/THUOCL_IT.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_IT.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_caijing.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_caijing.txt",
        sha256: "68e63d2009e59c6f388eeaa789d19b6a681657de3e8e56cc3479b21cd8548542",
        filename: "thuocl/THUOCL_caijing.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_caijing.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_diming.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_diming.txt",
        sha256: "ca5574399da5750a2c36dc373f36e31a66ed1f8a4b21646df6ca44ec0b888d89",
        filename: "thuocl/THUOCL_diming.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_diming.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_food.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_food.txt",
        sha256: "084caa96ad4f976720003e9420097ba7cb5ddbb17f9f8c8f76bc4b8e0cc777fd",
        filename: "thuocl/THUOCL_food.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_food.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_medical.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_medical.txt",
        sha256: "a01f39f1677af0b6a620bbc68bf293e8e436f06248b74adb625cd61d9ad7bbcd",
        filename: "thuocl/THUOCL_medical.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_medical.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_law.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_law.txt",
        sha256: "8ef1a5f41052ac95dedde88b167c5031a43b3e0211bf128b6125736cc76ef7b2",
        filename: "thuocl/THUOCL_law.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_law.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_car.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_car.txt",
        sha256: "58ffd756b89e8574852bc72c254276a1d7fa8821342eb3cbf3be73ca33ab921c",
        filename: "thuocl/THUOCL_car.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_car.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_animal.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_animal.txt",
        sha256: "bcdc95a32fe713d4bc32957ae26174e3b464908e318e821c9abb295e90249145",
        filename: "thuocl/THUOCL_animal.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_animal.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "thuocl_THUOCL_lishimingren.txt",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/data/THUOCL_lishimingren.txt",
        sha256: "d0e5094016e6db8c55d363dc022f48f7b1753cf6d07e216f63cf522ce8e53605",
        filename: "thuocl/THUOCL_lishimingren.txt",
        license: "MIT",
        desc: "THUOCL THUOCL_lishimingren.txt (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "opencc_st_phrases",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/STPhrases.txt",
        sha256: "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b",
        filename: "17fece21a28f3db2dc32397abd73d21ae73261c3f295fa6a3fe64b5e8d8b554b-STPhrases.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 STPhrases.txt",
    },
    SourceSpec {
        key: "opencc_st_chars",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/STCharacters.txt",
        sha256: "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41",
        filename: "ed1d268e0ad028511dcf5b0089faed0a980ad332449ec11d481ceefde6879f41-STCharacters.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 STCharacters.txt",
    },
    SourceSpec {
        key: "opencc_ts_phrases",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/TSPhrases.txt",
        sha256: "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2",
        filename: "504169029c43f7f234b8e2ae470720af3657675c5574ff8aa0feb257e1dc5ce2-TSPhrases.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 TSPhrases.txt",
    },
    SourceSpec {
        key: "opencc_ts_chars",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/TSCharacters.txt",
        sha256: "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a",
        filename: "6b5a0a799bea2bb22c001f635eaa3fc2904310f0c08addbff275477a80ecf09a-TSCharacters.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 TSCharacters.txt",
    },
    SourceSpec {
        key: "jieba_license",
        url: "https://raw.githubusercontent.com/fxsjy/jieba/67fa2e36e72f69d9134b8a1037b83fbb070b9775/LICENSE",
        sha256: "18ba0984839f85853b29fadaf992f7dba8fd0ca0fbeae34de2b8735222dc7a37",
        filename: "wubi/jieba-LICENSE.txt",
        license: "MIT",
        desc: "jieba verbatim LICENSE (commit 67fa2e36e72f)",
    },
    SourceSpec {
        key: "thuocl_license",
        url: "https://raw.githubusercontent.com/thunlp/THUOCL/a30ce79d895d01ab5132a5c74c29703ff7efb4cc/LICENSE",
        sha256: "db4b8cca414db4cf487b933d07a0514f77caf44f9f3d392f2bc9d7ba0d511c58",
        filename: "wubi/thuocl-LICENSE.txt",
        license: "MIT",
        desc: "THUOCL verbatim LICENSE (commit a30ce79d895d)",
    },
    SourceSpec {
        key: "lgpl_3_0",
        url: "https://www.gnu.org/licenses/lgpl-3.0.txt",
        sha256: "e3a994d82e644b03a792a930f574002658412f62407f5fee083f2555c5f23118",
        filename: "wubi/lgpl-3.0.txt",
        license: "LGPL-3.0",
        desc: "GNU Lesser General Public License v3.0 text (FSF)",
    },
    SourceSpec {
        key: "gpl_3_0",
        url: "https://www.gnu.org/licenses/gpl-3.0.txt",
        sha256: "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986",
        filename: "wubi/gpl-3.0.txt",
        license: "GPL-3.0",
        desc: "GNU General Public License v3.0 text (required companion to LGPL-3.0)",
    },
    SourceSpec {
        key: "lgpl_2_1",
        url: "https://www.gnu.org/licenses/old-licenses/lgpl-2.1.txt",
        sha256: "20e50fe7aae3e56378ebf0417d9de904f55a0e61e4df315333e632a4d3555d95",
        filename: "wubi/lgpl-2.1.txt",
        license: "LGPL-2.1",
        desc: "GNU Lesser General Public License v2.1 text (FSF, for fcitx/libime wbx.txt)",
    },
];

pub fn is_han(ch: char) -> bool {
    let cp = ch as u32;
    (0x3400..=0x4DBF).contains(&cp)
        || (0x4E00..=0x9FFF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0x20000..=0x3134F).contains(&cp)
}

pub fn all_han(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_han)
}

pub fn pack_wubi_code(code: &str) -> Result<u32, String> {
    let bytes = code.as_bytes();
    if !(1..=4).contains(&bytes.len()) {
        return Err(format!("invalid Wubi code length: {code:?}"));
    }
    let mut key = 0u32;
    for (i, &b) in bytes.iter().enumerate() {
        if !(b'a'..=b'y').contains(&b) {
            return Err(format!("invalid Wubi code char: {code:?}"));
        }
        key |= ((b - b'a' + 1) as u32) << ((3 - i) * 5);
    }
    Ok(key)
}

pub fn parse_wbx(text: &str) -> Result<Vec<(String, String, u32)>, String> {
    let lines: Vec<&str> = text.lines().collect();
    let data_start = lines
        .iter()
        .position(|l| l.trim() == "[数据]")
        .map(|i| i + 1)
        .ok_or_else(|| "Missing [数据] header in wbx.txt".to_string())?;

    let mut entries: Vec<(String, String, u32)> = Vec::new();
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    let mut rank_per_code: HashMap<String, u32> = HashMap::new();

    for &line in &lines[data_start..] {
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        let Some(sp) = line.find(' ') else {
            continue;
        };
        if sp == 0 {
            continue;
        }
        let code = line[..sp].trim();
        let word = &line[sp + 1..];
        if word.trim().is_empty() {
            continue;
        }
        if !(1..=4).contains(&code.len()) || !code.bytes().all(|b| (b'a'..=b'y').contains(&b)) {
            continue;
        }
        if word.len() > 255 {
            continue;
        }
        let pair = (code.to_string(), word.to_string());
        if !seen_pairs.insert(pair.clone()) {
            continue;
        }
        let rank_entry = rank_per_code.entry(code.to_string()).or_insert(0);
        let rank = *rank_entry;
        *rank_entry += 1;
        entries.push((pair.0, pair.1, rank));
    }

    Ok(entries)
}

pub fn load_jieba(path: &Path) -> Result<HashMap<String, i64>, String> {
    let (freqs, _) = load_jieba_with_pos(path)?;
    Ok(freqs)
}

/// Loaded `jieba` `(word -> freq, word -> pos)` tables.
pub type JiebaLexicon = (HashMap<String, i64>, HashMap<String, String>);

pub fn load_jieba_with_pos(path: &Path) -> Result<JiebaLexicon, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut freqs: HashMap<String, i64> = HashMap::new();
    let mut pos_map: HashMap<String, String> = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(w), Some(cnt_s)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(cnt) = cnt_s.parse::<i64>() else {
            continue;
        };
        if cnt > 0 {
            let pos = parts.next().unwrap_or("");
            let cur = freqs.entry(w.to_string()).or_insert(0);
            if cnt > *cur {
                *cur = cnt;
                if !pos.is_empty() {
                    pos_map.insert(w.to_string(), pos.to_string());
                }
            }
        }
    }
    Ok((freqs, pos_map))
}

/// Identifies strictly Traditional-only Han characters from OpenCC `STCharacters`/`TSCharacters`
/// (excluding valid Simplified characters that happen to appear as `TSCharacters` keys).
pub fn strict_trad_only_chars(s2t_chars: &[(u32, u32)], t2s_chars: &[(u32, u32)]) -> HashSet<char> {
    let st_keys: HashSet<u32> = s2t_chars.iter().map(|&(k, _)| k).collect();
    let exempt: HashSet<char> = TRAD_ONLY_SIMP_EXEMPT.iter().copied().collect();
    let mut out = HashSet::new();
    for &(tk, _) in t2s_chars {
        if !st_keys.contains(&tk) {
            if let Some(ch) = char::from_u32(tk) {
                if !exempt.contains(&ch) {
                    out.insert(ch);
                }
            }
        }
    }
    out
}

fn contains_trad_only(word: &str, trad_only: &HashSet<char>) -> bool {
    !trad_only.is_empty() && word.chars().any(|c| trad_only.contains(&c))
}

/// Loads all THUOCL files with UTF-8 BOM stripping and per-file log-frequency normalization
/// scaled by domain weight, returning a `word -> normalized_score` map in `(0.0, 1.0]`.
pub fn load_thuocl_normalized(
    files: &[(&str, &Path, i64, f64)],
    trad_only: &HashSet<char>,
) -> Result<HashMap<String, f64>, String> {
    let mut out: HashMap<String, f64> = HashMap::new();
    for &(key, path, min_freq, domain_weight) in files {
        let is_chengyu = key.contains("chengyu");
        let bytes = fs::read(path).map_err(|e| format!("read({}): {e}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);

        let mut rows: Vec<(String, i64)> = Vec::new();
        let mut max_log = 0.0f64;
        for raw in split_lines(text) {
            let mut parts = raw.split_whitespace();
            let Some(raw_word) = parts.next() else {
                continue;
            };
            let w = raw_word.trim_start_matches('\u{feff}');
            let char_len = w.chars().count();
            if !all_han(w) || !(2..=8).contains(&char_len) || contains_trad_only(w, trad_only) {
                continue;
            }
            let freq = match parts.next() {
                Some(s) => s.parse::<i64>().unwrap_or(100),
                None => 100,
            };
            if freq < min_freq {
                continue;
            }
            if char_len > 4 && !is_chengyu && freq < 50 {
                continue;
            }
            let lf = (freq as f64).ln_1p();
            if lf > max_log {
                max_log = lf;
            }
            rows.push((w.to_string(), freq));
        }
        if max_log <= 0.0 {
            continue;
        }
        for (w, freq) in rows {
            let norm = domain_weight * ((freq as f64).ln_1p() / max_log);
            let cur = out.entry(w).or_insert(0.0);
            if norm > *cur {
                *cur = norm;
            }
        }
    }
    Ok(out)
}

/// Loads multi-character Simplified Han phrases from `data/chinese/reading_overrides.tsv`.
pub fn load_reading_overrides_phrases(
    path: &Path,
    trad_only: &HashSet<char>,
) -> Result<HashSet<String>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut out = HashSet::new();
    for raw in split_lines(&text) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(word) = line.split('\t').next() else {
            continue;
        };
        let w = word.trim();
        let char_len = w.chars().count();
        if all_han(w) && (2..=8).contains(&char_len) && !contains_trad_only(w, trad_only) {
            out.insert(w.to_string());
        }
    }
    Ok(out)
}

/// Loads curated modern Chinese phrases (`phrase<TAB>tier`, tier `1..=3`) from
/// `data/wubi/modern_phrases.tsv`.
pub fn load_modern_phrases(
    path: &Path,
    trad_only: &HashSet<char>,
) -> Result<HashMap<String, u8>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut out: HashMap<String, u8> = HashMap::new();
    for (idx, raw) in split_lines(&text).into_iter().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let (Some(w), Some(tier_s)) = (cols.next(), cols.next()) else {
            return Err(format!(
                "{}:{}: expected phrase<TAB>tier",
                path.display(),
                idx + 1
            ));
        };
        let w = w.trim();
        let tier: u8 = tier_s
            .trim()
            .parse()
            .map_err(|_| format!("{}:{}: invalid tier {tier_s:?}", path.display(), idx + 1))?;
        if !(1..=3).contains(&tier) {
            return Err(format!(
                "{}:{}: tier must be 1..=3, got {tier}",
                path.display(),
                idx + 1
            ));
        }
        let char_len = w.chars().count();
        if all_han(w) && (2..=8).contains(&char_len) && !contains_trad_only(w, trad_only) {
            out.entry(w.to_string())
                .and_modify(|cur| {
                    if tier < *cur {
                        *cur = tier;
                    }
                })
                .or_insert(tier);
        }
    }
    Ok(out)
}

/// Builds the canonical single-character full-code map from `wbx.txt`, matching `REVX`'s
/// `full_code` selection (longest code, tie-broken by lowest `wbx.txt` rank then packed key).
pub fn build_char_full_codes(entries: &[(String, String, u32)]) -> HashMap<char, String> {
    // char -> (-code_len, rank, packed_key, code)
    let mut best: HashMap<char, (i32, u32, u32, String)> = HashMap::new();
    for (code, word, rank) in entries {
        let mut chars = word.chars();
        let (Some(ch), None) = (chars.next(), chars.next()) else {
            continue;
        };
        if !is_han(ch) {
            continue;
        }
        let Ok(key) = pack_wubi_code(code) else {
            continue;
        };
        let cand = (-(code.len() as i32), *rank, key);
        match best.get(&ch) {
            Some(cur) if (cur.0, cur.1, cur.2) <= cand => {}
            _ => {
                best.insert(ch, (cand.0, cand.1, cand.2, code.clone()));
            }
        }
    }
    best.into_iter()
        .map(|(ch, (_, _, _, code))| (ch, code))
        .collect()
}

/// Standard Wubi 86 deterministic multi-character phrase encoder (matching
/// `WubiDict::encode_phrase` in `crates/sebtype-wubi/src/dict.rs`):
/// - 2 chars: `k0[..2] + k1[..2]` (requires `k0.len() >= 2 && k1.len() >= 2`)
/// - 3 chars: `k0[..1] + k1[..1] + k2[..2]` (requires `k2.len() >= 2`)
/// - 4+ chars: `k0[..1] + k1[..1] + k2[..1] + klast[..1]`
pub fn encode_phrase_wubi86(word: &str, char_full_codes: &HashMap<char, String>) -> Option<String> {
    let cps: Vec<char> = word.chars().collect();
    match cps.as_slice() {
        [c0, c1] => {
            let k0 = char_full_codes.get(c0)?;
            let k1 = char_full_codes.get(c1)?;
            if k0.len() < 2 || k1.len() < 2 {
                return None;
            }
            Some(format!("{}{}", &k0[..2], &k1[..2]))
        }
        [c0, c1, c2] => {
            let k0 = char_full_codes.get(c0)?;
            let k1 = char_full_codes.get(c1)?;
            let k2 = char_full_codes.get(c2)?;
            if k0.is_empty() || k1.is_empty() || k2.len() < 2 {
                return None;
            }
            Some(format!("{}{}{}", &k0[..1], &k1[..1], &k2[..2]))
        }
        [c0, c1, c2, .., c_last] => {
            let k0 = char_full_codes.get(c0)?;
            let k1 = char_full_codes.get(c1)?;
            let k2 = char_full_codes.get(c2)?;
            let kl = char_full_codes.get(c_last)?;
            if k0.is_empty() || k1.is_empty() || k2.is_empty() || kl.is_empty() {
                return None;
            }
            Some(format!("{}{}{}{}", &k0[..1], &k1[..1], &k2[..1], &kl[..1]))
        }
        _ => None,
    }
}

/// Optional modern phrase expansion & frequency-ranking inputs for [`expand_and_pack_wb86_dict`].
pub struct ExpansionInputs<'a> {
    pub jieba_freq: &'a HashMap<String, i64>,
    pub jieba_pos: &'a HashMap<String, String>,
    pub thuocl_norm: &'a HashMap<String, f64>,
    pub reading_overrides: &'a HashSet<String>,
    pub modern_tiers: &'a HashMap<String, u8>,
    pub trad_only: &'a HashSet<char>,
}

fn combined_word_score(word: &str, max_log_j: f64, inputs: &ExpansionInputs<'_>) -> f64 {
    let jf = inputs.jieba_freq.get(word).copied().unwrap_or(0);
    let j_norm = if jf > 0 {
        (jf as f64).ln_1p() / max_log_j
    } else {
        0.0
    };
    let t_norm = inputs.thuocl_norm.get(word).copied().unwrap_or(0.0);
    let m_norm = match inputs.modern_tiers.get(word).copied() {
        Some(1) => 0.78,
        Some(2) => 0.56,
        Some(3) => 0.46,
        _ => 0.0,
    };
    let ro_norm = if inputs.reading_overrides.contains(word) {
        0.54
    } else {
        0.0
    };
    let base = j_norm.max(t_norm * 0.68).max(m_norm).max(ro_norm);
    let multi_bonus = if j_norm > 0.0 && t_norm > 0.0 {
        0.04
    } else {
        0.0
    };
    (base + multi_bonus).min(1.0)
}

fn jieba_phrase_eligible(word: &str, cnt: i64, pos: &str, trad_only: &HashSet<char>) -> bool {
    let char_len = word.chars().count();
    if !all_han(word) || !(2..=8).contains(&char_len) || contains_trad_only(word, trad_only) {
        return false;
    }
    if word.len() > 255 {
        return false;
    }
    if char_len > 4 && cnt < 10 {
        return false;
    }
    if matches!(pos, "nr" | "nrt") && cnt < 20 {
        return false;
    }
    if pos == "m" && cnt < 20 {
        return false;
    }
    if pos == "ns" && cnt < 4 {
        return false;
    }
    cnt >= 2
}

#[derive(Clone, Debug)]
struct CandidateEntry {
    code: String,
    word: String,
    wbx_rank: u32,
    from_wbx: bool,
    curated: bool,
    combined: f64,
}

/// Expands `wbx.txt` base entries with deterministically encoded MIT/Apache-2.0 phrases,
/// protects 1–3 key short-code priority order, and ranks 4-key collisions by modern frequency.
/// Returns `(code, word, new_rank, combined_score)` tuples.
pub fn expand_and_rank_entries(
    base_entries: &[(String, String, u32)],
    inputs: &ExpansionInputs<'_>,
) -> Vec<(String, String, u32, f64)> {
    let max_log_j = inputs
        .jieba_freq
        .values()
        .map(|&v| (v as f64).ln_1p())
        .fold(0.0f64, f64::max)
        .max(1.0);

    let char_full_codes = build_char_full_codes(base_entries);

    let mut base_pairs: HashSet<(String, String)> = HashSet::with_capacity(base_entries.len());
    let mut by_code: BTreeMap<String, Vec<CandidateEntry>> = BTreeMap::new();

    for (code, word, rank) in base_entries {
        base_pairs.insert((code.clone(), word.clone()));
        let combined = combined_word_score(word, max_log_j, inputs);
        let curated =
            inputs.modern_tiers.contains_key(word) || inputs.reading_overrides.contains(word);
        by_code
            .entry(code.clone())
            .or_default()
            .push(CandidateEntry {
                code: code.clone(),
                word: word.clone(),
                wbx_rank: *rank,
                from_wbx: true,
                curated,
                combined,
            });
    }

    // Collect candidate new phrases across all MIT / Apache-2.0 sources (deduped by word).
    let mut new_words: HashMap<String, bool> = HashMap::new(); // word -> curated
    for w in inputs.modern_tiers.keys() {
        new_words.insert(w.clone(), true);
    }
    for w in inputs.reading_overrides {
        new_words.entry(w.clone()).or_insert(true);
    }
    for w in inputs.thuocl_norm.keys() {
        new_words.entry(w.clone()).or_insert(false);
    }
    for (w, &cnt) in inputs.jieba_freq {
        let pos = inputs.jieba_pos.get(w).map(String::as_str).unwrap_or("");
        if jieba_phrase_eligible(w, cnt, pos, inputs.trad_only) {
            new_words.entry(w.clone()).or_insert(false);
        }
    }

    let mut added_by_code: HashMap<String, Vec<CandidateEntry>> = HashMap::new();
    for (word, curated) in new_words {
        if word.len() > 255 {
            continue;
        }
        let Some(code) = encode_phrase_wubi86(&word, &char_full_codes) else {
            continue;
        };
        if base_pairs.contains(&(code.clone(), word.clone())) {
            continue;
        }
        let combined = combined_word_score(&word, max_log_j, inputs);
        added_by_code
            .entry(code.clone())
            .or_default()
            .push(CandidateEntry {
                code,
                word,
                wbx_rank: u32::MAX,
                from_wbx: false,
                curated,
                combined,
            });
    }

    // Apply per-4-key-code cap to non-curated additions while preserving all curated phrases.
    for (code, mut additions) in added_by_code {
        additions.sort_by(|a, b| {
            let sa = (a.combined * 1_000_000.0).round() as i64;
            let sb = (b.combined * 1_000_000.0).round() as i64;
            b.curated
                .cmp(&a.curated)
                .then_with(|| sb.cmp(&sa))
                .then_with(|| a.word.chars().count().cmp(&b.word.chars().count()))
                .then_with(|| a.word.cmp(&b.word))
        });
        let mut non_curated_kept = 0usize;
        let bucket = by_code.entry(code).or_default();
        for cand in additions {
            if cand.curated {
                bucket.push(cand);
            } else if non_curated_kept < MAX_ADDED_PER_4KEY {
                bucket.push(cand);
                non_curated_kept += 1;
            }
        }
    }

    let mut out = Vec::with_capacity(base_entries.len() * 3);
    for (code, mut bucket) in by_code {
        if code.len() <= 2 {
            // Strictly preserve 1-key (一级简码) and 2-key (二级简码) wbx.txt order.
            bucket.sort_by_key(|c| c.wbx_rank);
        } else if code.len() == 3 {
            // Preserve 3-key wbx.txt order, only fixing inverted Traditional-only rank-0 entries
            // when a Simplified single character with higher jieba frequency sits behind it.
            bucket.sort_by_key(|c| c.wbx_rank);
            if bucket.len() > 1 {
                let first_is_trad_single = bucket[0].word.chars().count() == 1
                    && contains_trad_only(&bucket[0].word, inputs.trad_only);
                if first_is_trad_single {
                    let first_jf = inputs.jieba_freq.get(&bucket[0].word).copied().unwrap_or(0);
                    let has_better_simp = bucket[1..].iter().any(|c| {
                        c.word.chars().count() == 1
                            && all_han(&c.word)
                            && !contains_trad_only(&c.word, inputs.trad_only)
                            && inputs.jieba_freq.get(&c.word).copied().unwrap_or(0) > first_jf
                    });
                    if has_better_simp {
                        bucket.sort_by_key(|c| {
                            let is_trad = c.word.chars().count() == 1
                                && contains_trad_only(&c.word, inputs.trad_only);
                            (is_trad, c.wbx_rank)
                        });
                    }
                }
            }
        } else {
            // 4-key exact codes: modern frequency-aware collision ranking.
            bucket.sort_by(|a, b| {
                let rank_key = |c: &CandidateEntry| -> i64 {
                    let char_len = c.word.chars().count();
                    let is_han_word = all_han(&c.word);
                    let is_single = char_len == 1 && is_han_word;
                    let is_phrase = char_len > 1 && is_han_word;
                    let is_trad = contains_trad_only(&c.word, inputs.trad_only);

                    let mut score = c.combined;
                    if score == 0.0 && c.from_wbx && is_phrase {
                        score = 0.08;
                    }
                    if is_single && is_trad {
                        score -= 0.25;
                    }
                    if c.from_wbx && c.wbx_rank == 0 && !is_trad && score >= 0.25 {
                        score += 0.02;
                    }
                    (score * 1_000_000.0).round() as i64
                };
                rank_key(b)
                    .cmp(&rank_key(a))
                    .then_with(|| b.from_wbx.cmp(&a.from_wbx))
                    .then_with(|| a.wbx_rank.cmp(&b.wbx_rank))
                    .then_with(|| a.word.chars().count().cmp(&b.word.chars().count()))
                    .then_with(|| a.word.cmp(&b.word))
            });
        }

        for (new_rank, c) in bucket.into_iter().enumerate() {
            out.push((c.code, c.word, new_rank as u32, c.combined));
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct WubiStats {
    pub entries: usize,
    pub unique_texts: usize,
    pub string_pool_bytes: usize,
    pub single_chars: usize,
    pub phrases_2: usize,
    pub phrases_3: usize,
    pub phrases_4: usize,
    pub phrases_5_plus: usize,
    pub symbols: usize,
    pub s2t_chars: usize,
    pub s2t_phrases: usize,
    pub t2s_chars: usize,
    pub t2s_phrases: usize,
}

/// Packs Wubi entries, reverse index, and OpenCC CONV into SBWB v1 binary (preserves legacy
/// `wbx.txt` + `jieba`-only scoring for direct unit tests).
pub fn pack_wb86_dict(
    entries: &[(String, String, u32)],
    jieba_freq: &HashMap<String, i64>,
    s2t_chars: &[(u32, u32)],
    t2s_chars: &[(u32, u32)],
    s2t_phrases: &[(String, String)],
    t2s_phrases: &[(String, String)],
) -> Result<(Vec<u8>, WubiStats), String> {
    let max_log_j = jieba_freq
        .values()
        .map(|&v| (v as f64).ln_1p())
        .fold(0.0f64, f64::max)
        .max(1.0);

    let scored: Vec<(String, String, u32, f64)> = entries
        .iter()
        .map(|(code, word, rank)| {
            let jf = jieba_freq.get(word.as_str()).copied().unwrap_or(0);
            let norm = if jf > 0 {
                (jf as f64).ln_1p() / max_log_j
            } else {
                0.0
            };
            (code.clone(), word.clone(), *rank, norm)
        })
        .collect();

    pack_scored_entries(&scored, s2t_chars, t2s_chars, s2t_phrases, t2s_phrases)
}

/// Expands `wbx.txt` entries using all MIT/Apache-2.0 sources, ranks 4-key collisions by modern
/// frequency, and packs into SBWB v1 binary.
pub fn expand_and_pack_wb86_dict(
    base_entries: &[(String, String, u32)],
    inputs: &ExpansionInputs<'_>,
    s2t_chars: &[(u32, u32)],
    t2s_chars: &[(u32, u32)],
    s2t_phrases: &[(String, String)],
    t2s_phrases: &[(String, String)],
) -> Result<(Vec<u8>, WubiStats), String> {
    let scored = expand_and_rank_entries(base_entries, inputs);
    pack_scored_entries(&scored, s2t_chars, t2s_chars, s2t_phrases, t2s_phrases)
}

fn pack_scored_entries(
    entries: &[(String, String, u32, f64)],
    s2t_chars: &[(u32, u32)],
    t2s_chars: &[(u32, u32)],
    s2t_phrases: &[(String, String)],
    t2s_phrases: &[(String, String)],
) -> Result<(Vec<u8>, WubiStats), String> {
    struct Prepared<'a> {
        key: u32,
        rank: u32,
        code_len: usize,
        word: &'a str,
        freq: u16,
        flags: u8,
    }

    let mut prepared: Vec<Prepared<'_>> = Vec::with_capacity(entries.len());
    for (code, word, rank, score_norm) in entries {
        let key = pack_wubi_code(code)?;
        let han = all_han(word);
        let char_len = word.chars().count();
        let flags = if char_len == 1 && han {
            FLAG_SINGLE_CHAR
        } else if char_len > 1 && han {
            FLAG_PHRASE
        } else {
            FLAG_SYMBOL
        };

        let score_part = (score_norm.clamp(0.0, 1.0) * 56000.0).round_ties_even() as i64;
        let han_bonus: i64 = if han { 4000 } else { 0 };
        let rank_bonus: i64 = (1500 - (*rank as i64) * 150).max(0);
        let short_bonus: i64 = if han {
            (4 - code.len() as i64) * 600
        } else {
            0
        };
        let freq = (score_part + han_bonus + rank_bonus + short_bonus).clamp(1, 65535) as u16;
        prepared.push(Prepared {
            key,
            rank: *rank,
            code_len: code.len(),
            word: word.as_str(),
            freq,
            flags,
        });
    }

    prepared.sort_by_key(|r| (r.key, r.rank));

    let mut str_pool: Vec<u8> = Vec::new();
    let mut str_intern: HashMap<&[u8], (u32, u8)> = HashMap::new();
    // (short_len, short_rank, short_key, full_len, full_rank, full_key)
    type RevRecord = (usize, u32, u32, usize, u32, u32);
    let mut rev_map: BTreeMap<&[u8], RevRecord> = BTreeMap::new();

    let mut entr_records: Vec<u8> = Vec::with_capacity(prepared.len() * 12);
    for r in &prepared {
        let wb = r.word.as_bytes();
        let (off, blen) = match str_intern.get(wb) {
            Some(&loc) => loc,
            None => {
                let loc = (str_pool.len() as u32, wb.len() as u8);
                str_pool.extend_from_slice(wb);
                str_intern.insert(wb, loc);
                loc
            }
        };
        entr_records.extend_from_slice(&r.key.to_le_bytes());
        entr_records.extend_from_slice(&off.to_le_bytes());
        entr_records.extend_from_slice(&r.freq.to_le_bytes());
        entr_records.push(blen);
        entr_records.push(r.flags);

        let clen = r.code_len;
        match rev_map.get_mut(wb) {
            None => {
                rev_map.insert(wb, (clen, r.rank, r.key, clen, r.rank, r.key));
            }
            Some(rec) => {
                if (clen, r.rank, r.key) < (rec.0, rec.1, rec.2) {
                    rec.0 = clen;
                    rec.1 = r.rank;
                    rec.2 = r.key;
                }
                if (-(clen as i32), r.rank, r.key) < (-(rec.3 as i32), rec.4, rec.5) {
                    rec.3 = clen;
                    rec.4 = r.rank;
                    rec.5 = r.key;
                }
            }
        }
    }

    let mut single_chars = 0usize;
    let mut phrases_2 = 0usize;
    let mut phrases_3 = 0usize;
    let mut phrases_4 = 0usize;
    let mut phrases_5_plus = 0usize;
    let mut symbols = 0usize;
    for wb in rev_map.keys() {
        if let Ok(s) = std::str::from_utf8(wb) {
            if all_han(s) {
                match s.chars().count() {
                    1 => single_chars += 1,
                    2 => phrases_2 += 1,
                    3 => phrases_3 += 1,
                    4 => phrases_4 += 1,
                    _ => phrases_5_plus += 1,
                }
            } else {
                symbols += 1;
            }
        }
    }

    let mut entr_sec = Vec::with_capacity(16 + entr_records.len() + str_pool.len());
    for v in [prepared.len() as u32, str_pool.len() as u32, 0u32, 0u32] {
        entr_sec.extend_from_slice(&v.to_le_bytes());
    }
    entr_sec.extend_from_slice(&entr_records);
    entr_sec.extend_from_slice(&str_pool);

    let mut revx_sec = Vec::with_capacity(16 + rev_map.len() * 16);
    for v in [rev_map.len() as u32, 0u32, 0u32, 0u32] {
        revx_sec.extend_from_slice(&v.to_le_bytes());
    }
    for (wb, rec) in &rev_map {
        let (off, blen) = str_intern[wb];
        revx_sec.extend_from_slice(&off.to_le_bytes());
        revx_sec.extend_from_slice(&rec.2.to_le_bytes());
        revx_sec.extend_from_slice(&rec.5.to_le_bytes());
        revx_sec.extend_from_slice(&[blen, 0, 0, 0]);
    }

    let conv_sec = pack_conv_section(s2t_chars, t2s_chars, s2t_phrases, t2s_phrases, true);

    let sections: [(&[u8; 4], &[u8], u32); 3] = [
        (b"ENTR", &entr_sec, prepared.len() as u32),
        (b"REVX", &revx_sec, rev_map.len() as u32),
        (
            b"CONV",
            &conv_sec,
            (s2t_chars.len() + s2t_phrases.len()) as u32,
        ),
    ];

    let header_size = 24usize;
    let table_size = 16 * sections.len();
    let mut body = vec![0u8; table_size];
    align8(&mut body);

    let mut descs = Vec::with_capacity(table_size);
    for (tag, payload, count) in sections {
        align8(&mut body);
        let sec_offset = (header_size + body.len()) as u32;
        descs.extend_from_slice(tag);
        descs.extend_from_slice(&sec_offset.to_le_bytes());
        descs.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        descs.extend_from_slice(&count.to_le_bytes());
        body.extend_from_slice(payload);
    }
    align8(&mut body);
    body[..table_size].copy_from_slice(&descs);

    let file_size = (header_size + body.len()) as u32;
    let checksum = crc32(&body);
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"SBWB");
    for v in [1u32, 0u32, file_size, checksum, sections.len() as u32] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&body);

    let stats = WubiStats {
        entries: prepared.len(),
        unique_texts: rev_map.len(),
        string_pool_bytes: str_pool.len(),
        single_chars,
        phrases_2,
        phrases_3,
        phrases_4,
        phrases_5_plus,
        symbols,
        s2t_chars: s2t_chars.len(),
        s2t_phrases: s2t_phrases.len(),
        t2s_chars: t2s_chars.len(),
        t2s_phrases: t2s_phrases.len(),
    };
    Ok((out, stats))
}

fn write_manifests(
    out_dir: &Path,
    fetched: &HashMap<&'static str, PathBuf>,
    repo_sources: &[(&str, &str, &str)],
    file_bytes: usize,
    sha256: &str,
    stats: &WubiStats,
) -> Result<(), String> {
    let mut lines = vec![
        "SebType Wubi 86 binary lexicon (wb86.dict, SBWB v1) — Build Manifest".to_string(),
        "=====================================================================".to_string(),
        String::new(),
        "Zero-GPL, zero-CC-BY-SA open data sources (all pinned and SHA-256 verified):".to_string(),
    ];
    for s in SOURCES {
        lines.push(format!("- {}", s.desc));
        lines.push(format!("  License: {}", s.license));
        lines.push(format!("  URL:     {}", s.url));
        lines.push(format!("  SHA-256: {}", s.sha256));
    }
    for &(desc, rel_path, digest) in repo_sources {
        lines.push(format!("- {desc}"));
        lines.push("  License: Apache-2.0".to_string());
        lines.push(format!("  Path:    {rel_path}"));
        lines.push(format!("  SHA-256: {digest}"));
    }
    let file_mb = format!("{:.2} MB", file_bytes as f64 / (1024.0 * 1024.0));
    lines.push(String::new());
    lines.push("Build summary:".to_string());
    lines.push(format!("  file_bytes: {file_bytes}"));
    lines.push(format!("  file_mb: {file_mb}"));
    lines.push(format!("  sha256: {sha256}"));
    lines.push(format!("  entries: {}", stats.entries));
    lines.push(format!("  unique_texts: {}", stats.unique_texts));
    lines.push(format!("  single_chars: {}", stats.single_chars));
    lines.push(format!("  phrases_2: {}", stats.phrases_2));
    lines.push(format!("  phrases_3: {}", stats.phrases_3));
    lines.push(format!("  phrases_4: {}", stats.phrases_4));
    lines.push(format!("  phrases_5_plus: {}", stats.phrases_5_plus));
    lines.push(format!("  symbols: {}", stats.symbols));
    lines.push(format!("  string_pool_bytes: {}", stats.string_pool_bytes));
    lines.push(format!("  s2t_chars: {}", stats.s2t_chars));
    lines.push(format!("  s2t_phrases: {}", stats.s2t_phrases));
    lines.push(format!("  t2s_chars: {}", stats.t2s_chars));
    lines.push(format!("  t2s_phrases: {}", stats.t2s_phrases));
    lines.push(String::new());
    fs::write(out_dir.join("SOURCE.txt"), lines.join("\n"))
        .map_err(|e| format!("write SOURCE.txt: {e}"))?;

    let read_trim = |p: &Path| -> Result<String, String> {
        fs::read_to_string(p)
            .map(|s| s.trim().to_string())
            .map_err(|e| format!("read({}): {e}", p.display()))
    };
    let root = repo_root();
    let mit_jieba = read_trim(&fetched["jieba_license"])?;
    let mit_thuocl = read_trim(&fetched["thuocl_license"])?;
    let apache_text = read_trim(&root.join("LICENSE-SebType"))?;
    let lgpl21_text = read_trim(&fetched["lgpl_2_1"])?;
    let lgpl30_text = read_trim(&fetched["lgpl_3_0"])?;
    let gpl30_text = read_trim(&fetched["gpl_3_0"])?;

    let lic = format!(
        "SebType wb86.dict License Notice
================================

The compiled Wubi 86 binary lexicon `wb86.dict` is distributed under the
GNU Lesser General Public License v3.0 or later (LGPL-3.0-or-later).

It contains strictly zero GPL-only, AGPL, or CC BY-SA licensed material. It is
compiled from the following openly licensed upstream and repository works (see
SOURCE.txt for exact pinned versions and SHA-256 checksums):

- fcitx/libime table-{LIBIME_TABLE_VER}.tar.zst (wbx.txt) — LGPL-2.1-or-later
  Copyright 2002-2005 Yuking <yuking_net@sohu.com>
  Copyright 2014-2026 Weng Xuetian / CSSlayer <wengxt@gmail.com>
  (Used under LGPL-3.0-or-later per the \"or any later version\" clause.)
- jieba dict.txt — MIT License (Copyright (c) 2013 Sun Junyi)
- THUOCL (10 domain lexicons) — MIT License (Copyright (c) 2018 THUNLP)
- OpenCC {OPENCC_VERSION} dictionaries — Apache License 2.0 (Copyright Carbo Kuo)
- SebType data/chinese/reading_overrides.tsv & data/wubi/modern_phrases.tsv — Apache License 2.0

========================================================================
1. jieba — MIT License (verbatim)
========================================================================

{mit_jieba}

========================================================================
2. THUOCL — MIT License (verbatim)
========================================================================

{mit_thuocl}

========================================================================
3. OpenCC {OPENCC_VERSION} & SebType curated phrase tables — Apache License 2.0
========================================================================

{apache_text}

========================================================================
4. GNU Lesser General Public License v3.0 (distribution terms for wb86.dict)
========================================================================

{lgpl30_text}

========================================================================
5. GNU General Public License v3.0 (incorporated by reference in LGPL-3.0)
========================================================================

{gpl30_text}

========================================================================
6. fcitx/libime (wbx.txt) — GNU Lesser General Public License 2.1 or later
========================================================================

{lgpl21_text}
"
    );
    fs::write(out_dir.join("LICENSE"), lic).map_err(|e| format!("write LICENSE: {e}"))
}

pub fn build_wubi(out_dir: &Path, cache_dir: &Path, offline: bool) -> Result<(), String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("create_dir_all({}): {e}", out_dir.display()))?;

    let mut fetched: HashMap<&'static str, PathBuf> = HashMap::new();
    for spec in SOURCES {
        let p = fetch_source(cache_dir, spec, offline)?;
        fetched.insert(spec.key, p);
    }

    let wbx_bytes = extract_zst_tar_member(&fetched["libime_table"], "wbx.txt")?;
    let wbx_text =
        String::from_utf8(wbx_bytes).map_err(|e| format!("wbx.txt invalid UTF-8: {e}"))?;
    let base_entries = parse_wbx(&wbx_text)?;
    let (jieba_freq, jieba_pos) = load_jieba_with_pos(&fetched["jieba"])?;

    let (mut st_ch, mut st_ph) = load_opencc_table(&fetched["opencc_st_chars"])?;
    let (st_ph_ch, st_ph_multi) = load_opencc_table(&fetched["opencc_st_phrases"])?;
    st_ch.extend(st_ph_ch);
    st_ph.extend(st_ph_multi);

    let (mut ts_ch, mut ts_ph) = load_opencc_table(&fetched["opencc_ts_chars"])?;
    let (ts_ph_ch, ts_ph_multi) = load_opencc_table(&fetched["opencc_ts_phrases"])?;
    ts_ch.extend(ts_ph_ch);
    ts_ph.extend(ts_ph_multi);

    let s2t_chars: Vec<(u32, u32)> = st_ch.into_iter().collect();
    let t2s_chars: Vec<(u32, u32)> = ts_ch.into_iter().collect();
    let s2t_phrases: Vec<(String, String)> = st_ph.into_iter().collect();
    let t2s_phrases: Vec<(String, String)> = ts_ph.into_iter().collect();

    let trad_only = strict_trad_only_chars(&s2t_chars, &t2s_chars);

    let thuocl_files: Vec<(&str, &Path, i64, f64)> = THUOCL_SPECS
        .iter()
        .map(|&(key, min_f, weight)| (key, fetched[key].as_path(), min_f, weight))
        .collect();
    let thuocl_norm = load_thuocl_normalized(&thuocl_files, &trad_only)?;

    let root = repo_root();
    let ro_path = root.join("data/chinese/reading_overrides.tsv");
    let modern_path = root.join("data/wubi/modern_phrases.tsv");
    let reading_overrides = load_reading_overrides_phrases(&ro_path, &trad_only)?;
    let modern_tiers = load_modern_phrases(&modern_path, &trad_only)?;

    let ro_sha =
        sha256_file(&ro_path).map_err(|e| format!("sha256({}): {e}", ro_path.display()))?;
    let modern_sha =
        sha256_file(&modern_path).map_err(|e| format!("sha256({}): {e}", modern_path.display()))?;

    let inputs = ExpansionInputs {
        jieba_freq: &jieba_freq,
        jieba_pos: &jieba_pos,
        thuocl_norm: &thuocl_norm,
        reading_overrides: &reading_overrides,
        modern_tiers: &modern_tiers,
        trad_only: &trad_only,
    };

    let (data, stats) = expand_and_pack_wb86_dict(
        &base_entries,
        &inputs,
        &s2t_chars,
        &t2s_chars,
        &s2t_phrases,
        &t2s_phrases,
    )?;

    let out_path = out_dir.join("wb86.dict");
    let tmp_path = out_dir.join("wb86.dict.tmp");
    fs::write(&tmp_path, &data).map_err(|e| format!("write({}): {e}", tmp_path.display()))?;
    fs::rename(&tmp_path, &out_path).map_err(|e| format!("rename({}): {e}", out_path.display()))?;

    let digest = sha256_bytes(&data);
    let repo_sources = [
        (
            "SebType Mandarin reading overrides (multi-char phrases)",
            "data/chinese/reading_overrides.tsv",
            ro_sha.as_str(),
        ),
        (
            "SebType curated modern 2015-2026 mainland Chinese phrases",
            "data/wubi/modern_phrases.tsv",
            modern_sha.as_str(),
        ),
    ];
    write_manifests(
        out_dir,
        &fetched,
        &repo_sources,
        data.len(),
        &digest,
        &stats,
    )?;

    let mb = data.len() as f64 / (1024.0 * 1024.0);
    println!(
        "Built {} ({mb:.2} MB, sha256={}...)",
        out_path.display(),
        &digest[..16]
    );
    println!("  entries: {}", stats.entries);
    println!("  unique_texts: {}", stats.unique_texts);
    println!(
        "  breakdown: single={} 2ch={} 3ch={} 4ch={} 5+ch={} sym={}",
        stats.single_chars,
        stats.phrases_2,
        stats.phrases_3,
        stats.phrases_4,
        stats.phrases_5_plus,
        stats.symbols
    );
    println!("  string_pool_bytes: {}", stats.string_pool_bytes);
    println!("  s2t_chars: {}", stats.s2t_chars);
    println!("  s2t_phrases: {}", stats.s2t_phrases);
    println!("  t2s_chars: {}", stats.t2s_chars);
    println!("  t2s_phrases: {}", stats.t2s_phrases);
    Ok(())
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    let mut out_dir = repo_root().join("build/wb86-dict");
    let mut cache_dir = default_home_cache();
    let mut offline = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out_dir = expand_tilde(args.get(i).ok_or("--out requires a directory")?);
            }
            "--cache" => {
                i += 1;
                cache_dir = expand_tilde(args.get(i).ok_or("--cache requires a directory")?);
            }
            "--offline" => offline = true,
            other => {
                return Err(format!(
                    "unknown argument for wubi: {other}\nusage: sebtype-data wubi [--out DIR] [--cache DIR] [--offline]"
                ));
            }
        }
        i += 1;
    }

    build_wubi(&out_dir, &cache_dir, offline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_phrase_wubi86_follows_standard_2_3_4plus_rules() {
        let base = vec![
            ("i".to_string(), "不".to_string(), 0),
            ("gi".to_string(), "不".to_string(), 0),
            ("gii".to_string(), "不".to_string(), 0),
            ("j".to_string(), "是".to_string(), 0),
            ("jghu".to_string(), "是".to_string(), 0),
            ("w".to_string(), "人".to_string(), 0),
            ("wwww".to_string(), "人".to_string(), 0),
            ("a".to_string(), "工".to_string(), 0),
            ("aaaa".to_string(), "工".to_string(), 0),
            ("tdkj".to_string(), "智".to_string(), 0),
            ("cexx".to_string(), "能".to_string(), 0),
            ("fcu".to_string(), "支".to_string(), 0),
            ("wfy".to_string(), "付".to_string(), 0),
            ("pgyu".to_string(), "宝".to_string(), 0),
        ];
        let full = build_char_full_codes(&base);
        assert_eq!(full.get(&'不').map(String::as_str), Some("gii"));
        assert_eq!(full.get(&'是').map(String::as_str), Some("jghu"));

        // 2-char: k0[..2] + k1[..2]
        assert_eq!(encode_phrase_wubi86("不是", &full).as_deref(), Some("gijg"));
        // 3-char: k0[..1] + k1[..1] + k2[..2]
        assert_eq!(
            encode_phrase_wubi86("支付宝", &full).as_deref(),
            Some("fwpg")
        );
        // 4-char: k0[..1] + k1[..1] + k2[..1] + klast[..1]
        assert_eq!(
            encode_phrase_wubi86("人工智能", &full).as_deref(),
            Some("watc")
        );
        // 5-char: k0[..1] + k1[..1] + k2[..1] + klast[..1]
        assert_eq!(
            encode_phrase_wubi86("人工智能宝", &full).as_deref(),
            Some("watp")
        );
    }

    #[test]
    fn expand_protects_short_codes_and_ranks_4key_by_modern_freq() {
        let base = vec![
            ("g".to_string(), "一".to_string(), 0),
            ("tmgt".to_string(), "微".to_string(), 0),
            ("wyg".to_string(), "信".to_string(), 0),
            ("tmwy".to_string(), "笍".to_string(), 0),
            ("nvt".to_string(), "惱".to_string(), 0),
            ("nvt".to_string(), "忉".to_string(), 1),
            ("gii".to_string(), "不".to_string(), 0),
            ("jghu".to_string(), "是".to_string(), 0),
            ("gijg".to_string(), "还是".to_string(), 0),
        ];
        let jieba_freq = HashMap::from([
            ("一".to_string(), 100_000),
            ("笍".to_string(), 9),
            ("忉".to_string(), 20),
            ("还是".to_string(), 9_922),
            ("不是".to_string(), 46_856),
        ]);
        let jieba_pos = HashMap::from([
            ("还是".to_string(), "c".to_string()),
            ("不是".to_string(), "c".to_string()),
        ]);
        let thuocl_norm = HashMap::new();
        let reading_overrides = HashSet::new();
        let modern_tiers = HashMap::from([("微信".to_string(), 1u8), ("不是".to_string(), 1u8)]);
        let trad_only = HashSet::from(['惱']);

        let inputs = ExpansionInputs {
            jieba_freq: &jieba_freq,
            jieba_pos: &jieba_pos,
            thuocl_norm: &thuocl_norm,
            reading_overrides: &reading_overrides,
            modern_tiers: &modern_tiers,
            trad_only: &trad_only,
        };

        let expanded = expand_and_rank_entries(&base, &inputs);
        let at = |code: &str| -> Vec<String> {
            let mut rows: Vec<(u32, String)> = expanded
                .iter()
                .filter(|(c, _, _, _)| c == code)
                .map(|(_, w, r, _)| (*r, w.clone()))
                .collect();
            rows.sort_by_key(|(r, _)| *r);
            rows.into_iter().map(|(_, w)| w).collect()
        };

        // 1-key short code untouched
        assert_eq!(at("g"), vec!["一"]);
        // 3-key Traditional-only rank-0 anomaly fixed (忉 promoted ahead of 惱)
        assert_eq!(at("nvt"), vec!["忉", "惱"]);
        // 4-key modern phrases ranked ahead of archaic 2002 collisions
        assert_eq!(at("tmwy"), vec!["微信", "笍"]);
        assert_eq!(at("gijg"), vec!["不是", "还是"]);
    }

    #[test]
    fn thuocl_loader_strips_bom_and_normalizes_per_file() {
        let dir =
            std::env::temp_dir().join(format!("sebtype-wubi-thuocl-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let diming = dir.join("THUOCL_diming.txt");
        let law = dir.join("THUOCL_law.txt");
        fs::write(&diming, "\u{feff}北京市\t500\n海淀区\t100\n").unwrap();
        fs::write(&law, "版权\t13000000\n合同法\t50000\n").unwrap();

        let trad_only = HashSet::new();
        let files = [
            ("thuocl_THUOCL_diming.txt", diming.as_path(), 20, 0.85),
            ("thuocl_THUOCL_law.txt", law.as_path(), 10, 0.80),
        ];
        let norm = load_thuocl_normalized(&files, &trad_only).unwrap();

        // BOM stripped cleanly so "北京市" is present without \ufeff
        assert!(norm.contains_key("北京市"));
        assert!(!norm.contains_key("\u{feff}北京市"));
        // Per-file normalization + domain weight prevents law's 13M count from outweighing diming's top term
        assert!(norm["北京市"] > norm["版权"]);

        let _ = fs::remove_dir_all(&dir);
    }
}
