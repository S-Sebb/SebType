//! Binary SBZH `zh.dict` reading and 2..4-char word unigram loader (shared by `zh_score` and `zh_tools`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

pub struct ZhDictMeta {
    pub char_reads: HashMap<char, HashSet<String>>,
    pub words: HashMap<String, f64>,
    pub all_words: HashSet<String>,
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
    let mut all_words: HashSet<String> = HashSet::with_capacity(word_cnt);
    for i in 0..word_cnt {
        let base = meta_off + i * 8;
        let co = read_u32_le(&data, base) as usize;
        let cl = read_u16_le(&data, base + 4) as usize;
        let q8 = read_i16_le(&data, base + 6);
        let mut w = String::with_capacity(cl * 3);
        for j in 0..cl {
            w.push(chars[ch_ids[co + j]]);
        }
        if (2..=4).contains(&cl) {
            let u = q8 as f64 / 256.0;
            words
                .entry(w.clone())
                .and_modify(|prev| {
                    if u > *prev {
                        *prev = u;
                    }
                })
                .or_insert(u);
        }
        all_words.insert(w);
    }

    Some(ZhDictMeta {
        char_reads,
        words,
        all_words,
    })
}

/// True iff `keys` can be partitioned into valid `zh.dict` readings for each char of `target`.
pub fn can_spell_exact(
    target: &str,
    keys: &str,
    char_reads: &HashMap<char, HashSet<String>>,
) -> bool {
    let target_chars: Vec<char> = target.chars().collect();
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

    dfs(0, 0, &target_chars, keys, char_reads, &mut memo)
}

/// True iff a prefix of `keys` can be partitioned into valid `zh.dict` readings for `target`.
/// Used to distinguish legitimate exact partial candidates from misreads/speculative typo guesses.
pub fn can_spell_exact_prefix(
    target: &str,
    keys: &str,
    char_reads: &HashMap<char, HashSet<String>>,
) -> bool {
    let target_chars: Vec<char> = target.chars().collect();
    if target_chars.is_empty() {
        return false;
    }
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
            return ki <= keys.len();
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

    dfs(0, 0, &target_chars, keys, char_reads, &mut memo)
}

const FUZZY_INITS: &[(&str, &str)] = &[
    ("zh", "z"),
    ("ch", "c"),
    ("sh", "s"),
    ("l", "n"),
    ("f", "h"),
    ("r", "l"),
    ("k", "g"),
];
const FUZZY_FINALS: &[(&str, &str)] = &[
    ("ang", "an"),
    ("eng", "en"),
    ("ing", "in"),
    ("iang", "ian"),
    ("uang", "uan"),
];

fn fuzzy_variants(rd: &str) -> Vec<String> {
    let mut init_set = Vec::with_capacity(4);
    init_set.push(rd.to_owned());
    for &(a, b) in FUZZY_INITS {
        if let Some(rest) = rd.strip_prefix(a) {
            let v = format!("{}{}", b, rest);
            if !init_set.contains(&v) {
                init_set.push(v);
            }
        } else if let Some(rest) = rd.strip_prefix(b) {
            if !(matches!(b, "z" | "c" | "s") && rest.starts_with('h')) {
                let v = format!("{}{}", a, rest);
                if !init_set.contains(&v) {
                    init_set.push(v);
                }
            }
        }
    }
    let mut out = init_set.clone();
    for r in &init_set {
        for &(a, b) in FUZZY_FINALS {
            if let Some(stem) = r.strip_suffix(a) {
                let v = format!("{}{}", stem, b);
                if !out.contains(&v) {
                    out.push(v);
                }
            } else if let Some(stem) = r.strip_suffix(b) {
                if !r.ends_with(&format!("{}g", b)) {
                    let v = format!("{}{}", stem, a);
                    if !out.contains(&v) {
                        out.push(v);
                    }
                }
            }
        }
    }
    out
}

/// True iff `keys` can be partitioned into fuzzy-equivalent readings (any of the 12 fuzzy pairs)
/// for each char of `target`.
pub fn can_spell_fuzzy(
    target: &str,
    keys: &str,
    char_reads: &HashMap<char, HashSet<String>>,
) -> bool {
    let target_chars: Vec<char> = target.chars().collect();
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
            for v in fuzzy_variants(rd) {
                if rest.starts_with(v.as_str())
                    && dfs(ci + 1, ki + v.len(), target_chars, keys, char_reads, memo)
                {
                    memo.insert((ci, ki), true);
                    return true;
                }
            }
        }
        memo.insert((ci, ki), false);
        false
    }

    dfs(0, 0, &target_chars, keys, char_reads, &mut memo)
}

/// True iff `keys` is a valid mixed full + abbreviated pinyin spelling for `target`
/// (each char consumes a non-empty prefix of one of its `zh.dict` readings).
pub fn can_spell_mixed_abbr(
    target: &str,
    keys: &str,
    char_reads: &HashMap<char, HashSet<String>>,
) -> bool {
    let target_chars: Vec<char> = target.chars().collect();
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
            let max_len = rd.len().min(rest.len());
            for take in (1..=max_len).rev() {
                if rest.as_bytes()[..take] == rd.as_bytes()[..take]
                    && dfs(ci + 1, ki + take, target_chars, keys, char_reads, memo)
                {
                    memo.insert((ci, ki), true);
                    return true;
                }
            }
        }
        memo.insert((ci, ki), false);
        false
    }

    dfs(0, 0, &target_chars, keys, char_reads, &mut memo)
}
