//! Binary SBZH `zh.dict` reading and 2..4-char word unigram loader (shared by `zh_score` and `zh_tools`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

pub struct ZhDictMeta {
    pub char_reads: HashMap<char, HashSet<String>>,
    pub words: HashMap<String, f64>,
}

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

fn read_i16_le(data: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([data[off], data[off + 1]])
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

pub fn load_zh_dict_meta(path: &Path) -> Option<ZhDictMeta> {
    let data = fs::read(path).ok()?;
    if data.len() < 24 || &data[0..4] != b"SBZH" {
        return None;
    }
    let nsec = read_u32_le(&data, 20) as usize;
    let mut secs: HashMap<[u8; 4], (usize, usize, usize)> = HashMap::new();
    for i in 0..nsec {
        let base = 24 + i * 16;
        if base + 16 > data.len() {
            return None;
        }
        let tag: [u8; 4] = data[base..base + 4].try_into().ok()?;
        let off = read_u32_le(&data, base + 4) as usize;
        let sz = read_u32_le(&data, base + 8) as usize;
        let cnt = read_u32_le(&data, base + 12) as usize;
        secs.insert(tag, (off, sz, cnt));
    }
    let &(soff, _, scnt) = secs.get(b"SYLB")?;
    let &(coff, _, _) = secs.get(b"CHAR")?;
    let &(woff, _, _) = secs.get(b"WORD")?;

    let mut syls = Vec::with_capacity(scnt);
    for i in 0..scnt {
        let base = soff + i * 12;
        let slen = data[base + 8] as usize;
        let s = std::str::from_utf8(&data[base..base + slen]).ok()?;
        syls.push(s.to_owned());
    }

    let char_cnt = read_u32_le(&data, coff) as usize;
    let read_cnt = read_u32_le(&data, coff + 4) as usize;
    let cps_off = coff + 16;
    let roffs_off = cps_off + char_cnt * 4;
    let rsyls_off = roffs_off + (char_cnt + 1) * 4;

    let mut chars = Vec::with_capacity(char_cnt);
    for i in 0..char_cnt {
        let cp = read_u32_le(&data, cps_off + i * 4);
        chars.push(char::from_u32(cp)?);
    }
    let mut roffs = Vec::with_capacity(char_cnt + 1);
    for i in 0..=char_cnt {
        roffs.push(read_u32_le(&data, roffs_off + i * 4) as usize);
    }
    let mut rsyls = Vec::with_capacity(read_cnt);
    for i in 0..read_cnt {
        rsyls.push(read_u16_le(&data, rsyls_off + i * 2) as usize);
    }

    let mut char_reads: HashMap<char, HashSet<String>> = HashMap::with_capacity(char_cnt);
    for i in 0..char_cnt {
        let mut set = HashSet::new();
        for &syl_idx in &rsyls[roffs[i]..roffs[i + 1]] {
            set.insert(syls[syl_idx].clone());
        }
        char_reads.insert(chars[i], set);
    }

    let word_cnt = read_u32_le(&data, woff) as usize;
    let total_chars = read_u32_le(&data, woff + 4) as usize;
    let meta_off = woff + 16;
    let ch_off = meta_off + word_cnt * 8;
    let mut ch_ids = Vec::with_capacity(total_chars);
    for i in 0..total_chars {
        ch_ids.push(read_u16_le(&data, ch_off + i * 2) as usize);
    }

    let mut words: HashMap<String, f64> = HashMap::new();
    for i in 0..word_cnt {
        let base = meta_off + i * 8;
        let co = read_u32_le(&data, base) as usize;
        let cl = read_u16_le(&data, base + 4) as usize;
        let q8 = read_i16_le(&data, base + 6);
        if (2..=4).contains(&cl) {
            let mut w = String::with_capacity(cl * 3);
            for j in 0..cl {
                w.push(chars[ch_ids[co + j]]);
            }
            let u = q8 as f64 / 256.0;
            words
                .entry(w)
                .and_modify(|prev| {
                    if u > *prev {
                        *prev = u;
                    }
                })
                .or_insert(u);
        }
    }

    Some(ZhDictMeta { char_reads, words })
}

/// True iff `keys` can be partitioned into valid `zh.dict` readings for each char of `target`.
pub fn can_spell_exact(
    target: &str,
    keys: &str,
    char_reads: &HashMap<char, HashSet<String>>,
) -> bool {
    let target_chars: Vec<char> = target.chars().collect();
    let n = target_chars.len();
    let mut memo: HashMap<(usize, usize), bool> = HashMap::new();

    fn dfs(
        ci: usize,
        ki: usize,
        target_chars: &[char],
        keys: &str,
        char_reads: &HashMap<char, HashSet<String>>,
        memo: &mut HashMap<(usize, usize), bool>,
    ) -> bool {
        if ci == target_chars.len() {
            return ki == keys.len();
        }
        if let Some(&v) = memo.get(&(ci, ki)) {
            return v;
        }
        let Some(allowed) = char_reads.get(&target_chars[ci]) else {
            memo.insert((ci, ki), false);
            return false;
        };
        let rest = &keys[ki..];
        for rd in allowed {
            if rest.starts_with(rd.as_str())
                && dfs(ci + 1, ki + rd.len(), target_chars, keys, char_reads, memo)
            {
                memo.insert((ci, ki), true);
                return true;
            }
            if rd == "lve"
                && rest.starts_with("lue")
                && dfs(ci + 1, ki + 3, target_chars, keys, char_reads, memo)
            {
                memo.insert((ci, ki), true);
                return true;
            }
            if rd == "nve"
                && rest.starts_with("nue")
                && dfs(ci + 1, ki + 3, target_chars, keys, char_reads, memo)
            {
                memo.insert((ci, ki), true);
                return true;
            }
        }
        memo.insert((ci, ki), false);
        false
    }

    let _ = n;
    dfs(0, 0, &target_chars, keys, char_reads, &mut memo)
}
