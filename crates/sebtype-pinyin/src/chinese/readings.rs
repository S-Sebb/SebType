//! Character reading lookup, adjacent-swap canonicalization, fuzzy-variant expansion,
//! and phonetic edit-distance matching for Chinese LM candidate verification.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, OnceLock};

use sebtype_core::{fuzzy, Engine};

use super::types::{MatchResult, Variant, RARE_READING_PENALTY_THRESHOLD};
use crate::dict::PinyinDict;

pub(super) const CANONICAL_SYLLABLES: &str =
    "a ai an ang ao ba bai ban bang bao bei ben beng bi bian biao bie bin bing bo bu ca cai can cang cao ce cen \
     ceng cha chai chan chang chao che chen cheng chi chong chou chu chua chuai chuan chuang chui chun chuo ci \
     cong cou cu cuan cui cun cuo da dai dan dang dao de dei den deng di dia dian diao die ding diu dong dou du \
     duan dui dun duo e ei en eng er fa fan fang fei fen feng fiao fo fou fu ga gai gan gang gao ge gei gen geng \
     gong gou gu gua guai guan guang gui gun guo ha hai han hang hao he hei hen heng hm hng hong hou hu hua huai \
     huan huang hui hun huo ji jia jian jiang jiao jie jin jing jiong jiu ju juan jue jun ka kai kan kang kao ke \
     kei ken keng kong kou ku kua kuai kuan kuang kui kun kuo la lai lan lang lao le lei leng li lia lian liang \
     liao lie lin ling liu lo long lou lu luan lue lun luo lv lve ma mai man mang mao me mei men meng mi mian \
     miao mie min ming miu mo mou mu na nai nan nang nao ne nei nen neng ng ni nian niang niao nie nin ning niu \
     nong nou nu nuan nue nun nuo nv nve o ou pa pai pan pang pao pei pen peng pi pian piao pie pin ping po pou \
     pu qi qia qian qiang qiao qie qin qing qiong qiu qu quan que qun ran rang rao re ren reng ri rong rou ru \
     rua ruan rui run ruo sa sai san sang sao se sen seng sha shai shan shang shao she shei shen sheng shi shou \
     shu shua shuai shuan shuang shui shun shuo si song sou su suan sui sun suo ta tai tan tang tao te tei teng \
     ti tian tiao tie ting tong tou tu tuan tui tun tuo wa wai wan wang wei wen weng wo wu xi xia xian xiang xiao \
     xie xin xing xiong xiu xu xuan xue xun ya yan yang yao ye yi yin ying yo yong you yu yuan yue yun za zai zan \
     zang zao ze zei zen zeng zha zhai zhan zhang zhao zhe zhei zhen zheng zhi zhong zhou zhu zhua zhuai zhuan \
     zhuang zhui zhun zhuo zi zong zou zu zuan zui zun zuo";

pub(super) fn is_canonical_syllable(s: &str) -> bool {
    static SORTED: OnceLock<Vec<&'static str>> = OnceLock::new();
    let table = SORTED.get_or_init(|| {
        let mut v: Vec<&'static str> = CANONICAL_SYLLABLES.split(' ').collect();
        v.sort_unstable();
        v
    });
    table.binary_search(&s).is_ok()
}

/// Normalizes `j/q/x/y + v` (and UTF-8 `ü`) to `j/q/x/y + u`, matching `dict/mod.rs`.
/// Never crosses an explicit `'` boundary.
pub(super) fn normalize_jqxy_v(s: &str) -> String {
    let b = s.as_bytes();
    let mut norm = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if i + 1 < b.len() && b[i] == 0xc3 && b[i + 1] == 0xbc {
            norm.push(b'v');
            i += 2;
        } else {
            norm.push(b[i]);
            i += 1;
        }
    }
    for j in 1..norm.len() {
        if norm[j] == b'v' && matches!(norm[j - 1], b'j' | b'q' | b'x' | b'y') {
            norm[j] = b'u';
        }
    }
    String::from_utf8(norm).unwrap_or_default()
}

/// Bitmask of all exact canonical full-syllable counts (`1..=63`) that cover `input`,
/// respecting apostrophes `'` as mandatory syllable boundaries.
pub(super) fn exact_syllable_counts(input: &str) -> u64 {
    let normalized = normalize_jqxy_v(input);
    let mut total_mask = 1u64;
    let mut any_chunk = false;
    for chunk in normalized.split('\'').filter(|c| !c.is_empty()) {
        any_chunk = true;
        if !chunk.bytes().all(|b| b.is_ascii_lowercase()) {
            return 0;
        }
        let len = chunk.len();
        let mut dp = vec![0u64; len + 1];
        dp[0] = 1u64;
        for pos in 0..len {
            let m = dp[pos];
            if m == 0 {
                continue;
            }
            for l in 1..=6.min(len - pos) {
                let sub = &chunk[pos..pos + l];
                // Exclude nasal interjections (`ng`, `hm`, `hng`) from splitting longer chunks
                // (e.g. `yang` must never split into `ya` + `ng`); they only match standalone.
                if l < len && matches!(sub, "ng" | "hm" | "hng") {
                    continue;
                }
                if is_canonical_syllable(sub) {
                    dp[pos + l] |= m << 1;
                }
            }
        }
        let chunk_mask = dp[len];
        if chunk_mask == 0 {
            return 0;
        }
        let mut next_mask = 0u64;
        let mut cm = chunk_mask;
        while cm != 0 {
            let k = cm.trailing_zeros();
            cm &= cm - 1;
            if let Some(shifted) = total_mask.checked_shl(k) {
                next_mask |= shifted;
            }
        }
        total_mask = next_mask;
        if total_mask == 0 {
            return 0;
        }
    }
    if !any_chunk {
        return 0;
    }
    total_mask & !1u64
}

/// Verifies that `preedit_active` (space/apostrophe-separated Pinyin syllables) is an exact
/// canonical full-syllable parse of `active_input` (ASCII letters with optional `'` boundaries)
/// with `char_count` syllables, never crossing an explicit `'` boundary and rejecting internal
/// nasal interjections (`ng`, `hm`, `hng`) inside multi-syllable chunks.
pub(super) fn preedit_matches_exact_input(
    preedit_active: &str,
    active_input: &str,
    char_count: usize,
) -> bool {
    let psyls: Vec<String> = super::types::syllable_list(preedit_active)
        .into_iter()
        .map(|s| normalize_jqxy_v(&s))
        .collect();
    if psyls.len() != char_count || char_count == 0 {
        return false;
    }
    let normalized_input = normalize_jqxy_v(active_input);
    let mut si = 0usize;
    let mut any_chunk = false;
    for chunk in normalized_input.split('\'').filter(|c| !c.is_empty()) {
        any_chunk = true;
        let mut pos = 0usize;
        while pos < chunk.len() {
            let Some(syl) = psyls.get(si) else {
                return false;
            };
            if !is_canonical_syllable(syl) || !chunk[pos..].starts_with(syl.as_str()) {
                return false;
            }
            if syl.len() < chunk.len() && matches!(syl.as_str(), "ng" | "hm" | "hng") {
                return false;
            }
            pos += syl.len();
            si += 1;
        }
    }
    any_chunk && si == psyls.len()
}

/// Verifies that `preedit_active` (Pinyin syllables) is an exact canonical full-syllable parse
/// matching 9-key `active_input` (digits `'2'..='9'` with optional `'` boundaries) with
/// `char_count` syllables, rejecting abbreviations (`z g` on `94`), `PartialLast`, and internal
/// nasal interjections.
pub(super) fn preedit_matches_exact_nine_key(
    preedit_active: &str,
    active_input: &str,
    char_count: usize,
) -> bool {
    let psyls = super::types::syllable_list(preedit_active);
    if psyls.len() != char_count || char_count == 0 {
        return false;
    }
    let mut si = 0usize;
    let mut any_chunk = false;
    for chunk in active_input.split('\'').filter(|c| !c.is_empty()) {
        any_chunk = true;
        let mut pos = 0usize;
        while pos < chunk.len() {
            let Some(syl) = psyls.get(si) else {
                return false;
            };
            if !is_canonical_syllable(syl) {
                return false;
            }
            if syl.len() < chunk.len() && matches!(syl.as_str(), "ng" | "hm" | "hng") {
                return false;
            }
            let digits = crate::dict::to_nine_key_digits(syl);
            if digits.len() != syl.len() || !chunk[pos..].starts_with(digits.as_str()) {
                return false;
            }
            pos += digits.len();
            si += 1;
        }
    }
    any_chunk && si == psyls.len()
}

fn near_key(a: u8, b: u8) -> bool {
    static NEAR: OnceLock<[[bool; 26]; 26]> = OnceLock::new();
    let table = NEAR.get_or_init(|| {
        const ROWS: [&[u8]; 3] = [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
        const INDENT: [f32; 3] = [0.0, 0.5, 1.5];
        let mut at = [(0.0f32, 0.0f32); 26];
        for (r, row) in ROWS.iter().enumerate() {
            for (i, &c) in row.iter().enumerate() {
                at[(c - b'a') as usize] = (INDENT[r] + i as f32, (r as f32) * 160.0 / 108.0);
            }
        }
        let mut out = [[false; 26]; 26];
        for i in 0..26 {
            for j in 0..26 {
                out[i][j] = (at[i].0 - at[j].0).hypot(at[i].1 - at[j].1) < 1.8;
            }
        }
        out
    });
    if a.is_ascii_lowercase() && b.is_ascii_lowercase() {
        table[(a - b'a') as usize][(b - b'a') as usize]
    } else {
        a == b
    }
}

pub(super) struct Readings {
    of: HashMap<char, Vec<(String, f32)>>,
    pub syllables: BTreeSet<String>,
    engine: Option<Arc<Mutex<Box<dyn Engine>>>>,
    dict: Option<Arc<PinyinDict>>,
    cache: HashMap<char, Vec<(String, f32)>>,
}

impl Readings {
    pub(super) fn new(
        path: &str,
        fallback: Arc<Mutex<Box<dyn Engine>>>,
        dict: Option<Arc<PinyinDict>>,
    ) -> Self {
        let mut of: HashMap<char, Vec<(String, f32)>> = HashMap::new();
        let mut syllables: BTreeSet<String> = BTreeSet::new();
        if path.is_empty() {
            syllables.extend(CANONICAL_SYLLABLES.split(' ').map(str::to_owned));
            return Self {
                of,
                syllables,
                engine: Some(fallback),
                dict,
                cache: HashMap::new(),
            };
        }
        match File::open(path) {
            Ok(f) => {
                for line in BufReader::new(f).lines().map_while(Result::ok) {
                    let Some((ch_str, r)) = line.split_once('\t') else {
                        continue;
                    };
                    let mut chars = ch_str.chars();
                    let (Some(cp), None) = (chars.next(), chars.next()) else {
                        continue;
                    };
                    let r = r.trim_end_matches('\r').to_owned();
                    of.entry(cp).or_default().push((r.clone(), 0.0));
                    syllables.insert(r);
                }
            }
            Err(_) => {
                let _ = writeln!(io::stderr(), "sebtype: can't read {path}");
            }
        }
        Self {
            of,
            syllables,
            engine: None,
            dict: None,
            cache: HashMap::new(),
        }
    }

    fn lookup(&mut self, cp: char) -> Option<&[(String, f32)]> {
        let Some(ref engine) = self.engine else {
            return self.of.get(&cp).map(Vec::as_slice);
        };
        let dict = self.dict.as_ref();
        let entry = self.cache.entry(cp).or_insert_with(|| {
            if let Some(d) = dict {
                let with_pen = d.char_readings_with_penalty(cp);
                if !with_pen.is_empty() {
                    return with_pen;
                }
            }
            engine
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .char_readings(cp)
                .into_iter()
                .map(|r| (r, 0.0))
                .collect()
        });
        (!entry.is_empty()).then_some(entry.as_slice())
    }

    pub(super) fn is_syllable_prefix(&self, tok: &str) -> bool {
        self.syllables
            .range(tok.to_owned()..)
            .next()
            .is_some_and(|s| s.starts_with(tok))
    }

    pub(super) fn canonicalize_swaps(
        &self,
        syl: &[String],
        raw_letter_count: usize,
    ) -> Vec<String> {
        if syl.is_empty() || syl.iter().map(String::len).sum::<usize>() != raw_letter_count {
            return Vec::new();
        }
        let can_split = |tok: &str| -> bool {
            (1..tok.len())
                .any(|k| self.syllables.contains(&tok[..k]) && self.syllables.contains(&tok[k..]))
        };
        let has_near_sub_or_extra = |tok: &str| -> bool {
            let tb = tok.as_bytes();
            let mut sb = tb.to_vec();
            for i in 0..tb.len() {
                let orig = tb[i];
                for c in b'a'..=b'z' {
                    if c == orig || !near_key(c, orig) {
                        continue;
                    }
                    sb[i] = c;
                    if std::str::from_utf8(&sb).is_ok_and(|s| self.syllables.contains(s)) {
                        return true;
                    }
                }
                sb[i] = orig;
            }
            for i in 0..tb.len() {
                let near_adj = (i > 0 && near_key(tb[i - 1], tb[i]))
                    || (i + 1 < tb.len() && near_key(tb[i + 1], tb[i]));
                if !near_adj {
                    continue;
                }
                let mut del = String::with_capacity(tok.len() - 1);
                del.push_str(&tok[..i]);
                del.push_str(&tok[i + 1..]);
                if self.syllables.contains(&del) {
                    return true;
                }
            }
            false
        };
        let has_cross_boundary_swap = |a: &str, b: &str| -> bool {
            let ab = format!("{a}{b}");
            let ab_b = ab.as_bytes();
            for i in 0..ab_b.len().saturating_sub(1) {
                if ab_b[i] == ab_b[i + 1] {
                    continue;
                }
                let mut sb = ab_b.to_vec();
                sb.swap(i, i + 1);
                if let Ok(s) = std::str::from_utf8(&sb) {
                    if (1..s.len()).filter(|&k| k != a.len()).any(|k| {
                        self.syllables.contains(&s[..k]) && self.syllables.contains(&s[k..])
                    }) {
                        return true;
                    }
                }
            }
            false
        };

        let mut out = syl.to_vec();
        let mut any_swap = false;
        for (idx, tok) in syl.iter().enumerate() {
            if self.syllables.contains(tok) {
                continue;
            }
            if tok.len() < 4
                || self.is_syllable_prefix(tok)
                || can_split(tok)
                || has_near_sub_or_extra(tok)
            {
                return Vec::new();
            }
            if idx > 0 && has_cross_boundary_swap(&syl[idx - 1], tok) {
                return Vec::new();
            }
            if idx + 1 < syl.len() && has_cross_boundary_swap(tok, &syl[idx + 1]) {
                return Vec::new();
            }
            let tb = tok.as_bytes();
            let mut found: Option<String> = None;
            for i in 0..tb.len().saturating_sub(1) {
                if tb[i] == tb[i + 1] {
                    continue;
                }
                let mut sb = tb.to_vec();
                sb.swap(i, i + 1);
                if let Ok(s) = std::str::from_utf8(&sb) {
                    if self.syllables.contains(s) {
                        if found.as_deref().is_some_and(|prev| prev != s) {
                            return Vec::new();
                        }
                        found = Some(s.to_owned());
                    }
                }
            }
            let Some(resolved) = found else {
                return Vec::new();
            };
            out[idx] = resolved;
            any_swap = true;
        }
        if any_swap {
            out
        } else {
            Vec::new()
        }
    }

    pub(super) fn spell(&mut self, text: &str, syl: &[String], fuzzy_mask: u16) -> bool {
        let cps: Vec<char> = text.chars().collect();
        if cps.len() != syl.len() {
            return false;
        }
        for (i, &cp) in cps.iter().enumerate() {
            let norm_tok = normalize_jqxy_v(&syl[i]);
            let tok = match norm_tok.as_str() {
                "lue" => "lve",
                "nue" => "nve",
                other => other,
            };
            if cp == '儿' && i > 0 && tok == "r" {
                continue;
            }
            let Some(rd) = self.lookup(cp).map(<[(String, f32)]>::to_vec) else {
                return false;
            };
            let whole = self.syllables.contains(tok);
            let exact = rd
                .iter()
                .any(|(r, _)| if whole { r == tok } else { r.starts_with(tok) });
            if exact {
                continue;
            }
            if !whole || fuzzy_mask == 0 {
                return false;
            }
            let fuzzy_hit = Self::variants(cp, &rd, fuzzy_mask)
                .iter()
                .any(|v| v.disabled_fuzzy == 0 && v.text == tok);
            if !fuzzy_hit {
                return false;
            }
        }
        true
    }

    pub(super) fn has_same_len_reading(&mut self, text: &str, target_len: usize) -> bool {
        if target_len > 64 {
            return false;
        }
        let mut reachable = 1u128;
        let mask = (1u128 << (target_len + 1)) - 1;
        for cp in text.chars() {
            let Some(rd) = self.lookup(cp).map(<[(String, f32)]>::to_vec) else {
                return false;
            };
            let mut next = 0u128;
            for (r, _) in rd {
                if !r.is_empty() && r.len() <= target_len {
                    next |= (reachable << r.len()) & mask;
                }
            }
            if next == 0 {
                return false;
            }
            reachable = next;
        }
        (reachable & (1u128 << target_len)) != 0
    }

    pub(super) fn match_text_with_limit(
        &mut self,
        text: &str,
        typed: &str,
        fuzzy_mask: u16,
        block_trailing_ng: bool,
        max_typos: i32,
    ) -> MatchResult {
        let res =
            self.match_text_inner(text, typed, fuzzy_mask, block_trailing_ng, true, max_typos);
        // When a rare alternate reading matched via disabled fuzzy (e.g. `单 = shan`, s<->sh on
        // `jiansan`), it can mask a genuine adjacent-key slip (`单 = dan`, d<->s) because
        // `DIS_SHIFT < EDIT_SHIFT`. Re-check without disabled fuzzy transforms and prefer a
        // genuine keyboard slip (`disabled_fuzzy == 0`) if it uses at most 1 edit per masked fuzzy.
        if res.disabled_fuzzy > 0 && res.edits <= max_typos {
            let alt =
                self.match_text_inner(text, typed, fuzzy_mask, block_trailing_ng, false, max_typos);
            if alt.disabled_fuzzy == 0
                && alt.cut_short <= res.cut_short
                && alt.edits <= max_typos
                && alt.edits <= res.edits + res.disabled_fuzzy
            {
                return alt;
            }
        }
        res
    }

    fn match_text_inner(
        &mut self,
        text: &str,
        typed: &str,
        fuzzy_mask: u16,
        block_trailing_ng: bool,
        allow_disabled_fuzzy: bool,
        max_typos: i32,
    ) -> MatchResult {
        let norm_typed = normalize_jqxy_v(typed);
        let mut raw_bytes: Vec<u8> = Vec::with_capacity(norm_typed.len());
        let mut chunk_ranges: Vec<(usize, usize)> = Vec::new();
        for chunk in norm_typed.split('\'').filter(|c| !c.is_empty()) {
            let lo = raw_bytes.len();
            raw_bytes.extend_from_slice(chunk.as_bytes());
            chunk_ranges.push((lo, raw_bytes.len()));
        }
        let tb = raw_bytes.as_slice();
        let n = tb.len();
        if chunk_ranges.is_empty() {
            return if text.is_empty() {
                MatchResult::default()
            } else {
                MatchResult {
                    edits: max_typos + 1,
                    ..Default::default()
                }
            };
        }
        const EDIT_SHIFT: u32 = 48;
        const CUT_SHIFT: u32 = 42;
        const DIS_SHIFT: u32 = 36;
        const DIS_DBL_SHIFT: u32 = 30;
        const RARE_SHIFT: u32 = 20;
        const DBL_SHIFT: u32 = 12;
        const SWAP_SHIFT: u32 = 6;
        const INF: u64 = 1u64 << 56;

        let slip_in = |ctb: &[u8], aimed: u8, j: usize| -> u64 {
            if near_key(aimed, ctb[j - 1]) {
                1
            } else {
                2
            }
        };
        let extra_in = |ctb: &[u8], j: usize| -> u64 {
            let left = if j >= 2 {
                slip_in(ctb, ctb[j - 2], j)
            } else {
                2
            };
            let right = if j < ctb.len() {
                slip_in(ctb, ctb[j], j)
            } else {
                2
            };
            left.min(right)
        };

        #[derive(Clone)]
        struct Row {
            in_row: Vec<u64>,
            off_row: Vec<u64>,
        }
        let blank_len = |len: usize| Row {
            in_row: vec![INF; len + 1],
            off_row: vec![INF; len + 1],
        };
        let least = |r: &Row, j: usize| r.in_row[j].min(r.off_row[j]);
        let add_cost = |v: u64, delta: u64| if v >= INF { INF } else { v + delta };
        let off = |r: &Row, j: usize, c: u64| {
            add_cost(r.in_row[j], c << EDIT_SHIFT).min(add_cost(r.off_row[j], 2u64 << EDIT_SHIFT))
        };
        let is_disabled_fuzzy_extra_in = |ctb: &[u8], j: usize| -> bool {
            if allow_disabled_fuzzy {
                return false;
            }
            let ch = ctb[j - 1];
            if ch == b'h' && j >= 2 {
                let prev = ctb[j - 2];
                return (prev == b'z' && (fuzzy_mask & fuzzy::Z_ZH) == 0)
                    || (prev == b'c' && (fuzzy_mask & fuzzy::C_CH) == 0)
                    || (prev == b's' && (fuzzy_mask & fuzzy::S_SH) == 0);
            }
            if ch == b'g' {
                let ng_g = if j >= 3 && ctb[j - 2] == b'n' {
                    Some(j - 1)
                } else if j >= 4 && ctb[j - 2] == b'g' && ctb[j - 3] == b'n' {
                    Some(j - 2)
                } else {
                    None
                };
                if let Some(g_idx) = ng_g {
                    if g_idx >= 3 && &ctb[g_idx - 3..g_idx] == b"ian" {
                        return (fuzzy_mask & fuzzy::IAN_IANG) == 0;
                    }
                    if g_idx >= 3 && &ctb[g_idx - 3..g_idx] == b"uan" {
                        return (fuzzy_mask & fuzzy::UAN_UANG) == 0;
                    }
                    if g_idx >= 2 && &ctb[g_idx - 2..g_idx] == b"an" {
                        return (fuzzy_mask & fuzzy::AN_ANG) == 0;
                    }
                    if g_idx >= 2 && &ctb[g_idx - 2..g_idx] == b"en" {
                        return (fuzzy_mask & fuzzy::EN_ENG) == 0;
                    }
                    if g_idx >= 2 && &ctb[g_idx - 2..g_idx] == b"in" {
                        return (fuzzy_mask & fuzzy::IN_ING) == 0;
                    }
                }
            }
            false
        };
        let excess_local = |r: &mut Row, ctb: &[u8], start_j: usize| {
            for j in start_j..=ctb.len() {
                if is_disabled_fuzzy_extra_in(ctb, j) {
                    continue;
                }
                let cand = off(r, j - 1, extra_in(ctb, j));
                r.off_row[j] = r.off_row[j].min(cand);
            }
        };
        let excess_global =
            |r: &mut Row, lo: usize, hi: usize, after_quote: bool, cap_end: bool| {
                let ctb = &tb[lo..hi];
                let start_j = if after_quote { 2 } else { 1 };
                let end_j = if cap_end {
                    ctb.len().saturating_sub(1)
                } else {
                    ctb.len()
                };
                for j in start_j..=end_j {
                    if is_disabled_fuzzy_extra_in(ctb, j) {
                        continue;
                    }
                    let gj = lo + j;
                    let cand = off(r, gj - 1, extra_in(ctb, j));
                    r.off_row[gj] = r.off_row[gj].min(cand);
                }
            };

        let mut at = blank_len(n);
        at.in_row[0] = 0;
        // When explicit `'` boundaries exist, cap initial `excess` before chunk 0's end so at
        // least one character must match inside chunk 0 instead of skipping the whole first chunk.
        excess_global(
            &mut at,
            chunk_ranges[0].0,
            chunk_ranges[0].1,
            false,
            chunk_ranges.len() > 1,
        );

        for (char_idx, c) in text.chars().enumerate() {
            let mut next = blank_len(n);
            let rd_opt = self.lookup(c).map(<[(String, f32)]>::to_vec);
            match rd_opt {
                None => {
                    for &(lo, hi) in &chunk_ranges {
                        for j in lo..hi {
                            let cost = least(&at, j);
                            if cost >= INF {
                                continue;
                            }
                            for cell in &mut next.in_row[(j + 1)..=hi.min(j + 6)] {
                                *cell = (*cell).min(cost);
                            }
                        }
                    }
                    for (k, &(lo, hi)) in chunk_ranges.iter().enumerate() {
                        excess_global(&mut next, lo, hi, k > 0, false);
                    }
                }
                Some(rd) => {
                    let mut vars = Self::variants(c, &rd, fuzzy_mask);
                    if c == '儿' && char_idx > 0 && !vars.iter().any(|v| v.text == "r") {
                        vars.push(Variant {
                            text: "r".to_owned(),
                            enabled_fuzzy: 0,
                            double_fuzzy: 0,
                            disabled_fuzzy: 0,
                            disabled_double_fuzzy: 0,
                            rare_reading_q4: 0,
                        });
                    }
                    for &(lo, hi) in &chunk_ranges {
                        let clen = hi - lo;
                        let chunk_reachable = (lo..hi).any(|j| least(&at, j) < INF);
                        if !chunk_reachable {
                            continue;
                        }
                        let ctb = &tb[lo..hi];
                        for v in &vars {
                            if !allow_disabled_fuzzy && v.disabled_fuzzy > 0 {
                                continue;
                            }
                            let fuzzy_delta = ((v.disabled_fuzzy as u64) << DIS_SHIFT)
                                + ((v.disabled_double_fuzzy as u64) << DIS_DBL_SHIFT)
                                + (v.rare_reading_q4 << RARE_SHIFT)
                                + ((v.double_fuzzy as u64) << DBL_SHIFT)
                                + (v.enabled_fuzzy as u64);
                            let mut skip = blank_len(clen);
                            for j in 0..clen {
                                skip.in_row[j] = add_cost(at.in_row[lo + j], fuzzy_delta);
                                skip.off_row[j] = add_cost(at.off_row[lo + j], fuzzy_delta);
                            }
                            let mut have = blank_len(clen);
                            let mut all_rows = vec![skip.clone()];
                            let rb = v.text.as_bytes();
                            for m in 0..rb.len() {
                                let forbid_fuzzy_omit = !allow_disabled_fuzzy
                                    && ((m == 1
                                        && rb[1] == b'h'
                                        && ((rb[0] == b'z' && (fuzzy_mask & fuzzy::Z_ZH) == 0)
                                            || (rb[0] == b'c'
                                                && (fuzzy_mask & fuzzy::C_CH) == 0)
                                            || (rb[0] == b's'
                                                && (fuzzy_mask & fuzzy::S_SH) == 0)))
                                        || (m + 1 == rb.len()
                                            && rb[m] == b'g'
                                            && m > 0
                                            && rb[m - 1] == b'n'
                                            && ((v.text.ends_with("iang")
                                                && (fuzzy_mask & fuzzy::IAN_IANG) == 0)
                                                || (v.text.ends_with("uang")
                                                    && (fuzzy_mask & fuzzy::UAN_UANG) == 0)
                                                || (v.text.ends_with("ang")
                                                    && !v.text.ends_with("iang")
                                                    && !v.text.ends_with("uang")
                                                    && (fuzzy_mask & fuzzy::AN_ANG) == 0)
                                                || (v.text.ends_with("eng")
                                                    && (fuzzy_mask & fuzzy::EN_ENG) == 0)
                                                || (v.text.ends_with("ing")
                                                    && (fuzzy_mask & fuzzy::IN_ING) == 0))));
                                let mut next_skip = blank_len(clen);
                                let mut next_have = blank_len(clen);
                                let mut all = blank_len(clen);
                                for j in 0..=clen {
                                    if !forbid_fuzzy_omit {
                                        if j < clen {
                                            next_skip.off_row[j] = off(&skip, j, 1);
                                        }
                                        next_have.off_row[j] = off(&have, j, 1);
                                    }
                                    if j > 0 && rb[m] == ctb[j - 1] {
                                        let prev = least(&skip, j - 1).min(least(&have, j - 1));
                                        next_have.in_row[j] = next_have.in_row[j].min(prev);
                                    }
                                    if j > 0 && rb[m] != ctb[j - 1] {
                                        let sc = slip_in(ctb, rb[m], j);
                                        let prev = off(&skip, j - 1, sc).min(off(&have, j - 1, sc));
                                        next_have.off_row[j] = next_have.off_row[j].min(prev);
                                    }
                                    if m > 0
                                        && j >= 2
                                        && rb[m] == ctb[j - 2]
                                        && rb[m - 1] == ctb[j - 1]
                                    {
                                        let swap_v = add_cost(
                                            least(&all_rows[m - 1], j - 2),
                                            (1u64 << EDIT_SHIFT) + (1u64 << SWAP_SHIFT),
                                        );
                                        next_have.in_row[j] = next_have.in_row[j].min(swap_v);
                                    }
                                }
                                excess_local(&mut next_have, ctb, 2);
                                for j in 0..=clen {
                                    all.in_row[j] = next_skip.in_row[j].min(next_have.in_row[j]);
                                    all.off_row[j] = next_skip.off_row[j].min(next_have.off_row[j]);
                                }
                                skip = next_skip;
                                have = next_have;
                                all_rows.push(all);
                            }
                            for j in 1..=clen {
                                next.in_row[lo + j] = next.in_row[lo + j].min(have.in_row[j]);
                                next.off_row[lo + j] = next.off_row[lo + j].min(have.off_row[j]);
                            }
                        }

                        // Only allow `cut_short` prefix matching on incomplete/partial/abbr inputs;
                        // complete exact full-syllable inputs must never split `fan` -> `fa`+`n`
                        // (`饭呢`) or match `ni` -> `nian` (`年`) with 0 edits.
                        if !block_trailing_ng {
                            for (r, _) in &rd {
                                let rb = r.as_bytes();
                                for len in 1..rb.len().min(clen + 1) {
                                    let is_ng_fuzzy_cut = len + 1 == rb.len()
                                        && r.ends_with("ng")
                                        && !r.ends_with("ong");
                                    for j in len..=clen {
                                        let gj = lo + j;
                                        if is_ng_fuzzy_cut && gj < n {
                                            continue;
                                        }
                                        if ctb[j - len..j] == rb[..len] {
                                            let v = least(&at, gj - len);
                                            next.in_row[gj] = next.in_row[gj].min(v);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for (k, &(lo, hi)) in chunk_ranges.iter().enumerate() {
                        excess_global(&mut next, lo, hi, k > 0, false);
                    }
                }
            }
            at = next;
            let min_in = at.in_row.iter().copied().min().unwrap_or(INF) >> EDIT_SHIFT;
            let min_off = at.off_row.iter().copied().min().unwrap_or(INF) >> EDIT_SHIFT;
            if min_in > max_typos as u64 && min_off > max_typos as u64 {
                return MatchResult {
                    edits: max_typos + 1,
                    ..Default::default()
                };
            }
        }
        let best = least(&at, n);
        let e = best >> EDIT_SHIFT;
        if e > max_typos as u64 {
            return MatchResult {
                edits: max_typos + 1,
                ..Default::default()
            };
        }
        MatchResult {
            edits: e as i32,
            swaps: ((best >> SWAP_SHIFT) & 0x3f) as i32,
            cut_short: ((best >> CUT_SHIFT) & 0x3f) as i32,
            enabled_fuzzy: (best & 0x3f) as i32,
            double_fuzzy: ((best >> DBL_SHIFT) & 0xff) as i32,
            disabled_fuzzy: ((best >> DIS_SHIFT) & 0x3f) as i32,
            disabled_double_fuzzy: ((best >> DIS_DBL_SHIFT) & 0x3f) as i32,
            rare_reading_penalty: (((best >> RARE_SHIFT) & 0x3ff) as f32) * 0.25,
        }
    }

    pub(super) fn edits_with_limit(
        &mut self,
        text: &str,
        typed: &str,
        fuzzy_mask: u16,
        max_typos: i32,
    ) -> i32 {
        self.match_text_with_limit(text, typed, fuzzy_mask, false, max_typos)
            .edits
    }

    fn variants(cp: char, readings: &[(String, f32)], fuzzy_mask: u16) -> Vec<Variant> {
        let mut out: Vec<Variant> = Vec::new();
        let mut add = |s: String, en: i32, dbl: i32, dis: i32, dis_dbl: i32, rare_q4: u64| {
            if s.is_empty() {
                return;
            }
            if let Some(v) = out.iter_mut().find(|v| v.text == s) {
                if (dis, dis_dbl, rare_q4, dbl, en)
                    < (
                        v.disabled_fuzzy,
                        v.disabled_double_fuzzy,
                        v.rare_reading_q4,
                        v.double_fuzzy,
                        v.enabled_fuzzy,
                    )
                {
                    v.enabled_fuzzy = en;
                    v.double_fuzzy = dbl;
                    v.disabled_fuzzy = dis;
                    v.disabled_double_fuzzy = dis_dbl;
                    v.rare_reading_q4 = rare_q4;
                }
                return;
            }
            out.push(Variant {
                text: s,
                enabled_fuzzy: en,
                double_fuzzy: dbl,
                disabled_fuzzy: dis,
                disabled_double_fuzzy: dis_dbl,
                rare_reading_q4: rare_q4,
            });
        };

        const INITIAL_RULES: [(u16, &str, &str, bool); 7] = [
            (fuzzy::Z_ZH, "z", "zh", true),
            (fuzzy::C_CH, "c", "ch", true),
            (fuzzy::S_SH, "s", "sh", true),
            (fuzzy::L_N, "l", "n", false),
            (fuzzy::F_H, "f", "h", false),
            (fuzzy::R_L, "r", "l", false),
            (fuzzy::K_G, "k", "g", false),
        ];

        for &(ref r, pen) in readings {
            let is_common_particle = (cp == '地' && r == "de")
                || (cp == '得' && r == "dei")
                || (cp == '嗯' && r == "ng")
                || ((cp == '那' || cp == '哪') && r == "nei")
                || (cp == '嗨' && r == "hei")
                || (cp == '咱' && r == "za");
            let rare_q4 = if !is_common_particle && pen >= RARE_READING_PENALTY_THRESHOLD {
                ((pen * 4.0).round() as u64).min(64)
            } else {
                0
            };
            let mut init_vars = vec![Variant {
                text: r.clone(),
                enabled_fuzzy: 0,
                double_fuzzy: 0,
                disabled_fuzzy: 0,
                disabled_double_fuzzy: 0,
                rare_reading_q4: rare_q4,
            }];
            if r == "nve" || r == "lve" {
                let ue = if r == "nve" { "nue" } else { "lue" };
                init_vars.push(Variant {
                    text: ue.to_owned(),
                    enabled_fuzzy: 0,
                    double_fuzzy: 0,
                    disabled_fuzzy: 0,
                    disabled_double_fuzzy: 0,
                    rare_reading_q4: rare_q4,
                });
            }
            let mut try_swap_prefix =
                |from: &str, to: &str, enabled: bool, allow_disabled: bool| {
                    if !enabled && !allow_disabled {
                        return;
                    }
                    if let Some(rest) = r.strip_prefix(from) {
                        if from.len() == 1
                            && matches!(from.as_bytes()[0], b'z' | b'c' | b's')
                            && r.as_bytes().get(1) == Some(&b'h')
                        {
                            return;
                        }
                        init_vars.push(Variant {
                            text: format!("{to}{rest}"),
                            enabled_fuzzy: i32::from(enabled),
                            double_fuzzy: 0,
                            disabled_fuzzy: i32::from(!enabled),
                            disabled_double_fuzzy: 0,
                            rare_reading_q4: rare_q4,
                        });
                    }
                };
            for &(flag, a, b, allow_disabled) in &INITIAL_RULES {
                let enabled = (fuzzy_mask & flag) != 0;
                try_swap_prefix(a, b, enabled, allow_disabled);
                try_swap_prefix(b, a, enabled, allow_disabled);
            }

            for iv in &init_vars {
                add(
                    iv.text.clone(),
                    iv.enabled_fuzzy,
                    iv.double_fuzzy,
                    iv.disabled_fuzzy,
                    iv.disabled_double_fuzzy,
                    iv.rare_reading_q4,
                );
                let mut try_final = |from: &str, to: &str, enabled: bool| {
                    if let Some(stem) = iv.text.strip_suffix(from) {
                        let any_disabled = iv.disabled_fuzzy > 0 || !enabled;
                        let swapped_init = iv.enabled_fuzzy > 0 || iv.disabled_fuzzy > 0;
                        add(
                            format!("{stem}{to}"),
                            i32::from(!any_disabled),
                            i32::from(!any_disabled && swapped_init),
                            i32::from(any_disabled),
                            i32::from(any_disabled && swapped_init),
                            iv.rare_reading_q4,
                        );
                    }
                };
                let is_ian = iv.text.ends_with("ian") || iv.text.ends_with("iang");
                let is_uan = iv.text.ends_with("uan") || iv.text.ends_with("uang");
                if !is_ian && !is_uan {
                    let en = (fuzzy_mask & fuzzy::AN_ANG) != 0;
                    try_final("an", "ang", en);
                    try_final("ang", "an", en);
                }
                let en_eng = (fuzzy_mask & fuzzy::EN_ENG) != 0;
                try_final("en", "eng", en_eng);
                try_final("eng", "en", en_eng);
                let in_ing = (fuzzy_mask & fuzzy::IN_ING) != 0;
                try_final("in", "ing", in_ing);
                try_final("ing", "in", in_ing);
                if is_ian {
                    let en = (fuzzy_mask & fuzzy::IAN_IANG) != 0;
                    try_final("ian", "iang", en);
                    try_final("iang", "ian", en);
                }
                if is_uan {
                    let en = (fuzzy_mask & fuzzy::UAN_UANG) != 0;
                    try_final("uan", "uang", en);
                    try_final("uang", "uan", en);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_readings(entries: &[(&str, &[&str])]) -> Readings {
        let mut of: HashMap<char, Vec<(String, f32)>> = HashMap::new();
        let mut syllables = BTreeSet::new();
        for &(ch_s, rds) in entries {
            let ch = ch_s.chars().next().unwrap();
            let list: Vec<(String, f32)> = rds.iter().map(|&s| (s.to_owned(), 0.0)).collect();
            for (s, _) in &list {
                syllables.insert(s.clone());
            }
            of.insert(ch, list);
        }
        Readings {
            of,
            syllables,
            engine: None,
            dict: None,
            cache: HashMap::new(),
        }
    }

    #[test]
    fn disabled_fuzzy_extra_letter_guard_blocks_shui_sui_and_preserves_jiansan_jiandan() {
        let mut r = test_readings(&[
            ("随", &["sui"]),
            ("反", &["fan"]),
            ("好", &["hao"]),
            ("简", &["jian"]),
            ("单", &["dan", "shan"]),
        ]);

        // Extra `h` after `s` with S_SH disabled must NOT clear `disabled_fuzzy` via `excess`.
        let m_shui = r.match_text_with_limit("随", "shui", 0, true, 2);
        assert_eq!(
            m_shui.disabled_fuzzy, 1,
            "shui vs 随(sui) must retain disabled_fuzzy=1, got {m_shui:?}"
        );

        // Extra `g` after `an` with AN_ANG disabled must NOT clear `disabled_fuzzy` via `excess`.
        let m_fang = r.match_text_with_limit("反好", "fanghao", 0, true, 2);
        assert_eq!(
            m_fang.disabled_fuzzy, 1,
            "fanghao vs 反好(fan hao) must retain disabled_fuzzy=1, got {m_fang:?}"
        );

        // Genuine adjacent-key slip on alternate reading (`单 = dan`, d<->s) still clears
        // the masked disabled-fuzzy match (`单 = shan`, s<->sh).
        let m_jiansan = r.match_text_with_limit("简单", "jiansan", 0, true, 2);
        assert_eq!(
            m_jiansan.disabled_fuzzy, 0,
            "jiansan vs 简单 must resolve via dan (d<->s), got {m_jiansan:?}"
        );
        assert_eq!(
            m_jiansan.edits, 1,
            "expected 1-edit slip, got {m_jiansan:?}"
        );
    }

    #[test]
    fn exact_syllable_counts_detects_ambiguous_splits_and_excludes_nasal_interjections() {
        assert_eq!(exact_syllable_counts("yue"), (1 << 1) | (1 << 2));
        assert_eq!(exact_syllable_counts("yu'e"), 1 << 2);
        assert_eq!(exact_syllable_counts("xian"), (1 << 1) | (1 << 2));
        assert_eq!(exact_syllable_counts("xi'an"), 1 << 2);
        assert_eq!(exact_syllable_counts("jian"), (1 << 1) | (1 << 2));
        assert_eq!(exact_syllable_counts("lian"), (1 << 1) | (1 << 2));
        assert_eq!(exact_syllable_counts("xianshi"), (1 << 2) | (1 << 3));
        assert_eq!(exact_syllable_counts("ceshi"), 1 << 2);
        assert_eq!(exact_syllable_counts("hen"), 1 << 1);
        assert_eq!(exact_syllable_counts("ng"), 1 << 1);
        assert_eq!(exact_syllable_counts("hm"), 1 << 1);
        assert_eq!(exact_syllable_counts("hng"), 1 << 1);
        // `yang` must NOT split into `ya` + `ng`; standalone `hm`/`hng` cannot split chunks either.
        assert_eq!(exact_syllable_counts("mudiyouyang"), 1 << 4);
        assert_eq!(exact_syllable_counts("ahm"), 0);
        assert_eq!(exact_syllable_counts("ahng"), 0);
        assert_eq!(exact_syllable_counts("ranh"), 0);
        // Edge cases: empty, bare apostrophes, and >63 syllables.
        assert_eq!(exact_syllable_counts(""), 0);
        assert_eq!(exact_syllable_counts("'"), 0);
        assert_eq!(exact_syllable_counts("'''"), 0);
        let long_65 = "a'".repeat(65);
        assert_eq!(exact_syllable_counts(&long_65), 0);

        // Apostrophe boundary & exact preedit verification.
        assert!(preedit_matches_exact_input("yue", "yue", 1));
        assert!(preedit_matches_exact_input("yu e", "yue", 2));
        assert!(!preedit_matches_exact_input("xia n", "xian", 2));
        assert!(!preedit_matches_exact_input("xian yu e", "xi'anyue", 3));
        assert!(!preedit_matches_exact_input("xian yu e", "xi'an'yue", 3));
        assert!(preedit_matches_exact_input("xi an yue", "xi'anyue", 3));
        assert!(preedit_matches_exact_input("xi an yu e", "xi'an'yue", 4));
        assert!(!preedit_matches_exact_input("ya ng", "yang", 2));
        assert!(preedit_matches_exact_input("ng", "ng", 1));

        // 9-key exact full-word verification rejects abbreviations (`z g` / `y h` on `94`).
        assert!(preedit_matches_exact_nine_key("yi", "94", 1));
        assert!(!preedit_matches_exact_nine_key("z g", "94", 2));
        assert!(!preedit_matches_exact_nine_key("y h", "94", 2));
        assert!(preedit_matches_exact_nine_key("yue", "983", 1));
        assert!(preedit_matches_exact_nine_key("yu e", "983", 2));
        assert!(!preedit_matches_exact_nine_key("xian", "94'26", 1));
        assert!(preedit_matches_exact_nine_key("xi an", "94'26", 2));
    }

    #[test]
    fn apostrophe_boundaries_and_jqxy_v_normalization_in_matcher() {
        let mut r = test_readings(&[
            ("反", &["fan"]),
            ("感", &["gan"]),
            ("方", &["fang"]),
            ("案", &["an"]),
            ("余", &["yu"]),
            ("额", &["e"]),
            ("月", &["yue"]),
            ("皮", &["pi"]),
            ("袄", &["ao"]),
            ("票", &["piao"]),
            ("女", &["nv"]),
            ("儿", &["er"]),
            ("虐", &["nve"]),
            ("剧", &["ju"]),
            ("决", &["jue"]),
            ("学", &["xue"]),
            ("生", &["sheng"]),
            ("西", &["xi"]),
            ("安", &["an"]),
        ]);

        // Explicit apostrophe blocks boundary-crossing parses while keeping exact parses at 0 edits.
        let m_fangan_ok = r.match_text_with_limit("反感", "fan'gan", 0, true, 2);
        assert!(m_fangan_ok.is_exact(), "fan'gan vs 反感: {m_fangan_ok:?}");
        let m_fangan_cross = r.match_text_with_limit("方案", "fan'gan", 0, true, 2);
        assert!(
            m_fangan_cross.edits > 2,
            "fan'gan must reject boundary-crossing 方案: {m_fangan_cross:?}"
        );

        let m_yue_ok = r.match_text_with_limit("余额", "yu'e", 0, true, 2);
        assert!(m_yue_ok.is_exact(), "yu'e vs 余额: {m_yue_ok:?}");
        let m_yue_cross = r.match_text_with_limit("月", "yu'e", 0, true, 2);
        assert!(
            m_yue_cross.edits > 2,
            "yu'e must reject merged 月: {m_yue_cross:?}"
        );

        let m_piao_ok = r.match_text_with_limit("皮袄", "pi'ao", 0, true, 2);
        assert!(m_piao_ok.is_exact(), "pi'ao vs 皮袄: {m_piao_ok:?}");
        let m_piao_cross = r.match_text_with_limit("票", "pi'ao", 0, true, 2);
        assert!(
            m_piao_cross.edits > 2,
            "pi'ao must reject merged 票: {m_piao_cross:?}"
        );

        // Doubled-letter slip inside a post-apostrophe chunk still recovers cleanly.
        let m_xiaan = r.match_text_with_limit("西安", "xi'aan", 0, false, 2);
        assert_eq!(m_xiaan.edits, 1, "xi'aan vs 西安: {m_xiaan:?}");

        // Initial excess must never skip an entire first chunk before `'`.
        let mut r2 = test_readings(&[("安", &["an"]), ("这", &["zhe"]), ("个", &["ge"])]);
        let m_aan = r2.match_text_with_limit("安", "a'an", 0, true, 2);
        assert!(
            m_aan.edits > 2,
            "a'an must not skip chunk 0 to match 安: {m_aan:?}"
        );
        let m_xzhege = r2.match_text_with_limit("这个", "x'zhege", 0, true, 2);
        assert!(
            m_xzhege.edits > 2,
            "x'zhege must not skip chunk 0 to match 这个: {m_xzhege:?}"
        );

        // j/q/x/y + v normalizes to u so ju/jue/xue match with 0 edits and nv/nve cannot hijack.
        assert_eq!(normalize_jqxy_v("jv"), "ju");
        assert_eq!(normalize_jqxy_v("jve"), "jue");
        assert_eq!(normalize_jqxy_v("xvesheng"), "xuesheng");
        assert_eq!(normalize_jqxy_v("qveding"), "queding");
        assert_eq!(normalize_jqxy_v("j'v"), "j'v");
        assert_eq!(normalize_jqxy_v("nve"), "nve");
        assert_eq!(exact_syllable_counts("yve"), (1 << 1) | (1 << 2));
        assert_eq!(
            exact_syllable_counts("xvesheng"),
            exact_syllable_counts("xuesheng")
        );
        assert_eq!(exact_syllable_counts("jv"), 1 << 1);

        let m_jv_ju = r.match_text_with_limit("剧", "jv", 0, true, 2);
        assert!(m_jv_ju.is_exact(), "jv vs 剧: {m_jv_ju:?}");
        let m_jv_nv = r.match_text_with_limit("女", "jv", 0, true, 2);
        assert!(m_jv_nv.edits > 2, "jv must reject 女(nv): {m_jv_nv:?}");
        let m_jve_jue = r.match_text_with_limit("决", "jve", 0, true, 2);
        assert!(m_jve_jue.is_exact(), "jve vs 决: {m_jve_jue:?}");
        let m_jve_nver = r.match_text_with_limit("女儿", "jve", 0, true, 2);
        assert!(
            m_jve_nver.edits > 2,
            "jve must reject 女儿(nv er): {m_jve_nver:?}"
        );
        let m_xve = r.match_text_with_limit("学生", "xvesheng", 0, true, 2);
        assert!(m_xve.is_exact(), "xvesheng vs 学生: {m_xve:?}");
        let m_nue = r.match_text_with_limit("虐", "nue", 0, true, 2);
        assert!(m_nue.is_exact(), "nue vs 虐(nve): {m_nue:?}");
    }
}
