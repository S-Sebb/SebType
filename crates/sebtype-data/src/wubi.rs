//! Builds SebType's openly licensed Wubi 86 binary lexicon (`wb86.dict`, SBWB v1) — zero GPL.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::util::{
    align8, crc32, default_home_cache, expand_tilde, extract_zst_tar_member, fetch_source,
    load_opencc_table, pack_conv_section, repo_root, sha256_bytes, SourceSpec,
};

const LIBIME_TABLE_VER: &str = "20240108";
const OPENCC_VERSION: &str = "1.1.9";

pub const FLAG_SINGLE_CHAR: u8 = 1 << 0;
pub const FLAG_PHRASE: u8 = 1 << 1;
pub const FLAG_SYMBOL: u8 = 1 << 2;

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
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let mut freqs: HashMap<String, i64> = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(w), Some(cnt_s)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(cnt) = cnt_s.parse::<i64>() else {
            continue;
        };
        if cnt > 0 {
            let cur = freqs.entry(w.to_string()).or_insert(0);
            if cnt > *cur {
                *cur = cnt;
            }
        }
    }
    Ok(freqs)
}

#[derive(Clone, Debug)]
pub struct WubiStats {
    pub entries: usize,
    pub unique_texts: usize,
    pub string_pool_bytes: usize,
    pub s2t_chars: usize,
    pub s2t_phrases: usize,
    pub t2s_chars: usize,
    pub t2s_phrases: usize,
}

/// Packs Wubi entries, reverse index, and OpenCC CONV into SBWB v1 binary.
pub fn pack_wb86_dict(
    entries: &[(String, String, u32)],
    jieba_freq: &HashMap<String, i64>,
    s2t_chars: &[(u32, u32)],
    t2s_chars: &[(u32, u32)],
    s2t_phrases: &[(String, String)],
    t2s_phrases: &[(String, String)],
) -> Result<(Vec<u8>, WubiStats), String> {
    let mut max_log_j = jieba_freq
        .values()
        .map(|&v| (v as f64).ln_1p())
        .fold(0.0f64, f64::max);
    if max_log_j == 0.0 {
        max_log_j = 1.0;
    }

    struct Prepared<'a> {
        key: u32,
        rank: u32,
        code_len: usize,
        word: &'a str,
        freq: u16,
        flags: u8,
    }

    let mut prepared: Vec<Prepared<'_>> = Vec::with_capacity(entries.len());
    for (code, word, rank) in entries {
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

        let jf = jieba_freq.get(word.as_str()).copied().unwrap_or(0);
        let j_score = if jf > 0 {
            (((jf as f64).ln_1p() / max_log_j) * 56000.0).round_ties_even() as i64
        } else {
            0
        };
        let han_bonus: i64 = if han { 4000 } else { 0 };
        let rank_bonus: i64 = (1500 - (*rank as i64) * 150).max(0);
        let short_bonus: i64 = if han {
            (4 - code.len() as i64) * 600
        } else {
            0
        };
        let freq = (j_score + han_bonus + rank_bonus + short_bonus).clamp(1, 65535) as u16;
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
    file_bytes: usize,
    sha256: &str,
    stats: &WubiStats,
) -> Result<(), String> {
    let mut lines = vec![
        "SebType Wubi 86 binary lexicon (wb86.dict, SBWB v1) — Build Manifest".to_string(),
        "=====================================================================".to_string(),
        String::new(),
        "Zero-GPL open data sources (all pinned and SHA-256 verified):".to_string(),
    ];
    for s in SOURCES {
        lines.push(format!("- {}", s.desc));
        lines.push(format!("  License: {}", s.license));
        lines.push(format!("  URL:     {}", s.url));
        lines.push(format!("  SHA-256: {}", s.sha256));
    }
    let file_mb = format!("{:.2} MB", file_bytes as f64 / (1024.0 * 1024.0));
    lines.push(String::new());
    lines.push("Build summary:".to_string());
    lines.push(format!("  file_bytes: {file_bytes}"));
    lines.push(format!("  file_mb: {file_mb}"));
    lines.push(format!("  sha256: {sha256}"));
    lines.push(format!("  entries: {}", stats.entries));
    lines.push(format!("  unique_texts: {}", stats.unique_texts));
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
    let apache_text = read_trim(&root.join("LICENSE-SebType"))?;
    let lgpl21_text = read_trim(&fetched["lgpl_2_1"])?;
    let lgpl30_text = read_trim(&fetched["lgpl_3_0"])?;
    let gpl30_text = read_trim(&fetched["gpl_3_0"])?;

    let lic = format!(
        "SebType wb86.dict License Notice
================================

The compiled Wubi 86 binary lexicon `wb86.dict` is distributed under the
GNU Lesser General Public License v3.0 or later (LGPL-3.0-or-later).

It contains strictly zero GPL-only or AGPL-licensed material. It is compiled
from the following openly licensed upstream works (see SOURCE.txt for exact
pinned versions and SHA-256 checksums):

- fcitx/libime table-{LIBIME_TABLE_VER}.tar.zst (wbx.txt) — LGPL-2.1-or-later
  Copyright 2002-2005 Yuking <yuking_net@sohu.com>
  Copyright 2014-2026 Weng Xuetian / CSSlayer <wengxt@gmail.com>
  (Used under LGPL-3.0-or-later per the \"or any later version\" clause.)
- jieba dict.txt — MIT License (Copyright (c) 2013 Sun Junyi)
- OpenCC {OPENCC_VERSION} dictionaries — Apache License 2.0 (Copyright Carbo Kuo)

========================================================================
1. jieba — MIT License (verbatim)
========================================================================

{mit_jieba}

========================================================================
2. OpenCC {OPENCC_VERSION} — Apache License 2.0
========================================================================

{apache_text}

========================================================================
3. GNU Lesser General Public License v3.0 (distribution terms for wb86.dict)
========================================================================

{lgpl30_text}

========================================================================
4. GNU General Public License v3.0 (incorporated by reference in LGPL-3.0)
========================================================================

{gpl30_text}

========================================================================
5. fcitx/libime (wbx.txt) — GNU Lesser General Public License 2.1 or later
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
    let entries = parse_wbx(&wbx_text)?;
    let jieba_freq = load_jieba(&fetched["jieba"])?;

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

    let (data, stats) = pack_wb86_dict(
        &entries,
        &jieba_freq,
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
    write_manifests(out_dir, &fetched, data.len(), &digest, &stats)?;

    let mb = data.len() as f64 / (1024.0 * 1024.0);
    println!(
        "Built {} ({mb:.2} MB, sha256={}...)",
        out_path.display(),
        &digest[..16]
    );
    println!("  entries: {}", stats.entries);
    println!("  unique_texts: {}", stats.unique_texts);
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
