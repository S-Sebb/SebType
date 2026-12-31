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
        key: "opencc_jp_variants",
        url: "https://raw.githubusercontent.com/BYVoid/OpenCC/ver.1.1.9/data/dictionary/JPVariants.txt",
        sha256: "db09543db11ffd42a2556070f3d0a8e2c0168726463bd5f8d530f3e54a5afab8",
        filename: "db09543db11ffd42a2556070f3d0a8e2c0168726463bd5f8d530f3e54a5afab8-JPVariants.txt",
        license: "Apache-2.0",
        desc: "OpenCC 1.1.9 JPVariants.txt",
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
/// (excluding self-mapping entries like `覆`/`藉` and valid Simplified characters in
/// [`TRAD_ONLY_SIMP_EXEMPT`]).
pub fn strict_trad_only_chars(s2t_chars: &[(u32, u32)], t2s_chars: &[(u32, u32)]) -> HashSet<char> {
    let st_keys: HashSet<u32> = s2t_chars.iter().map(|&(k, _)| k).collect();
    let exempt: HashSet<char> = TRAD_ONLY_SIMP_EXEMPT.iter().copied().collect();
    let mut out = HashSet::new();
    for &(tk, tv) in t2s_chars {
        if tk != tv && !st_keys.contains(&tk) {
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
/// `data/wubi/modern_phrases.tsv`. Fails fast on malformed, non-Han, out-of-range,
/// Traditional-only, or duplicate entries.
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
        let (Some(w), Some(tier_s), None) = (cols.next(), cols.next(), cols.next()) else {
            return Err(format!(
                "{}:{}: expected exactly phrase<TAB>tier",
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
        if !all_han(w) || !(2..=8).contains(&char_len) {
            return Err(format!(
                "{}:{}: phrase must be 2..=8 Han chars, got {w:?}",
                path.display(),
                idx + 1
            ));
        }
        if contains_trad_only(w, trad_only) {
            return Err(format!(
                "{}:{}: phrase contains Traditional-only char: {w:?}",
                path.display(),
                idx + 1
            ));
        }
        if out.insert(w.to_string(), tier).is_some() {
            return Err(format!(
                "{}:{}: duplicate phrase {w:?}",
                path.display(),
                idx + 1
            ));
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

fn is_jieba_zg_single(word: &str, inputs: &ExpansionInputs<'_>) -> bool {
    word.chars().count() == 1 && inputs.jieba_pos.get(word).map(String::as_str) == Some("zg")
}

fn effective_jieba_freq(word: &str, inputs: &ExpansionInputs<'_>) -> i64 {
    if is_jieba_zg_single(word, inputs) {
        return 0;
    }
    inputs.jieba_freq.get(word).copied().unwrap_or(0)
}

fn combined_word_score(
    word: &str,
    from_wbx: bool,
    max_log_j: f64,
    inputs: &ExpansionInputs<'_>,
) -> f64 {
    let jf = effective_jieba_freq(word, inputs);
    let raw_j_norm = if jf > 0 {
        (jf as f64).ln_1p() / max_log_j
    } else {
        0.0
    };
    let pos = inputs.jieba_pos.get(word).map(String::as_str).unwrap_or("");
    let is_unverified_name = !from_wbx
        && matches!(pos, "nr" | "nrfg" | "nrt")
        && !inputs.modern_tiers.contains_key(word);
    let j_norm = if is_unverified_name {
        raw_j_norm * 0.65
    } else {
        raw_j_norm
    };
    let t_norm = inputs.thuocl_norm.get(word).copied().unwrap_or(0.0);
    let m_norm = match inputs.modern_tiers.get(word).copied() {
        Some(1) => 0.62,
        Some(2) => 0.46,
        Some(3) => 0.36,
        _ => 0.0,
    };
    let ro_norm = if inputs.reading_overrides.contains(word) {
        0.28
    } else {
        0.0
    };
    let base = j_norm.max(t_norm * 0.45).max(m_norm).max(ro_norm);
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
    if matches!(pos, "nr" | "nrfg" | "nrt") && cnt < 20 {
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

/// Ranked entry ready for `SBWB v1` packing, carrying both post-rerank `rank` (for `ENTR` exact
/// lookup order) and canonical `rev_rank` (original `wbx.txt` rank so `REVX` `short_code` and
/// `full_code` remain 100% canonical).
#[derive(Clone, Debug)]
pub struct RankedEntry {
    pub code: String,
    pub word: String,
    pub rank: u32,
    pub rev_rank: u32,
    pub score_norm: f64,
    /// True when the entry contains a strictly Traditional-only or Japanese Shinjitai-only
    /// character so `ENTR.freq` omits the Simplified Han bonus.
    pub non_simp: bool,
}

/// Expands `wbx.txt` base entries with deterministically encoded MIT/Apache-2.0 phrases,
/// protects all 1–3 key short codes, Wubi 86 "让码" rules, symbol buckets, and established
/// incumbents, and ranks 4-key collisions by modern frequency.
pub fn expand_and_rank_entries(
    base_entries: &[(String, String, u32)],
    inputs: &ExpansionInputs<'_>,
) -> Vec<RankedEntry> {
    let max_log_j = inputs
        .jieba_freq
        .iter()
        .filter(|(w, _)| !is_jieba_zg_single(w, inputs))
        .map(|(_, &v)| (v as f64).ln_1p())
        .fold(0.0f64, f64::max)
        .max(1.0);

    let char_full_codes = build_char_full_codes(base_entries);

    let mut base_pairs: HashSet<(String, String)> = HashSet::with_capacity(base_entries.len());
    let mut by_code: BTreeMap<String, Vec<CandidateEntry>> = BTreeMap::new();

    for (code, word, rank) in base_entries {
        base_pairs.insert((code.clone(), word.clone()));
        let combined = combined_word_score(word, true, max_log_j, inputs);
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
        let combined = combined_word_score(&word, false, max_log_j, inputs);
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

    // Protect originally unique everyday Simplified 4-key codes from uncurated `jieba` / `THUOCL`
    // additions so 4th-key auto-commit stays intact. Curated phrases are still allowed through.
    let protected_unique_4key: HashSet<String> = by_code
        .iter()
        .filter_map(|(code, bucket)| {
            if code.len() == 4 && bucket.len() == 1 {
                let inc = &bucket[0];
                let is_valid_simp = inc.from_wbx
                    && all_han(&inc.word)
                    && !contains_trad_only(&inc.word, inputs.trad_only)
                    && !is_jieba_zg_single(&inc.word, inputs);
                if is_valid_simp
                    && (effective_jieba_freq(&inc.word, inputs) >= 100
                        || inputs.modern_tiers.contains_key(&inc.word))
                {
                    return Some(code.clone());
                }
            }
            None
        })
        .collect();

    // Apply per-4-key-code cap to non-curated additions while preserving all curated phrases
    // and skipping uncurated additions on protected unique 4-key auto-commit codes.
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
        let is_protected = protected_unique_4key.contains(&code);
        let mut non_curated_kept = 0usize;
        let bucket = by_code.entry(code).or_default();
        for cand in additions {
            if cand.curated {
                bucket.push(cand);
            } else if !is_protected && non_curated_kept < MAX_ADDED_PER_4KEY {
                bucket.push(cand);
                non_curated_kept += 1;
            }
        }
    }

    let raw_4key_score = |c: &CandidateEntry| -> f64 {
        let char_len = c.word.chars().count();
        let is_han_word = all_han(&c.word);
        let is_single = char_len == 1 && is_han_word;
        let is_phrase = char_len > 1 && is_han_word;
        let is_trad = contains_trad_only(&c.word, inputs.trad_only);
        let is_zg = is_jieba_zg_single(&c.word, inputs);

        let mut score = c.combined;
        if score == 0.0 && c.from_wbx && is_phrase {
            score = 0.08;
        }
        if is_trad {
            score -= 0.35;
        }
        if c.from_wbx && c.wbx_rank == 0 && !is_trad && !is_zg {
            let jf = effective_jieba_freq(&c.word, inputs);
            if jf >= 100 || inputs.modern_tiers.get(&c.word) == Some(&1) {
                score += 0.08;
            }
            if is_single && jf >= 1000 {
                score += 0.05;
            }
        }
        score
    };

    let mut out = Vec::with_capacity(base_entries.len() * 3);
    for (code, mut bucket) in by_code {
        if code.len() <= 3 {
            // Strictly preserve all 1-key, 2-key, and 3-key wbx.txt short-code priority order.
            bucket.sort_by_key(|c| c.wbx_rank);
        } else {
            // 4-key exact codes:
            // 1. Preserve Wubi symbol codes (where wbx_rank == 0 is a non-Han symbol) ahead of any
            //    newly added Han phrases.
            // 2. Preserve Wubi 86 "让码" (short-code yielding): never let a `wbx_rank > 0` single
            //    character overtake a valid Simplified `wbx_rank == 0` incumbent.
            // 3. Rank remaining candidates by modern frequency-aware score with incumbent protection.
            let symbol_bucket = bucket
                .iter()
                .any(|c| c.from_wbx && c.wbx_rank == 0 && !all_han(&c.word));

            let simp_incumbent_score = bucket
                .iter()
                .find(|c| {
                    c.from_wbx
                        && c.wbx_rank == 0
                        && all_han(&c.word)
                        && !contains_trad_only(&c.word, inputs.trad_only)
                        && !is_jieba_zg_single(&c.word, inputs)
                })
                .map(&raw_4key_score);

            bucket.sort_by(|a, b| {
                let sym_group = |c: &CandidateEntry| -> u8 {
                    if symbol_bucket && c.from_wbx && !all_han(&c.word) {
                        0
                    } else {
                        1
                    }
                };
                let ga = sym_group(a);
                let gb = sym_group(b);
                if ga != gb {
                    return ga.cmp(&gb);
                }
                if ga == 0 {
                    return a.wbx_rank.cmp(&b.wbx_rank);
                }

                let rank_key = |c: &CandidateEntry| -> i64 {
                    let mut score = raw_4key_score(c);
                    let is_yielded_single = c.from_wbx
                        && c.wbx_rank > 0
                        && c.word.chars().count() == 1
                        && all_han(&c.word);
                    if is_yielded_single {
                        if let Some(inc_score) = simp_incumbent_score {
                            score = score.min(inc_score - 0.001);
                        }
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
            // Apply Traditional-only / Shinjitai penalty to stored `freq` as well (and `"zg"`
            // single chars already have `c.combined == 0.0`) so prefix/wildcard lookups never
            // promote rare Traditional/Shinjitai glyphs or GBK mojibake ahead of everyday Simplified
            // entries.
            let non_simp = contains_trad_only(&c.word, inputs.trad_only);
            let mut stored_score = c.combined;
            if non_simp {
                stored_score = (stored_score - 0.35).max(0.0);
            }
            let rev_rank = if c.from_wbx {
                c.wbx_rank
            } else {
                0x8000_0000u32.saturating_add(new_rank as u32)
            };
            out.push(RankedEntry {
                code: c.code,
                word: c.word,
                rank: new_rank as u32,
                rev_rank,
                score_norm: stored_score.clamp(0.0, 1.0),
                non_simp,
            });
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

    let scored: Vec<RankedEntry> = entries
        .iter()
        .map(|(code, word, rank)| {
            let jf = jieba_freq.get(word.as_str()).copied().unwrap_or(0);
            let norm = if jf > 0 {
                (jf as f64).ln_1p() / max_log_j
            } else {
                0.0
            };
            RankedEntry {
                code: code.clone(),
                word: word.clone(),
                rank: *rank,
                rev_rank: *rank,
                score_norm: norm,
                non_simp: false,
            }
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
    entries: &[RankedEntry],
    s2t_chars: &[(u32, u32)],
    t2s_chars: &[(u32, u32)],
    s2t_phrases: &[(String, String)],
    t2s_phrases: &[(String, String)],
) -> Result<(Vec<u8>, WubiStats), String> {
    struct Prepared<'a> {
        key: u32,
        rank: u32,
        rev_rank: u32,
        code_len: usize,
        word: &'a str,
        freq: u16,
        flags: u8,
    }

    let mut prepared: Vec<Prepared<'_>> = Vec::with_capacity(entries.len());
    for entry in entries {
        let code = &entry.code;
        let word = &entry.word;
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

        let score_part = (entry.score_norm.clamp(0.0, 1.0) * 56000.0).round_ties_even() as i64;
        let han_bonus: i64 = if han && !entry.non_simp { 4000 } else { 0 };
        let rank_bonus: i64 = (1500 - (entry.rank as i64) * 150).max(0);
        let short_bonus: i64 = if han {
            (4 - code.len() as i64) * 600
        } else {
            0
        };
        let freq = (score_part + han_bonus + rank_bonus + short_bonus).clamp(1, 65535) as u16;
        prepared.push(Prepared {
            key,
            rank: entry.rank,
            rev_rank: entry.rev_rank,
            code_len: code.len(),
            word: word.as_str(),
            freq,
            flags,
        });
    }

    prepared.sort_by_key(|r| (r.key, r.rank));

    let mut str_pool: Vec<u8> = Vec::new();
    let mut str_intern: HashMap<&[u8], (u32, u8)> = HashMap::new();
    // (short_len, short_rev_rank, short_key, full_len, full_rev_rank, full_key)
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
                rev_map.insert(wb, (clen, r.rev_rank, r.key, clen, r.rev_rank, r.key));
            }
            Some(rec) => {
                if (clen, r.rev_rank, r.key) < (rec.0, rec.1, rec.2) {
                    rec.0 = clen;
                    rec.1 = r.rev_rank;
                    rec.2 = r.key;
                }
                if (-(clen as i32), r.rev_rank, r.key) < (-(rec.3 as i32), rec.4, rec.5) {
                    rec.3 = clen;
                    rec.4 = r.rev_rank;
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

    let (jp_ch, _) = load_opencc_table(&fetched["opencc_jp_variants"])?;
    let jp_shinjitai: HashSet<char> =
        crate::chinese::strict_jp_shinjitai_chars(&jp_ch, &st_ch, &ts_ch)
            .into_iter()
            .filter_map(char::from_u32)
            .collect();

    let s2t_chars: Vec<(u32, u32)> = st_ch.into_iter().collect();
    let t2s_chars: Vec<(u32, u32)> = ts_ch.into_iter().collect();
    let s2t_phrases: Vec<(String, String)> = st_ph.into_iter().collect();
    let t2s_phrases: Vec<(String, String)> = ts_ph.into_iter().collect();

    let mut trad_only = strict_trad_only_chars(&s2t_chars, &t2s_chars);
    trad_only.extend(jp_shinjitai);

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
    fn expand_protects_short_codes_rangma_symbols_and_filters_zg_mojibake() {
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
            // 让码: `人` has 1-key `w`, sits at wbx_rank=1 on `wwww` behind `众人`
            ("w".to_string(), "人".to_string(), 0),
            ("wwww".to_string(), "众人".to_string(), 0),
            ("wwww".to_string(), "人".to_string(), 1),
            // Canonical REVX full_code check: `肉` is rank 0 at `mwwi`, rank 1 at `jsmw` behind `果肉`
            ("mwwi".to_string(), "肉".to_string(), 0),
            ("jsmw".to_string(), "果肉".to_string(), 0),
            ("jsmw".to_string(), "肉".to_string(), 1),
            ("rhk".to_string(), "牛".to_string(), 0),
            ("dmjd".to_string(), "面".to_string(), 0),
            // GBK mojibake `鏄` tagged "zg" must never overtake `鲁`
            ("qgjf".to_string(), "鲁".to_string(), 0),
            ("qgjf".to_string(), "鏄".to_string(), 1),
            // Wubi symbol bucket must remain ahead of added Han phrases
            ("yttu".to_string(), "←".to_string(), 0),
            ("yttu".to_string(), "↑".to_string(), 1),
            ("yk".to_string(), "文".to_string(), 0),
            ("tt".to_string(), "竹".to_string(), 0),
            ("uk".to_string(), "立".to_string(), 0),
        ];
        let jieba_freq = HashMap::from([
            ("一".to_string(), 100_000),
            ("人".to_string(), 313_209),
            ("众人".to_string(), 9_329),
            ("肉".to_string(), 6_683),
            ("果肉".to_string(), 67),
            ("牛肉面".to_string(), 200),
            ("鲁".to_string(), 1_594),
            ("鏄".to_string(), 4_025),
            ("笍".to_string(), 9),
            ("忉".to_string(), 20),
            ("还是".to_string(), 9_922),
            ("不是".to_string(), 46_856),
            ("文竹立".to_string(), 5_000),
        ]);
        let jieba_pos = HashMap::from([
            ("还是".to_string(), "c".to_string()),
            ("不是".to_string(), "c".to_string()),
            ("鏄".to_string(), "zg".to_string()),
            ("笍".to_string(), "zg".to_string()),
            ("肉".to_string(), "n".to_string()),
            ("鲁".to_string(), "nr".to_string()),
            ("文竹立".to_string(), "n".to_string()),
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
                .filter(|r| r.code == code)
                .map(|r| (r.rank, r.word.clone()))
                .collect();
            rows.sort_by_key(|(r, _)| *r);
            rows.into_iter().map(|(_, w)| w).collect()
        };

        // 1-key and 3-key short codes 100% untouched
        assert_eq!(at("g"), vec!["一"]);
        assert_eq!(at("nvt"), vec!["惱", "忉"]);
        // 4-key modern phrases beat archaic/mojibake incumbents
        assert_eq!(at("tmwy"), vec!["微信", "笍"]);
        assert_eq!(at("gijg"), vec!["不是", "还是"]);
        // 让码 preserved: yielded single chars do not overtake wbx_rank=0 phrases
        assert_eq!(at("wwww"), vec!["众人", "人"]);
        assert_eq!(at("jsmw"), vec!["果肉", "肉"]);
        // "zg" mojibake single char does not hijack `鲁` and gets 0 score_norm
        assert_eq!(at("qgjf"), vec!["鲁", "鏄"]);
        let mojibake_entry = expanded.iter().find(|r| r.word == "鏄").unwrap();
        assert_eq!(mojibake_entry.score_norm, 0.0);
        // Symbol bucket preserved ahead of newly added Han phrase
        let yttu = at("yttu");
        assert_eq!(&yttu[..2], &["←", "↑"]);

        // Pack into SBWB v1 and verify canonical REVX full_code + encode_phrase consistency!
        let (blob, _) = expand_and_pack_wb86_dict(&base, &inputs, &[], &[], &[], &[]).unwrap();
        let mut dict = sebtype_wubi::WubiDict::new();
        assert!(dict.open_buffer(blob));
        assert_eq!(dict.lookup_reverse("肉").unwrap().full_code, "mwwi");
        let nrm_code = dict.encode_phrase("牛肉面");
        assert_eq!(nrm_code, "rmdm");
        assert!(dict
            .lookup_exact(&nrm_code, 8)
            .iter()
            .any(|m| m.text == "牛肉面"));
    }

    #[test]
    fn load_modern_phrases_fails_fast_on_invalid_or_duplicate_rows() {
        let dir =
            std::env::temp_dir().join(format!("sebtype-wubi-modern-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let trad_only = HashSet::from(['國']);

        let bad_dup = dir.join("dup.tsv");
        fs::write(&bad_dup, "微信\t1\n微信\t2\n").unwrap();
        assert!(load_modern_phrases(&bad_dup, &trad_only)
            .unwrap_err()
            .contains("duplicate"));

        let bad_cols = dir.join("cols.tsv");
        fs::write(&bad_cols, "微信\t1\textra\n").unwrap();
        assert!(load_modern_phrases(&bad_cols, &trad_only).is_err());

        let bad_trad = dir.join("trad.tsv");
        fs::write(&bad_trad, "中國\t1\n").unwrap();
        assert!(load_modern_phrases(&bad_trad, &trad_only)
            .unwrap_err()
            .contains("Traditional-only"));

        let bad_non_han = dir.join("nonhan.tsv");
        fs::write(&bad_non_han, "AI模型\t1\n").unwrap();
        assert!(load_modern_phrases(&bad_non_han, &trad_only).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn checked_in_wb86_dict_preserves_canonical_revx_and_phrase_encoding() {
        let dict_path = repo_root().join("data/wubi/wb86.dict");
        let mut dict = sebtype_wubi::WubiDict::new();
        assert!(dict.open_file(&dict_path, 0, 0));
        assert!(dict.verify_checksum());

        // Canonical wbx.txt REVX full_code entries (must never drift across 4-key reranking)
        assert_eq!(dict.lookup_reverse("肉").unwrap().full_code, "mwwi");
        assert_eq!(dict.lookup_reverse("重").unwrap().full_code, "tgjf");
        assert_eq!(dict.lookup_reverse("凹").unwrap().full_code, "mmgd");
        assert_eq!(dict.lookup_reverse("傲").unwrap().full_code, "wgqt");

        // Newly added phrases must agree with runtime WubiDict::encode_phrase
        for phrase in [
            "牛肉面",
            "鱼香肉丝",
            "回锅肉",
            "东坡肉",
            "蒜泥白肉",
            "微信",
            "支付宝",
            "人工智能",
            "大模型",
        ] {
            let code = dict.encode_phrase(phrase);
            assert_eq!(code.len(), 4, "bad encoded code for {phrase}: {code:?}");
            assert!(
                dict.lookup_exact(&code, 32)
                    .iter()
                    .any(|m| m.text == phrase),
                "runtime encode_phrase({phrase:?}) -> {code:?} not found in lookup_exact"
            );
        }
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

    #[test]
    fn unique_4key_autocommit_protected_from_uncurated_additions_only() {
        let base = vec![
            // Protected unique 4-key code: `我们` (jf >= 100, non-trad, non-zg)
            ("trwu".to_string(), "我们".to_string(), 0),
            ("tr".to_string(), "箝".to_string(), 0),
            ("wu".to_string(), "位".to_string(), 0),
            // Protected unique 4-key code that receives a curated phrase (`gijg`: `还是` + curated `不是`)
            ("gijg".to_string(), "还是".to_string(), 0),
            ("gi".to_string(), "不".to_string(), 0),
            ("jg".to_string(), "是".to_string(), 0),
            // Unprotected unique 4-key code: rare incumbent (jf < 100)
            ("abcd".to_string(), "冷词".to_string(), 0),
            ("ab".to_string(), "甲".to_string(), 0),
            ("cd".to_string(), "乙".to_string(), 0),
            // Unprotected unique 4-key code: `zg` single char (`笍`)
            ("tmwy".to_string(), "笍".to_string(), 0),
            ("tm".to_string(), "射".to_string(), 0),
            ("wy".to_string(), "住".to_string(), 0),
        ];

        let jieba_freq = HashMap::from([
            ("我们".to_string(), 98_740),
            ("箝位".to_string(), 500),
            ("还是".to_string(), 9_922),
            ("不是".to_string(), 46_856),
            ("冷词".to_string(), 10),
            ("甲乙".to_string(), 200),
            ("笍".to_string(), 9),
            ("射住".to_string(), 200),
        ]);
        let jieba_pos = HashMap::from([("笍".to_string(), "zg".to_string())]);
        let thuocl_norm = HashMap::new();
        let reading_overrides = HashSet::new();
        let modern_tiers = HashMap::from([("不是".to_string(), 1u8)]);
        let trad_only = HashSet::new();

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
                .filter(|r| r.code == code)
                .map(|r| (r.rank, r.word.clone()))
                .collect();
            rows.sort_by_key(|(r, _)| *r);
            rows.into_iter().map(|(_, w)| w).collect()
        };

        // Protected unique 4-key code drops uncurated `箝位`
        assert_eq!(at("trwu"), vec!["我们"]);
        // Curated `不是` is still allowed onto protected `gijg`
        assert_eq!(at("gijg"), vec!["不是", "还是"]);
        // Low-frequency incumbent (< 100) still accepts uncurated phrases
        assert_eq!(at("abcd"), vec!["甲乙", "冷词"]);
        // `zg` mojibake incumbent still accepts uncurated phrases
        assert_eq!(at("tmwy"), vec!["射住", "笍"]);
    }

    #[test]
    fn shinjitai_and_trad_only_demoted_and_self_mapping_preserved() {
        // Self-mapping TSCharacters entries (`覆 -> 覆`, `藉 -> 藉`) must NOT be marked trad_only
        let s2t = vec![('专' as u32, '專' as u32), ('规' as u32, '規' as u32)];
        let t2s = vec![
            ('專' as u32, '专' as u32),
            ('規' as u32, '规' as u32),
            ('覆' as u32, '覆' as u32),
            ('藉' as u32, '藉' as u32),
        ];
        let trad = strict_trad_only_chars(&s2t, &t2s);
        assert!(trad.contains(&'專'));
        assert!(trad.contains(&'規'));
        assert!(!trad.contains(&'覆'));
        assert!(!trad.contains(&'藉'));

        // Shinjitai `専` as sole wbx_rank=0 incumbent on `gmfu` must not block Simplified phrases,
        // must rank behind Simplified entries on 4-key codes, and must omit han_bonus in ENTR.freq.
        let base = vec![
            ("gmfu".to_string(), "専".to_string(), 0),
            ("gm".to_string(), "瑞".to_string(), 0),
            ("fu".to_string(), "幸".to_string(), 0),
            ("ahnq".to_string(), "覧".to_string(), 0),
            ("ahnq".to_string(), "鋻".to_string(), 1),
            ("fwh".to_string(), "規".to_string(), 0),
            ("fwm".to_string(), "规".to_string(), 0),
            ("fwm".to_string(), "規".to_string(), 1),
        ];
        let jieba_freq = HashMap::from([
            ("専".to_string(), 500),
            ("瑞幸".to_string(), 300),
            ("规".to_string(), 100),
        ]);
        let jieba_pos = HashMap::new();
        let thuocl_norm = HashMap::new();
        let reading_overrides = HashSet::new();
        let modern_tiers = HashMap::new();
        let non_simp = HashSet::from(['専', '覧', '規']);

        let inputs = ExpansionInputs {
            jieba_freq: &jieba_freq,
            jieba_pos: &jieba_pos,
            thuocl_norm: &thuocl_norm,
            reading_overrides: &reading_overrides,
            modern_tiers: &modern_tiers,
            trad_only: &non_simp,
        };

        let expanded = expand_and_rank_entries(&base, &inputs);
        let at = |code: &str| -> Vec<String> {
            let mut rows: Vec<(u32, String)> = expanded
                .iter()
                .filter(|r| r.code == code)
                .map(|r| (r.rank, r.word.clone()))
                .collect();
            rows.sort_by_key(|(r, _)| *r);
            rows.into_iter().map(|(_, w)| w).collect()
        };

        assert_eq!(at("gmfu"), vec!["瑞幸", "専"]);
        assert_eq!(at("ahnq"), vec!["鋻", "覧"]);
        assert_eq!(at("fwm"), vec!["规", "規"]);

        let (blob, _) = expand_and_pack_wb86_dict(&base, &inputs, &[], &[], &[], &[]).unwrap();
        let mut dict = sebtype_wubi::WubiDict::new();
        assert!(dict.open_buffer(blob));
        let gui_simp = dict.lookup_exact("fwm", 4)[0].freq;
        let gui_trad = dict.lookup_exact("fwh", 4)[0].freq;
        assert!(
            gui_trad < 4000 && gui_trad < gui_simp,
            "expected demoted trad/shinjitai freq < 4000 and < simplified, got trad={gui_trad} simp={gui_simp}"
        );
        assert_eq!(dict.lookup_prefix("fw", 4)[0].text, "规");
    }
}
