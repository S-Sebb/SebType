// SebType core: SebType's Chinese model (`sebtype_lm::ZhLm`) around 中文's base engine (#264, #870).
// Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::mem;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sebtype_core::pager;
use sebtype_core::trace::TraceSection;
use sebtype_core::{
    fuzzy, is_modifier, keysym, modifier, Candidate, Edit, Engine, Field, Key, Keys, Lang, Page,
    Preedit, RecentContext, Settings, LIST_WAIT,
};
use sebtype_lm::zh_lm::{ZhLm, MAX_LETTERS};

// Tuned ranking constants (100% parity with core/src/chinese.cpp, #259/#572/#779/#790/#826).
const SCORED: i32 = 4;
const SCORED_PC: i32 = 6;
const BEAM: i32 = 3;
const SCORED_CTX_SHORT: i32 = 6;
const SCORED_CTX_TWO: i32 = 8;
const SCORED_PC_CTX_SHORT: i32 = 8;
const RANK_WEIGHT: f32 = 0.75;
const OWN_RANK: f32 = 4.0;
const ALONE_RANK_WEIGHT: f32 = 2.75;
const ALONE_OWN_PENALTY: f32 = 6.0;

const SYNTHETIC_SENTENCE_PENALTY: f32 = 2.2;
const LM_FUZZY_PENALTY: f32 = 2.5;
const LM_FUZZY_CLAUSE_PENALTY: f32 = 0.75;
const LM_DOUBLE_FUZZY_CLAUSE_EXTRA: f32 = 4.0;
const DISABLED_FUZZY_CLAUSE_PENALTY: f32 = 5.5;
const DISABLED_DOUBLE_FUZZY_CLAUSE_EXTRA: f32 = 0.5;
const DISABLED_FUZZY_RESCUE_COND_GAP: f32 = 13.0;
const DISABLED_FUZZY_LONG_RESCUE_COND_GAP: f32 = 6.5;
const DISABLED_FUZZY_RESCUE_PLAIN_GAP: f32 = 7.0;
const DISABLED_FUZZY_LONG_RESCUE_PLAIN_GAP: f32 = 6.0;
const LM_EDIT_PENALTY: f32 = 0.75;
const EDIT_COND_GAP: f32 = 1.5;
const EDIT_COND_FLOOR: f32 = -2.5;
const EDIT_COND_PER_CHAR: f32 = -0.65;
const EDIT_WEAK_PLAIN_GAIN: f32 = 3.5;
const TWO_EDIT_COND_GAP: f32 = 0.5;
const EDIT_EXACT_PLAIN_PER_CHAR: f32 = -6.6;
const REAL_WORD_GEN_PLAIN_MARGIN: f32 = 3.5;
const REAL_WORD_GEN_PLAIN_PER_CHAR: f32 = -5.6;

const PLAIN_TOP: usize = 5;
const EXTRA_TAIL_MAX_RANK: usize = 3;
const PLAIN_WEIGHT: f32 = 0.78;
const OWN_PLAIN_WEIGHT: f32 = 0.83;
const NEXT_WORDS_COUNT: usize = 5;
const TYPOS: i32 = 2;
const CONTEXT_BYTES: usize = 1200;
const SESSION_BOOST: f32 = 2.0;
const TEACH_CANDIDATES: i32 = 60;
const FIX_FLOOR: f32 = 4.0;

const SENTENCE_CLONE_COND_MARGIN: f32 = 2.0;
const SENTENCE_CLONE_PLAIN_MARGIN: f32 = 1.2;
const SENTENCE_CLONE_LM_MARGIN: f32 = 2.5;
const SENTENCE_CLONE_PLAIN_PER_CHAR: f32 = -5.5;
const SENTENCE_CLONE_SECONDARY_COND_MARGIN: f32 = 4.0;
const SENTENCE_CLONE_SECONDARY_PLAIN_PER_CHAR: f32 = -6.0;
const WORD_TOP_CLONE_SCORE_MARGIN: f32 = 1.5;

#[derive(Clone, Debug, Default)]
pub struct DumpRimeCandidate {
    pub index: i32,
    pub text: String,
    pub simplified: String,
    pub whole: bool,
    pub learned: bool,
    pub sentence: bool,
    pub scored: bool,
    pub cond: f32,
    pub plain: f32,
}

#[derive(Clone, Debug, Default)]
pub struct DumpGenCandidate {
    pub index: i32,
    pub text: String,
    pub simplified: String,
    pub cond: f32,
    pub plain: f32,
    pub edits: i32,
    pub leaves_out: bool,
    pub misread: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DumpFixCandidate {
    pub text: String,
    pub simplified: String,
    pub edits: i32,
    pub leaves_out: bool,
    pub scored: bool,
    pub cond: f32,
    pub plain: f32,
}

/// Snapshot of one Chinese LM ranking + base-engine candidate list (#572). Unused in production.
#[derive(Clone, Debug, Default)]
pub struct ChineseRankDump {
    pub ranked: bool,
    pub alone: bool,
    pub word: bool,
    pub syllables: i32,
    pub letters: i32,
    pub page_size: i32,
    pub score_count: i32,
    pub beam: i32,
    pub max_gen_syllables: i32,
    pub traditional: bool,
    pub rime: Vec<DumpRimeCandidate>,
    pub generated: Vec<DumpGenCandidate>,
    pub fix: Option<DumpFixCandidate>,
}

pub struct ChineseModelPaths {
    pub model: String,
    pub threads: usize,
    pub rank_delay: Duration,
    pub synchronous: bool,
    pub beam: i32,
    pub readings: String,
    pub next_words: bool,
    pub field_text: bool,
    pub polling: bool,
    pub score_count: i32,
    pub max_gen_syllables: i32,
    pub dump_active: Option<Box<dyn Fn() -> bool + Send>>,
    pub on_dump: Option<Arc<dyn Fn(&ChineseRankDump) + Send + Sync>>,
    pub dump_score_count: i32,
    pub model_offset: i64,
    pub model_length: i64,
}

impl Default for ChineseModelPaths {
    fn default() -> Self {
        Self {
            model: String::new(),
            threads: 1,
            rank_delay: Duration::ZERO,
            synchronous: false,
            beam: 0,
            readings: String::new(),
            next_words: true,
            field_text: true,
            polling: true,
            score_count: 0,
            max_gen_syllables: 0,
            dump_active: None,
            on_dump: None,
            dump_score_count: 0,
            model_offset: 0,
            model_length: 0,
        }
    }
}

#[inline]
fn han(c: char) -> bool {
    let cp = c as u32;
    (0x3400..=0x4dbf).contains(&cp)
        || (0x4e00..=0x9fff).contains(&cp)
        || (0x20000..=0x3134f).contains(&cp)
}

#[inline]
fn desc_f32(a: f32, b: f32) -> Ordering {
    if a > b {
        Ordering::Less
    } else if b > a {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn syllables(preedit: &str) -> usize {
    let mut n = 0usize;
    let mut in_syl = false;
    for b in preedit.bytes() {
        let letter = b.is_ascii_lowercase() || b >= 0x80;
        if letter && !in_syl {
            n += 1;
        }
        in_syl = letter;
    }
    n
}

fn syllable_list(preedit: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let b = preedit.as_bytes();
    let mut i = 0usize;
    while i <= b.len() {
        if i + 1 < b.len() && b[i] == 0xc3 && b[i + 1] == 0xbc {
            cur.push('v');
            i += 2;
        } else if i < b.len() && b[i].is_ascii_lowercase() {
            cur.push(b[i] as char);
            i += 1;
        } else {
            if !cur.is_empty() {
                out.push(mem::take(&mut cur));
            }
            i += 1;
        }
    }
    out
}

fn near_key(a: u8, b: u8) -> bool {
    use std::sync::OnceLock;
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

#[derive(Clone, Copy, Debug, Default)]
struct MatchResult {
    edits: i32,
    cut_short: i32,
    enabled_fuzzy: i32,
    double_fuzzy: i32,
    disabled_fuzzy: i32,
    disabled_double_fuzzy: i32,
}

#[derive(Clone, Debug)]
struct Variant {
    text: String,
    enabled_fuzzy: i32,
    double_fuzzy: i32,
    disabled_fuzzy: i32,
    disabled_double_fuzzy: i32,
}

const CANONICAL_SYLLABLES: &str =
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

struct Readings {
    of: HashMap<char, Vec<String>>,
    syllables: BTreeSet<String>,
    engine: Option<Arc<Mutex<Box<dyn Engine>>>>,
    cache: HashMap<char, Vec<String>>,
}

impl Readings {
    fn new(path: &str, fallback: Arc<Mutex<Box<dyn Engine>>>) -> Self {
        let mut of: HashMap<char, Vec<String>> = HashMap::new();
        let mut syllables: BTreeSet<String> = BTreeSet::new();
        if path.is_empty() {
            for s in CANONICAL_SYLLABLES.split(' ') {
                syllables.insert(s.to_owned());
            }
            return Self {
                of,
                syllables,
                engine: Some(fallback),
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
                    of.entry(cp).or_default().push(r.clone());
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
            cache: HashMap::new(),
        }
    }

    fn lookup(&mut self, cp: char) -> Option<&[String]> {
        if self.engine.is_none() {
            return self.of.get(&cp).map(Vec::as_slice);
        }
        if !self.cache.contains_key(&cp) {
            let readings = {
                let eng = self.engine.as_ref().unwrap().lock().unwrap_or_else(|e| e.into_inner());
                eng.char_readings(cp)
            };
            self.cache.insert(cp, readings);
        }
        self.cache
            .get(&cp)
            .filter(|v| !v.is_empty())
            .map(Vec::as_slice)
    }

    fn is_syllable_prefix(&self, tok: &str) -> bool {
        self.syllables
            .range(tok.to_owned()..)
            .next()
            .is_some_and(|s| s.starts_with(tok))
    }

    fn canonicalize_swaps(&self, syl: &[String], raw_letter_count: usize) -> Vec<String> {
        if syl.is_empty() {
            return Vec::new();
        }
        let total_len: usize = syl.iter().map(String::len).sum();
        if total_len != raw_letter_count {
            return Vec::new();
        }
        let can_split = |tok: &str| -> bool {
            for k in 1..tok.len() {
                if self.syllables.contains(&tok[..k]) && self.syllables.contains(&tok[k..]) {
                    return true;
                }
            }
            false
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
                    if let Ok(s) = std::str::from_utf8(&sb) {
                        if self.syllables.contains(s) {
                            return true;
                        }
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
                    for k in 1..s.len() {
                        if k == a.len() {
                            continue;
                        }
                        if self.syllables.contains(&s[..k]) && self.syllables.contains(&s[k..]) {
                            return true;
                        }
                    }
                }
            }
            false
        };

        let mut out = syl.to_vec();
        let mut any_swap = false;
        for idx in 0..syl.len() {
            let tok = &syl[idx];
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
            let mut found = String::new();
            for i in 0..tb.len().saturating_sub(1) {
                if tb[i] == tb[i + 1] {
                    continue;
                }
                let mut sb = tb.to_vec();
                sb.swap(i, i + 1);
                if let Ok(s) = std::str::from_utf8(&sb) {
                    if self.syllables.contains(s) {
                        if !found.is_empty() && found != s {
                            return Vec::new();
                        }
                        found = s.to_owned();
                    }
                }
            }
            if found.is_empty() {
                return Vec::new();
            }
            out[idx] = found;
            any_swap = true;
        }
        if any_swap {
            out
        } else {
            Vec::new()
        }
    }

    fn spell(&mut self, text: &str, syl: &[String], fuzzy_mask: u16) -> bool {
        let cps: Vec<char> = text.chars().collect();
        if cps.len() != syl.len() {
            return false;
        }
        for (i, &cp) in cps.iter().enumerate() {
            let rd = match self.lookup(cp) {
                Some(r) => r.to_vec(),
                None => return false,
            };
            let whole = self.syllables.contains(&syl[i]);
            let exact = rd
                .iter()
                .any(|r| if whole { r == &syl[i] } else { r.starts_with(&syl[i]) });
            if exact {
                continue;
            }
            if !whole || fuzzy_mask == 0 {
                return false;
            }
            let vars = Self::variants(&rd, fuzzy_mask);
            let fuzzy_hit = vars
                .iter()
                .any(|v| v.disabled_fuzzy == 0 && v.text == syl[i]);
            if !fuzzy_hit {
                return false;
            }
        }
        true
    }

    fn match_text(
        &mut self,
        text: &str,
        typed: &str,
        fuzzy_mask: u16,
        block_trailing_ng: bool,
    ) -> MatchResult {
        let tb = typed.as_bytes();
        let n = tb.len();
        const EDIT_SHIFT: u32 = 40;
        const CUT_SHIFT: u32 = 32;
        const DIS_SHIFT: u32 = 24;
        const DIS_DBL_SHIFT: u32 = 16;
        const DBL_SHIFT: u32 = 8;
        const INF: u64 = 1u64 << 56;

        let slip = |aimed: u8, j: usize| -> u64 {
            if near_key(aimed, tb[j - 1]) { 1 } else { 2 }
        };
        let extra = |j: usize| -> u64 {
            let left = if j >= 2 { slip(tb[j - 2], j) } else { 2 };
            let right = if j < n { slip(tb[j], j) } else { 2 };
            left.min(right)
        };

        #[derive(Clone)]
        struct Row {
            in_row: Vec<u64>,
            off_row: Vec<u64>,
        }
        let blank = || Row {
            in_row: vec![INF; n + 1],
            off_row: vec![INF; n + 1],
        };
        let least = |r: &Row, j: usize| r.in_row[j].min(r.off_row[j]);
        let add_cost = |v: u64, delta: u64| if v >= INF { INF } else { v + delta };
        let off = |r: &Row, j: usize, c: u64| {
            add_cost(r.in_row[j], c << EDIT_SHIFT).min(add_cost(r.off_row[j], 2u64 << EDIT_SHIFT))
        };
        let excess = |r: &mut Row| {
            for j in 1..=n {
                let cand = off(r, j - 1, extra(j));
                r.off_row[j] = r.off_row[j].min(cand);
            }
        };

        let mut at = blank();
        at.in_row[0] = 0;
        excess(&mut at);

        for c in text.chars() {
            let mut next = blank();
            let rd_opt = self.lookup(c).map(|s| s.to_vec());
            match rd_opt {
                None => {
                    for j in 0..n {
                        for k in (j + 1)..=n.min(j + 6) {
                            next.in_row[k] = next.in_row[k].min(least(&at, j));
                        }
                    }
                    excess(&mut next);
                }
                Some(rd) => {
                    for v in Self::variants(&rd, fuzzy_mask) {
                        let fuzzy_delta = ((v.disabled_fuzzy as u64) << DIS_SHIFT)
                            + ((v.disabled_double_fuzzy as u64) << DIS_DBL_SHIFT)
                            + ((v.double_fuzzy as u64) << DBL_SHIFT)
                            + (v.enabled_fuzzy as u64);
                        let mut skip = at.clone();
                        if fuzzy_delta > 0 {
                            for j in 0..=n {
                                skip.in_row[j] = add_cost(skip.in_row[j], fuzzy_delta);
                                skip.off_row[j] = add_cost(skip.off_row[j], fuzzy_delta);
                            }
                        }
                        let mut have = blank();
                        let mut all_rows = vec![skip.clone()];
                        let rb = v.text.as_bytes();
                        for m in 0..rb.len() {
                            let mut next_skip = blank();
                            let mut next_have = blank();
                            let mut all = blank();
                            for j in 0..=n {
                                next_skip.off_row[j] = off(&skip, j, 1);
                                next_have.off_row[j] = off(&have, j, 1);
                                if j > 0 && rb[m] == tb[j - 1] {
                                    let prev = least(&skip, j - 1).min(least(&have, j - 1));
                                    next_have.in_row[j] = next_have.in_row[j].min(prev);
                                }
                                if j > 0 && rb[m] != tb[j - 1] {
                                    let sc = slip(rb[m], j);
                                    let prev = off(&skip, j - 1, sc).min(off(&have, j - 1, sc));
                                    next_have.off_row[j] = next_have.off_row[j].min(prev);
                                }
                                if m > 0 && j >= 2 && rb[m] == tb[j - 2] && rb[m - 1] == tb[j - 1] {
                                    let swap_v =
                                        add_cost(least(&all_rows[m - 1], j - 2), 1u64 << EDIT_SHIFT);
                                    next_have.in_row[j] = next_have.in_row[j].min(swap_v);
                                }
                            }
                            excess(&mut next_have);
                            for j in 0..=n {
                                all.in_row[j] = next_skip.in_row[j].min(next_have.in_row[j]);
                                all.off_row[j] = next_skip.off_row[j].min(next_have.off_row[j]);
                            }
                            skip = next_skip;
                            have = next_have;
                            all_rows.push(all);
                        }
                        for j in 0..=n {
                            next.in_row[j] = next.in_row[j].min(have.in_row[j]);
                            next.off_row[j] = next.off_row[j].min(have.off_row[j]);
                        }
                    }

                    let cut_delta = if block_trailing_ng { 1u64 << CUT_SHIFT } else { 0 };
                    for r in &rd {
                        let rb = r.as_bytes();
                        for len in 1..rb.len() {
                            let is_ng_fuzzy_cut =
                                len + 1 == rb.len() && r.ends_with("ng") && !r.ends_with("ong");
                            for j in len..=n {
                                if is_ng_fuzzy_cut && (j < n || block_trailing_ng) {
                                    continue;
                                }
                                if &tb[j - len..j] == &rb[..len] {
                                    let v = add_cost(least(&at, j - len), cut_delta);
                                    next.in_row[j] = next.in_row[j].min(v);
                                }
                            }
                        }
                    }
                    excess(&mut next);
                }
            }
            at = next;
            let min_in = at.in_row.iter().copied().min().unwrap_or(INF) >> EDIT_SHIFT;
            let min_off = at.off_row.iter().copied().min().unwrap_or(INF) >> EDIT_SHIFT;
            if min_in > TYPOS as u64 && min_off > TYPOS as u64 {
                return MatchResult {
                    edits: TYPOS + 1,
                    ..Default::default()
                };
            }
        }
        let best = least(&at, n);
        let e = best >> EDIT_SHIFT;
        if e > TYPOS as u64 {
            return MatchResult {
                edits: TYPOS + 1,
                ..Default::default()
            };
        }
        MatchResult {
            edits: e as i32,
            cut_short: ((best >> CUT_SHIFT) & 0xff) as i32,
            enabled_fuzzy: (best & 0xff) as i32,
            double_fuzzy: ((best >> DBL_SHIFT) & 0xff) as i32,
            disabled_fuzzy: ((best >> DIS_SHIFT) & 0xff) as i32,
            disabled_double_fuzzy: ((best >> DIS_DBL_SHIFT) & 0xff) as i32,
        }
    }

    fn edits(&mut self, text: &str, typed: &str, fuzzy_mask: u16) -> i32 {
        self.match_text(text, typed, fuzzy_mask, false).edits
    }

    fn variants(readings: &[String], fuzzy_mask: u16) -> Vec<Variant> {
        let mut out: Vec<Variant> = Vec::new();
        let mut add = |s: String, en: i32, dbl: i32, dis: i32, dis_dbl: i32| {
            if s.is_empty() {
                return;
            }
            for v in &mut out {
                if v.text == s {
                    if (dis, dis_dbl, dbl, en)
                        < (v.disabled_fuzzy, v.disabled_double_fuzzy, v.double_fuzzy, v.enabled_fuzzy)
                    {
                        v.enabled_fuzzy = en;
                        v.double_fuzzy = dbl;
                        v.disabled_fuzzy = dis;
                        v.disabled_double_fuzzy = dis_dbl;
                    }
                    return;
                }
            }
            out.push(Variant {
                text: s,
                enabled_fuzzy: en,
                double_fuzzy: dbl,
                disabled_fuzzy: dis,
                disabled_double_fuzzy: dis_dbl,
            });
        };

        for r in readings {
            let mut init_vars = vec![Variant {
                text: r.clone(),
                enabled_fuzzy: 0,
                double_fuzzy: 0,
                disabled_fuzzy: 0,
                disabled_double_fuzzy: 0,
            }];
            let mut try_swap_prefix = |from: &str, to: &str, enabled: bool, allow_disabled: bool| {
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
                    });
                }
            };
            try_swap_prefix("z", "zh", (fuzzy_mask & fuzzy::Z_ZH) != 0, true);
            try_swap_prefix("zh", "z", (fuzzy_mask & fuzzy::Z_ZH) != 0, true);
            try_swap_prefix("c", "ch", (fuzzy_mask & fuzzy::C_CH) != 0, true);
            try_swap_prefix("ch", "c", (fuzzy_mask & fuzzy::C_CH) != 0, true);
            try_swap_prefix("s", "sh", (fuzzy_mask & fuzzy::S_SH) != 0, true);
            try_swap_prefix("sh", "s", (fuzzy_mask & fuzzy::S_SH) != 0, true);
            try_swap_prefix("l", "n", (fuzzy_mask & fuzzy::L_N) != 0, false);
            try_swap_prefix("n", "l", (fuzzy_mask & fuzzy::L_N) != 0, false);
            try_swap_prefix("f", "h", (fuzzy_mask & fuzzy::F_H) != 0, false);
            try_swap_prefix("h", "f", (fuzzy_mask & fuzzy::F_H) != 0, false);
            try_swap_prefix("r", "l", (fuzzy_mask & fuzzy::R_L) != 0, false);
            try_swap_prefix("l", "r", (fuzzy_mask & fuzzy::R_L) != 0, false);
            try_swap_prefix("k", "g", (fuzzy_mask & fuzzy::K_G) != 0, false);
            try_swap_prefix("g", "k", (fuzzy_mask & fuzzy::K_G) != 0, false);

            for iv in &init_vars {
                add(
                    iv.text.clone(),
                    iv.enabled_fuzzy,
                    iv.double_fuzzy,
                    iv.disabled_fuzzy,
                    iv.disabled_double_fuzzy,
                );
                let mut try_final = |from: &str, to: &str, enabled: bool| {
                    if let Some(stem) = iv.text.strip_suffix(from) {
                        let any_disabled = iv.disabled_fuzzy > 0 || !enabled;
                        let swapped_init = iv.enabled_fuzzy > 0 || iv.disabled_fuzzy > 0;
                        let en_dbl = i32::from(!any_disabled && swapped_init);
                        let dis_dbl = i32::from(any_disabled && swapped_init);
                        add(
                            format!("{stem}{to}"),
                            i32::from(!any_disabled),
                            en_dbl,
                            i32::from(any_disabled),
                            dis_dbl,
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
                {
                    let en = (fuzzy_mask & fuzzy::EN_ENG) != 0;
                    try_final("en", "eng", en);
                    try_final("eng", "en", en);
                }
                {
                    let en = (fuzzy_mask & fuzzy::IN_ING) != 0;
                    try_final("in", "ing", en);
                    try_final("ing", "in", en);
                }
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

fn whole_input(text: &str, syllable_count: usize) -> bool {
    let mut n = 0usize;
    for c in text.chars() {
        if !han(c) {
            return false;
        }
        n += 1;
    }
    n == syllable_count
}

fn keep_rime_first(c: &Candidate) -> bool {
    if c.learned {
        return true;
    }
    if c.partial || c.sentence || c.text.is_empty() {
        return false;
    }
    c.text.bytes().any(|b| b.is_ascii_alphabetic())
}

fn active_preedit_text(p: &Preedit) -> String {
    if let Some(last) = p.segments.last() {
        if last.highlight {
            return last.text.clone();
        }
    }
    p.text()
}

fn locked_prefix_text(p: &Preedit) -> String {
    let mut out = String::new();
    if p.segments.last().is_some_and(|last| last.highlight) {
        for seg in &p.segments[..p.segments.len() - 1] {
            out.push_str(&seg.text);
        }
    }
    out
}

fn digit_of(sym: u32) -> i32 {
    if (b'0' as u32..=b'9' as u32).contains(&sym) {
        (sym - b'0' as u32) as i32
    } else if (keysym::KP_0..=keysym::KP_9).contains(&sym) {
        (sym - keysym::KP_0) as i32
    } else {
        -1
    }
}

fn commits_first(sym: u32) -> bool {
    if !(0x21..=0x7e).contains(&sym) {
        return false;
    }
    let c = sym as u8;
    if c.is_ascii_alphanumeric() {
        return false;
    }
    !matches!(c, b'\'' | b'-' | b'=' | b'[' | b']')
}

fn picks(sym: u32, nine_key: bool) -> bool {
    sym == keysym::SPACE || (!nine_key && digit_of(sym) > 0) || commits_first(sym)
}

#[derive(Clone)]
struct Item {
    candidate: Candidate,
    rime: i32,
    simplified: String,
    misread: bool,
    after_page1: bool,
    deferred: bool,
    page_end: bool,
    code: String,
}

struct Job {
    rev: u64,
    context: String,
    input: String,
    rime: Vec<String>,
    rime_index: Vec<i32>,
    rime_sentence: Vec<bool>,
    traditional: bool,
    rime_extra: Vec<bool>,
    fix: String,
    fix_sentence: bool,
    page_size: i32,
    fuzzy_mask: u16,
    syllables: Vec<String>,
    word: bool,
    has_whole_word: bool,
    nine_key: bool,
    dump: bool,
    score_count: i32,
    dump_rime: Vec<DumpRimeCandidate>,
    session_weights: HashMap<String, f32>,
    session_inject: Vec<(String, f32)>,
}

struct SharedState {
    stop: bool,
    loading: bool,
    model: bool,
    trim_wanted: bool,
    wanted: Option<Job>,
    result: Vec<Item>,
    result_rev: u64,
    asked_rev: u64,
    wait_from: Option<Instant>,
}

impl SharedState {
    fn coming(&self, rev: u64) -> bool {
        self.asked_rev == rev && self.result_rev != rev && (self.model || self.loading)
    }

    fn holding(&self, rev: u64) -> bool {
        if !self.coming(rev) {
            return false;
        }
        self.wait_from
            .is_some_and(|wf| Instant::now().saturating_duration_since(wf) < LIST_WAIT)
    }
}

struct Shared {
    mutex: Mutex<SharedState>,
    wake: Condvar,
    done: Condvar,
    results: AtomicU64,
    rev_now: AtomicU64,
    working: AtomicU64,
}

struct WorkerConfig {
    model: String,
    threads: usize,
    rank_delay: Duration,
    beam: i32,
    readings: String,
    next_words: bool,
    polling: bool,
    max_gen_syllables: i32,
    on_dump: Option<Arc<dyn Fn(&ChineseRankDump) + Send + Sync>>,
    dump_score_count: i32,
    model_offset: i64,
    model_length: i64,
}

pub struct Chinese {
    rime: Arc<Mutex<Box<dyn Engine>>>,
    next_words: bool,
    field_text: bool,
    synchronous: bool,
    beam: i32,
    score_count: i32,
    max_gen_syllables: i32,
    dump_active: Option<Box<dyn Fn() -> bool + Send>>,
    on_dump: Option<Arc<dyn Fn(&ChineseRankDump) + Send + Sync>>,
    dump_score_count: i32,

    field: Field,
    keys: Keys,
    learning: bool,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,
    context: String,
    commit: String,

    rev: u64,
    lock_gen: u64,
    shown: Vec<Item>,
    shown_rev: u64,
    shown_lock_gen: u64,
    model_shown: bool,
    paging: bool,
    shown_composing: bool,
    shown_input: String,
    shown_preedit: String,
    highlight: i32,
    held_until: Option<Instant>,
    shown_result: u64,

    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Chinese {
    fn drop(&mut self) {
        {
            let mut st = self
                .shared
                .mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.stop = true;
            self.shared.rev_now.store(u64::MAX, AtomicOrdering::SeqCst);
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Chinese {
    pub fn new(
        rime: Box<dyn Engine>,
        paths: ChineseModelPaths,
        ready: Option<Box<dyn Fn() + Send>>,
    ) -> Self {
        let rime = Arc::new(Mutex::new(rime));
        let shared = Arc::new(Shared {
            mutex: Mutex::new(SharedState {
                stop: false,
                loading: true,
                model: false,
                trim_wanted: false,
                wanted: None,
                result: Vec::new(),
                result_rev: u64::MAX,
                asked_rev: u64::MAX,
                wait_from: None,
            }),
            wake: Condvar::new(),
            done: Condvar::new(),
            results: AtomicU64::new(0),
            rev_now: AtomicU64::new(0),
            working: AtomicU64::new(u64::MAX),
        });

        let wcfg = WorkerConfig {
            model: paths.model,
            threads: paths.threads.max(1),
            rank_delay: paths.rank_delay,
            beam: paths.beam,
            readings: paths.readings,
            next_words: paths.next_words,
            polling: paths.polling,
            max_gen_syllables: paths.max_gen_syllables,
            on_dump: paths.on_dump.clone(),
            dump_score_count: paths.dump_score_count,
            model_offset: paths.model_offset,
            model_length: paths.model_length,
        };

        let w_rime = Arc::clone(&rime);
        let w_shared = Arc::clone(&shared);
        let worker = match thread::Builder::new()
            .name("sebtype-zh-lm".into())
            .spawn(move || worker_loop(w_rime, w_shared, wcfg, ready))
        {
            Ok(handle) => Some(handle),
            Err(e) => {
                let _ = writeln!(
                    io::stderr(),
                    "sebtype: failed to spawn Chinese LM worker: {e}"
                );
                let mut st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                st.loading = false;
                st.model = false;
                shared.done.notify_all();
                None
            }
        };

        Self {
            rime,
            next_words: paths.next_words,
            field_text: paths.field_text,
            synchronous: paths.synchronous,
            beam: paths.beam,
            score_count: paths.score_count,
            max_gen_syllables: paths.max_gen_syllables,
            dump_active: paths.dump_active,
            on_dump: paths.on_dump,
            dump_score_count: paths.dump_score_count,
            field: Field::Text,
            keys: Keys::Letters,
            learning: true,
            recent: None,
            recent_scope: String::new(),
            context: String::new(),
            commit: String::new(),
            rev: 0,
            lock_gen: 0,
            shown: Vec::new(),
            shown_rev: u64::MAX,
            shown_lock_gen: 0,
            model_shown: false,
            paging: false,
            shown_composing: false,
            shown_input: String::new(),
            shown_preedit: String::new(),
            highlight: 0,
            held_until: None,
            shown_result: 0,
            shared,
            worker,
        }
    }

    fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.context.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.context.clone();
        };
        let rec = recent.recent_text(&self.recent_scope, CONTEXT_BYTES);
        RecentContext::compose_context(&rec, &self.context, CONTEXT_BYTES)
    }

    fn sync_base_context(&self, after: &str, selection: bool) {
        let mut eff = String::new();
        if self.field != Field::Password {
            if !self.context.is_empty() {
                eff = self.context.clone();
            } else if self.field == Field::Text && !self.recent_scope.is_empty() {
                if let Some(ref recent) = self.recent {
                    eff = recent.recent_text(&self.recent_scope, 64);
                }
            }
        }
        let tail = RecentContext::utf8_tail(&eff, 64);
        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
        let simp = if tail.is_empty() {
            String::new()
        } else {
            rime.to_simplified(&tail)
        };
        rime.set_context(&simp, after, selection);
    }

    fn current_active_input(rime: &mut dyn Engine, p: &Preedit) -> String {
        let locked = locked_prefix_text(p);
        let inp = rime.active_input();
        if !locked.is_empty() && inp == rime.input() {
            let extracted: String = active_preedit_text(p)
                .chars()
                .filter(|&c| {
                    c.is_ascii_lowercase() || ('2'..='9').contains(&c) || c == '\''
                })
                .collect();
            if !extracted.is_empty() {
                return extracted;
            }
        }
        inp
    }

    fn preedit_for_model_text(&self, simplified: &str) -> Preedit {
        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
        let mut base = rime.preedit();
        if base.segments.is_empty()
            || !base.segments.last().unwrap().highlight
            || self.keys == Keys::NineKey
        {
            return base;
        }
        let old_active = base.segments.last().unwrap().text.clone();
        let mut letters = String::with_capacity(old_active.len());
        for c in old_active.chars() {
            if c.is_ascii_lowercase() {
                letters.push(c);
            } else if c != ' ' {
                return base;
            }
        }
        let cps: Vec<char> = simplified.chars().collect();
        if letters.is_empty() || cps.is_empty() || cps.len() > 16 || !cps.iter().copied().all(han) {
            return base;
        }
        let mut rds: Vec<Vec<String>> = Vec::with_capacity(cps.len());
        for &cp in &cps {
            let r = rime.char_readings(cp);
            if r.is_empty() {
                return base;
            }
            rds.push(r);
        }
        drop(rime);

        let mut parts: Vec<String> = Vec::with_capacity(cps.len());
        let mut steps = 0i32;
        fn dfs(
            rds: &[Vec<String>],
            letters: &str,
            idx: usize,
            pos: usize,
            parts: &mut Vec<String>,
            steps: &mut i32,
        ) -> bool {
            *steps += 1;
            if *steps > 256 {
                return false;
            }
            if idx == rds.len() {
                return pos == letters.len();
            }
            for r in &rds[idx] {
                if !r.is_empty() && letters[pos..].starts_with(r.as_str()) {
                    parts.push(r.clone());
                    if dfs(rds, letters, idx + 1, pos + r.len(), parts, steps) {
                        return true;
                    }
                    parts.pop();
                }
            }
            false
        }
        if !dfs(&rds, &letters, 0, 0, &mut parts, &mut steps) {
            return base;
        }
        let spaced = parts.join(" ");
        if spaced != old_active {
            let locked_bytes: usize = base.segments[..base.segments.len() - 1]
                .iter()
                .map(|s| s.text.len())
                .sum();
            if base.cursor > locked_bytes as i32 {
                let old_off = (base.cursor as usize) - locked_bytes;
                let target_letters = old_active
                    .bytes()
                    .take(old_off)
                    .filter(|b| b.is_ascii_lowercase())
                    .count();
                let mut seen_letters = 0usize;
                let mut new_off = 0usize;
                let sb = spaced.as_bytes();
                while new_off < sb.len() && seen_letters < target_letters {
                    if sb[new_off].is_ascii_lowercase() {
                        seen_letters += 1;
                    }
                    new_off += 1;
                }
                base.cursor = (locked_bytes + new_off) as i32;
            }
            base.segments.last_mut().unwrap().text = spaced;
        }
        base
    }

    fn catch_up(&mut self) {
        {
            let _trace = TraceSection::new(c"SebType space");
            let outcome;
            let mut st = self
                .shared
                .mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if st.result_rev == self.rev {
                outcome = c"ready";
            } else if !st.holding(self.rev) {
                outcome = c"skipped";
            } else {
                let deadline = st.wait_from.unwrap() + LIST_WAIT;
                let mut timed_out = false;
                while st.holding(self.rev) {
                    let now = Instant::now();
                    if now >= deadline {
                        timed_out = true;
                        break;
                    }
                    let (guard, res) = self
                        .shared
                        .done
                        .wait_timeout(st, deadline.saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner());
                    st = guard;
                    if res.timed_out() {
                        timed_out = st.holding(self.rev);
                        break;
                    }
                }
                outcome = if timed_out { c"late" } else { c"waited" };
            }
            let _mark = TraceSection::new(outcome);
        }
        let ps = self.rime.lock().unwrap_or_else(|e| e.into_inner()).page_size().max(1);
        self.list(ps + 1, true);
    }

    fn list(&mut self, max: i32, allow_hold: bool) {
        let mut items: Vec<Item> = Vec::new();
        let model: Option<Vec<Item>>;
        {
            let mut st = self
                .shared
                .mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.shown_result = self.shared.results.load(AtomicOrdering::SeqCst);
            if st.result_rev == self.rev {
                model = Some(st.result.clone());
            } else if allow_hold
                && self.keys != Keys::NineKey
                && self.shown_lock_gen == self.lock_gen
                && st.holding(self.rev)
            {
                self.held_until = st.wait_from.map(|wf| wf + LIST_WAIT);
                return;
            } else {
                model = None;
            }
            self.held_until = None;
            if !st.coming(self.rev) {
                st.wait_from = None;
            }
        }

        // Over-fetch from Rime by the number of deferred model items so omitting deferred full-span candidates
        // once prefixes begin never leaves shown_ shorter than max (#877).
        let deferred_count: i32 = model
            .as_ref()
            .map_or(0, |m| m.iter().filter(|it| it.deferred).count() as i32);
        let fetch_max = max.saturating_add(deferred_count);

        let (raw_page_size, rime, pre_now, composing_now, active_inp_now) = {
            let mut eng = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let ps = eng.page_size();
            let misread_after = 2 * ps;
            let cands = eng.candidates(fetch_max.max(misread_after));
            let pre = eng.preedit();
            let comp = eng.composing();
            let inp = Self::current_active_input(eng.as_mut(), &pre);
            (ps, cands, pre, comp, inp)
        };

        let page_size = raw_page_size.max(1);
        let page_end_at = (page_size - 1) as usize;
        let misread_after = (2 * raw_page_size).max(0) as usize;

        let mut misread: Vec<Item> = Vec::new();
        let mut after_page: Vec<Item> = Vec::new();
        let mut deferred: Vec<Item> = Vec::new();
        let mut page_end: Vec<Item> = Vec::new();
        let mut deferred_rime: Vec<i32> = Vec::new();

        let pc_mode = !self.next_words;
        // Cap the Rime presence check for misread/afterPage1 demotions to a fixed head window (at most 32)
        // so list(33) and list(128) always produce identical candidate ordering in the 32-candidate prefix.
        let rime_presence_len = rime.len().min(misread_after.max(32));
        let in_rime_head = |text: &str| -> bool {
            rime[..rime_presence_len].iter().any(|c| c.text == text)
        };
        let has_kept_rime = model.as_ref().is_some_and(|m| {
            m.iter()
                .any(|it| it.rime >= 0 && !it.deferred && !it.misread && !it.after_page1)
        });

        let push_item = |items: &mut Vec<Item>,
                         page_end: &mut Vec<Item>,
                         after_page: &mut Vec<Item>,
                         it: Item| {
            items.push(it);
            if !page_end.is_empty() && items.len() >= page_end_at {
                items.append(page_end);
            }
            if !after_page.is_empty() && items.len() >= page_size as usize {
                items.append(after_page);
            }
        };

        let model_present = model.is_some();
        if let Some(m) = model {
            for mut it in m {
                if it.rime >= 0 && (it.rime as usize) < rime.len() {
                    it.candidate.learned = rime[it.rime as usize].learned;
                }
                if it.deferred
                    && !(it.rime == 0 && !rime.is_empty() && (rime[0].learned || !has_kept_rime))
                {
                    if it.rime >= 0 {
                        deferred_rime.push(it.rime);
                    }
                    deferred.push(it);
                } else if it.page_end {
                    if items.len() >= page_end_at {
                        items.push(it);
                    } else {
                        page_end.push(it);
                    }
                } else if it.after_page1 && !in_rime_head(&it.candidate.text) {
                    if items.len() >= page_size as usize {
                        items.push(it);
                    } else {
                        after_page.push(it);
                    }
                } else if it.misread && !in_rime_head(&it.candidate.text) {
                    misread.push(it);
                } else {
                    push_item(&mut items, &mut page_end, &mut after_page, it);
                }
            }
        }

        let n_syls = syllables(&active_preedit_text(&pre_now));
        let mut after: i32 = -1;
        if !misread.is_empty() {
            for (i, c) in rime.iter().enumerate().take(misread_after) {
                if !c.partial && whole_input(&c.text, n_syls) {
                    after = i as i32;
                } else if after >= 0 {
                    break;
                }
            }
        }
        let misread_min_items = 3usize.min(rime.len());
        let add_misread = |items: &mut Vec<Item>,
                           page_end: &mut Vec<Item>,
                           after_page: &mut Vec<Item>,
                           misread: &mut Vec<Item>| {
            for m in misread.drain(..) {
                push_item(items, page_end, after_page, m);
            }
        };
        let finish_full_span_tier = |items: &mut Vec<Item>,
                                     page_end: &mut Vec<Item>,
                                     after_page: &mut Vec<Item>,
                                     misread: &mut Vec<Item>,
                                     deferred: &mut Vec<Item>,
                                     drop_deferred: bool,
                                     end_of_list: bool| {
            items.append(page_end);
            add_misread(items, page_end, after_page, misread);
            if items.len() >= page_size as usize {
                items.append(after_page);
            } else if pc_mode {
                after_page.clear();
            } else if end_of_list {
                items.append(after_page);
            }
            if drop_deferred {
                deferred.clear();
            } else {
                items.append(deferred);
            }
        };

        if after < 0 {
            add_misread(&mut items, &mut page_end, &mut after_page, &mut misread);
        }
        let mut entered_prefixes = false;
        for (i, rc) in rime.iter().enumerate() {
            if rc.partial && !entered_prefixes {
                entered_prefixes = true;
                finish_full_span_tier(
                    &mut items,
                    &mut page_end,
                    &mut after_page,
                    &mut misread,
                    &mut deferred,
                    true,
                    false,
                );
            }
            if deferred_rime.contains(&(i as i32)) {
                if !misread.is_empty()
                    && (i as i32) >= after
                    && items.len() >= misread_min_items
                {
                    add_misread(&mut items, &mut page_end, &mut after_page, &mut misread);
                }
                continue;
            }
            let already_present = items.iter().any(|it| it.rime == i as i32)
                || page_end.iter().any(|it| it.rime == i as i32);
            if !already_present {
                if let Some(same) = items
                    .iter_mut()
                    .find(|it| it.rime < 0 && it.candidate.text == rc.text)
                {
                    same.rime = i as i32;
                    same.candidate.comment = rc.comment.clone();
                    same.candidate.learned = rc.learned;
                } else if let Some(same_page) = page_end
                    .iter_mut()
                    .find(|it| it.rime < 0 && it.candidate.text == rc.text)
                {
                    same_page.rime = i as i32;
                    same_page.candidate.comment = rc.comment.clone();
                    same_page.candidate.learned = rc.learned;
                } else if let Some(same_def) = deferred
                    .iter_mut()
                    .find(|it| it.rime < 0 && it.candidate.text == rc.text)
                {
                    same_def.rime = i as i32;
                    same_def.candidate.comment = rc.comment.clone();
                    same_def.candidate.learned = rc.learned;
                } else {
                    push_item(
                        &mut items,
                        &mut page_end,
                        &mut after_page,
                        Item {
                            candidate: rc.clone(),
                            rime: i as i32,
                            simplified: String::new(),
                            misread: false,
                            after_page1: false,
                            deferred: false,
                            page_end: false,
                            code: String::new(),
                        },
                    );
                }
            }
            if !misread.is_empty() && (i as i32) >= after && items.len() >= misread_min_items {
                add_misread(&mut items, &mut page_end, &mut after_page, &mut misread);
            }
        }
        finish_full_span_tier(
            &mut items,
            &mut page_end,
            &mut after_page,
            &mut misread,
            &mut deferred,
            entered_prefixes,
            true,
        );

        if model_present && !rime.is_empty() && keep_rime_first(&rime[0]) {
            if let Some(at) = items.iter().position(|it| it.rime == 0) {
                items[..=at].rotate_right(1);
            }
        }

        self.shown = items;
        self.shown_rev = self.rev;
        self.shown_lock_gen = self.lock_gen;
        self.shown_composing = composing_now;
        self.shown_input = active_inp_now;
        self.shown_preedit = pre_now.text();
        self.model_shown = model_present;
    }

    fn correction(rime: &mut dyn Engine, input: &str) -> (String, bool) {
        let _trace = TraceSection::new(c"SebType zh fixes");
        for c in rime.corrections(input, 4) {
            if !c.text.is_empty() && c.text.chars().all(han) {
                return (c.text, c.sentence);
            }
        }
        (String::new(), false)
    }

    fn pick(&mut self, index: i32) {
        if index < 0 {
            return;
        }
        if (index as usize) >= self.shown.len() {
            {
                let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                rime.select_at(index);
            }
            self.changed();
            return;
        }
        let mut item = self.shown[index as usize].clone();
        if self.shown_rev != self.rev {
            let (composing_now, cur_pre, cur_input, cands) = {
                let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
                let comp = rime.composing();
                let pre = rime.preedit();
                let inp = Self::current_active_input(rime.as_mut(), &pre);
                let cs = rime.candidates(TEACH_CANDIDATES);
                (comp, pre, inp, cs)
            };
            if (self.shown_composing && !composing_now) || self.shown_lock_gen != self.lock_gen {
                return;
            }
            if self.keys == Keys::NineKey
                && (self.shown_input != cur_input || self.shown_preedit != cur_pre.text())
            {
                return;
            }
            item.rime = cands
                .iter()
                .position(|c| c.text == item.candidate.text)
                .map_or(-1, |pos| pos as i32);
            if self.shown_input != cur_input {
                item.code.clear();
            }
        }
        let composing_now = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        let _trace = TraceSection::new(c"SebType zh pick");
        let _mark = TraceSection::new(if !composing_now {
            c"next word"
        } else if !self.model_shown {
            c"rime"
        } else if item.rime >= 0 {
            c"model: rime's"
        } else {
            c"model: own"
        });
        if item.rime >= 0 {
            self.rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .select_at(item.rime);
        } else if composing_now {
            self.teach(&item);
        } else {
            self.commit.push_str(&item.candidate.text);
            let txt = item.candidate.text.clone();
            self.remember(&txt);
        }
        self.changed();
    }

    fn teach(&mut self, item: &Item) {
        let want = &item.candidate.text;
        let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
        let locked_prefix = locked_prefix_text(&rime.preedit());
        let mut left = want.as_str();
        let mut taught = false;
        if self.learning && !item.code.is_empty() {
            rime.learn(&item.code, &item.simplified);
        } else if self.learning {
            for _ in 0..32 {
                if left.is_empty() || !rime.composing() {
                    break;
                }
                let mut best: i32 = -1;
                let mut best_size = 0usize;
                let cands = rime.candidates(TEACH_CANDIDATES);
                for (i, c) in cands.iter().enumerate() {
                    if c.text.len() > best_size && left.starts_with(&c.text) {
                        best = i as i32;
                        best_size = c.text.len();
                    }
                }
                if best < 0 {
                    break;
                }
                rime.select_at(best);
                left = &left[best_size..];
                if !rime.composing() {
                    taught = left.is_empty();
                }
            }
        }
        let _ = rime.take_commit();
        if !taught {
            rime.clear();
        }
        drop(rime);
        let full_commit = format!("{locked_prefix}{want}");
        self.commit.push_str(&full_commit);
        self.remember(&full_commit);
    }

    fn remember(&mut self, committed: &str) {
        if committed.is_empty() || self.field == Field::Password {
            return;
        }
        self.context.push_str(committed);
        self.trim_context();
    }

    fn trim_context(&mut self) {
        if self.context.len() <= CONTEXT_BYTES {
            return;
        }
        let bytes = self.context.as_bytes();
        let mut cut = bytes.len() - CONTEXT_BYTES;
        while cut < bytes.len() && (bytes[cut] & 0xc0) == 0x80 {
            cut += 1;
        }
        self.context.drain(..cut);
    }

    fn collect(&mut self) {
        let rime_commit = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_commit();
        self.commit.push_str(&rime_commit);
        self.remember(&rime_commit);
    }

    fn changed(&mut self) {
        self.collect();
        self.sync_base_context("", false);
        self.rev = self.rev.wrapping_add(1);
        self.model_shown = false;
        self.highlight = 0;

        let want_dump = self.on_dump.is_some()
            && self.dump_active.as_ref().is_none_or(|f| f());

        let (composing, latin, traditional) = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            (rime.composing(), rime.latin(), rime.alternate())
        };
        let text = self.field == Field::Text && !latin;

        let mut job = Job {
            rev: self.rev,
            context: self.context.clone(),
            input: String::new(),
            rime: Vec::new(),
            rime_index: Vec::new(),
            rime_sentence: Vec::new(),
            traditional,
            rime_extra: Vec::new(),
            fix: String::new(),
            fix_sentence: false,
            page_size: 0,
            fuzzy_mask: 0,
            syllables: Vec::new(),
            word: false,
            has_whole_word: false,
            nine_key: false,
            dump: false,
            score_count: 0,
            dump_rime: Vec::new(),
            session_weights: HashMap::new(),
            session_inject: Vec::new(),
        };

        if composing {
            let eff_ctx = self.effective_lm_context();
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let p = rime.preedit();
            let has_active = p.segments.last().is_some_and(|s| s.highlight);
            let locked_prefix = locked_prefix_text(&p);
            let active_pre = active_preedit_text(&p);
            job.context = eff_ctx;
            if !locked_prefix.is_empty() {
                job.context.push_str(&locked_prefix);
            }
            job.input = Self::current_active_input(rime.as_mut(), &p);
            let n = syllables(&active_pre);
            let alpha_input = job
                .input
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'\'');
            let nine_key_input = self.keys == Keys::NineKey
                && !alpha_input
                && job
                    .input
                    .bytes()
                    .all(|b| (b'2'..=b'9').contains(&b) || b == b'\'');
            let has_han_ctx = job.context.chars().any(han);
            let mut default_scored = if !self.next_words { SCORED_PC } else { SCORED };
            if has_han_ctx && alpha_input && !nine_key_input && (1..=3).contains(&n) {
                default_scored = if !self.next_words {
                    SCORED_PC_CTX_SHORT
                } else if n == 2 {
                    SCORED_CTX_TWO
                } else {
                    SCORED_CTX_SHORT
                };
            }
            let scored = if self.score_count > 0 {
                self.score_count
            } else {
                default_scored
            };
            if !text
                || !has_active
                || job.input.is_empty()
                || job.input.len() > MAX_LETTERS
                || (!alpha_input && !nine_key_input)
            {
                let dump_opt = if want_dump {
                    let page_size = rime.page_size();
                    let fetch = 13.max(self.dump_score_count).max(2 * page_size);
                    let base = rime.candidates(fetch);
                    let mut d = ChineseRankDump {
                        ranked: false,
                        alone: !job.context.chars().any(han),
                        word: false,
                        syllables: n as i32,
                        letters: job.input.bytes().filter(|&b| b != b'\'').count() as i32,
                        page_size,
                        score_count: scored,
                        beam: if self.beam > 0 {
                            self.beam
                        } else if self.beam < 0 {
                            0
                        } else {
                            BEAM
                        },
                        max_gen_syllables: self.max_gen_syllables,
                        traditional: job.traditional,
                        rime: Vec::with_capacity(base.len()),
                        generated: Vec::new(),
                        fix: None,
                    };
                    for (i, c) in base.into_iter().enumerate() {
                        let whole = !c.partial && whole_input(&c.text, n);
                        d.rime.push(DumpRimeCandidate {
                            index: i as i32,
                            simplified: c.text.clone(),
                            text: c.text,
                            whole,
                            learned: c.learned,
                            sentence: c.sentence,
                            scored: false,
                            cond: 0.0,
                            plain: 0.0,
                        });
                    }
                    Some(d)
                } else {
                    None
                };
                drop(rime);
                self.want(None);
                if let (Some(d), Some(ref cb)) = (dump_opt, &self.on_dump) {
                    cb(&d);
                }
                return;
            }

            job.nine_key = nine_key_input;
            job.fuzzy_mask = rime.fuzzy_pinyin();
            job.syllables = syllable_list(&active_pre);
            let rime_cands = rime.candidates(scored);
            let is_nine_key_whole = |c: &Candidate| -> bool {
                !c.partial && !c.text.is_empty() && c.text.chars().all(han)
            };
            let is_whole = |c: &Candidate| -> bool {
                if job.nine_key {
                    is_nine_key_whole(c)
                } else {
                    !c.partial && whole_input(&c.text, n)
                }
            };
            let pull_pure_sent =
                !job.nine_key && !rime_cands.is_empty() && n == 3 && rime_cands[0].sentence;
            let pull_ctx_homophone = !job.nine_key
                && !rime_cands.is_empty()
                && has_han_ctx
                && (2..=3).contains(&n)
                && !rime_cands[0].sentence;
            let mut saw_partial = false;
            for (i, rc) in rime_cands.iter().enumerate() {
                if rc.partial {
                    saw_partial = true;
                }
                if is_whole(rc) {
                    job.rime.push(rc.text.clone());
                    job.rime_index.push(i as i32);
                    job.rime_sentence.push(rc.sentence);
                    job.rime_extra.push(pull_ctx_homophone && saw_partial);
                }
            }
            if (pull_pure_sent || pull_ctx_homophone) && (job.rime.len() as i32) < scored {
                let fetch_more = if pull_ctx_homophone {
                    (scored + 14).max(24)
                } else {
                    scored.max(14)
                };
                let more = rime.candidates(fetch_more);
                for (i, mc) in more.iter().enumerate().skip(rime_cands.len()) {
                    if (job.rime.len() as i32) >= scored {
                        break;
                    }
                    if mc.partial {
                        saw_partial = true;
                    }
                    if is_whole(mc) && (!pull_ctx_homophone || !mc.sentence) {
                        job.rime.push(mc.text.clone());
                        job.rime_index.push(i as i32);
                        job.rime_sentence.push(mc.sentence);
                        job.rime_extra.push(pull_ctx_homophone && saw_partial);
                    }
                }
            }
            job.word = !rime_cands.is_empty()
                && !rime_cands[0].sentence
                && is_whole(&rime_cands[0]);
            job.has_whole_word = !job.nine_key
                && n >= 2
                && rime_cands
                    .iter()
                    .any(|c| !c.sentence && !c.partial && whole_input(&c.text, n));
            if !job.nine_key && rime.corrects() {
                job.page_size = rime.page_size();
                let (fix_t, fix_s) = Self::correction(rime.as_mut(), &job.input);
                job.fix = fix_t;
                job.fix_sentence = fix_s;
            }
            if self.learning && !self.recent_scope.is_empty() {
                if let Some(ref recent) = self.recent {
                    for t in &job.rime {
                        let simp = if job.traditional {
                            rime.to_simplified(t)
                        } else {
                            t.clone()
                        };
                        let w1 = recent.recency_weight(&self.recent_scope, t, Some(Lang::Chinese));
                        let w2 = if simp != *t {
                            recent.recency_weight(&self.recent_scope, &simp, Some(Lang::Chinese))
                        } else {
                            0.0
                        };
                        let w = w1.max(w2);
                        if w > 0.0 {
                            job.session_weights
                                .entry(simp)
                                .and_modify(|cur| *cur = cur.max(w))
                                .or_insert(w);
                        }
                    }
                    if !job.nine_key {
                        let raw_letters: String =
                            job.input.chars().filter(|&c| c != '\'').collect();
                        if !raw_letters.is_empty() {
                            let matches = recent.matching_entries(
                                &self.recent_scope,
                                &raw_letters,
                                6,
                                Some(Lang::Chinese),
                            );
                            for m in matches {
                                let simp = if job.traditional {
                                    rime.to_simplified(&m.text)
                                } else {
                                    m.text.clone()
                                };
                                if !whole_input(&simp, n) {
                                    continue;
                                }
                                job.session_weights
                                    .entry(simp.clone())
                                    .and_modify(|cur| *cur = cur.max(m.weight))
                                    .or_insert(m.weight);
                                let already_in_rime = job.rime.iter().any(|rt| {
                                    let rs = if job.traditional {
                                        rime.to_simplified(rt)
                                    } else {
                                        rt.clone()
                                    };
                                    rs == simp
                                });
                                let already_injected =
                                    job.session_inject.iter().any(|si| si.0 == simp);
                                if !already_in_rime
                                    && !already_injected
                                    && job.session_inject.len() < 3
                                {
                                    job.session_inject.push((simp, m.weight));
                                }
                            }
                        }
                    }
                }
            }
            if want_dump {
                job.dump = true;
                job.score_count = scored;
                if job.page_size <= 0 {
                    job.page_size = rime.page_size();
                }
                let fetch = 13.max(self.dump_score_count).max(2 * job.page_size);
                let full = rime.candidates(fetch);
                for (i, fc) in full.into_iter().enumerate() {
                    let w = is_whole(&fc);
                    job.dump_rime.push(DumpRimeCandidate {
                        index: i as i32,
                        simplified: fc.text.clone(),
                        text: fc.text,
                        whole: w,
                        learned: fc.learned,
                        sentence: fc.sentence,
                        scored: false,
                        cond: 0.0,
                        plain: 0.0,
                    });
                }
            }
            drop(rime);
        } else if !text || !self.next_words || self.context.ends_with('\n') {
            self.shown.clear();
            self.shown_rev = self.rev;
            self.shown_composing = false;
            self.shown_input.clear();
            self.shown_preedit.clear();
            self.held_until = None;
            self.want(None);
            return;
        } else if !self.context.is_empty() {
            job.context = self.effective_lm_context();
        }
        self.want(Some(job));
    }

    fn want(&mut self, job: Option<Job>) {
        let mut st = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let asked = job.is_some();
        st.wanted = job;
        self.shared.rev_now.store(self.rev, AtomicOrdering::SeqCst);
        if !asked {
            st.wait_from = None;
            return;
        }
        st.asked_rev = self.rev;
        if st.wait_from.is_none() {
            st.wait_from = Some(Instant::now());
        }
        let before = self.shared.results.load(AtomicOrdering::SeqCst);
        self.shared.wake.notify_all();
        if self.synchronous {
            while !((st.result_rev == self.rev
                && self.shared.results.load(AtomicOrdering::SeqCst) != before)
                || (!st.loading && !st.model))
            {
                st = self
                    .shared
                    .done
                    .wait(st)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

impl Engine for Chinese {
    fn key(&mut self, k: &Key) -> bool {
        let plain = !k.release && (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
        let nine_key = self.keys == Keys::NineKey;
        let composing_before = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if plain
            && composing_before
            && (self.shown_rev != self.rev || !self.model_shown)
            && picks(k.sym, nine_key)
        {
            self.catch_up();
        }
        let composing_now = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if plain && composing_now && self.model_shown {
            let size = self
                .rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .page_size()
                .max(1);
            let start = self.highlight / size * size;
            let digit = digit_of(k.sym) - 1;
            if k.sym == keysym::SPACE {
                let h = self.highlight;
                self.pick(h);
                return true;
            }
            if !nine_key && digit >= 0 && digit < size {
                if ((start + digit) as usize) < self.shown.len() {
                    self.pick(start + digit);
                }
                return true;
            }
            if k.sym == keysym::UP || k.sym == keysym::DOWN {
                let target = self.highlight + if k.sym == keysym::UP { -1 } else { 1 };
                self.highlight_at(target);
                return true;
            }
            if k.sym == keysym::PAGE_UP
                || k.sym == keysym::PAGE_DOWN
                || k.sym == b'-' as u32
                || k.sym == b'=' as u32
            {
                self.change_page(k.sym == keysym::PAGE_DOWN || k.sym == b'=' as u32);
                return true;
            }
            if commits_first(k.sym) {
                let h = self.highlight;
                self.pick(h);
            }
        }
        let (was_composing, taken) = {
            let mut rime = self.rime.lock().unwrap_or_else(|e| e.into_inner());
            let c = rime.composing();
            let t = rime.key(k);
            (c, t)
        };
        if !k.release && !taken && !was_composing && !self.field_text && !is_modifier(k.sym) {
            let no_mod = (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
            if no_mod && k.sym == keysym::BACK_SPACE {
                RecentContext::pop_last_utf8_char(&mut self.context);
            } else if no_mod && (k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER) {
                self.context.clear();
            } else if no_mod && (0x20..0x7f).contains(&k.sym) {
                let ch = (k.sym as u8 as char).to_string();
                self.remember(&ch);
            } else {
                self.context.clear();
            }
        }
        if !k.release {
            self.changed();
        }
        taken
    }

    fn take_commit(&mut self) -> String {
        self.collect();
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if composing {
            if self.model_shown && self.shown_rev == self.rev && !self.shown.is_empty() {
                if self.shown[0].rime >= 0 {
                    return self
                        .rime
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .preedit_for(self.shown[0].rime);
                }
                if !self.shown[0].simplified.is_empty() {
                    let simp = self.shown[0].simplified.clone();
                    return self.preedit_for_model_text(&simp);
                }
            }
            let ready_top = {
                let st = self
                    .shared
                    .mutex
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if st.result_rev == self.rev
                    && !st.result.is_empty()
                    && !st.result[0].misread
                {
                    Some((st.result[0].rime, st.result[0].simplified.clone()))
                } else {
                    None
                }
            };
            if let Some((top_rime, top_simplified)) = ready_top {
                let first_rime = self
                    .rime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .candidates(1);
                if !first_rime.is_empty() && keep_rime_first(&first_rime[0]) {
                    return self
                        .rime
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .preedit_for(0);
                }
                if top_rime >= 0 {
                    return self
                        .rime
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .preedit_for(top_rime);
                }
                if !top_simplified.is_empty() {
                    return self.preedit_for_model_text(&top_simplified);
                }
            }
        }
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .preedit()
    }

    fn aux(&mut self) -> String {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).aux()
    }

    fn composing(&mut self) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing()
    }

    fn unfinished(&mut self) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unfinished()
    }

    fn flush(&mut self) {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if composing && (self.shown_rev != self.rev || !self.model_shown) {
            self.catch_up();
        }
        let composing_after = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if composing_after && self.model_shown && self.shown_rev == self.rev && !self.shown.is_empty()
        {
            let h = self.highlight;
            self.pick(h);
        }
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).flush();
        self.changed();
    }

    fn flush_input(&mut self) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush_input();
        self.changed();
    }

    fn clear(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if !self.field_text {
            self.context.clear();
        }
        self.changed();
    }

    fn page_size(&mut self) -> i32 {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
    }

    fn page(&mut self) -> Page {
        let _ = self.candidate_at(0);
        let size = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
            .max(1);
        let need = self.highlighted().max(0) / size * size + size + 1;
        if (self.shown.len() as i32) < need {
            self.list(need, true);
        }
        self.paging = true;
        let p = pager::default_page(self);
        self.paging = false;
        p
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if index < 0 {
            return None;
        }
        let cur_results = self.shared.results.load(AtomicOrdering::SeqCst);
        if !self.paging
            && ((self.shown.len() as i32) <= index
                || self.shown_rev != self.rev
                || self.shown_result != cur_results)
        {
            let ps = self
                .rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .page_size()
                .max(1);
            self.list(index + 1 + ps, true);
        }
        self.shown.get(index as usize).map(|it| it.candidate.clone())
    }

    fn highlighted(&mut self) -> i32 {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if self.model_shown && composing {
            return self.highlight;
        }
        let h = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .highlighted();
        for (i, it) in self.shown.iter().enumerate() {
            if it.rime == h {
                return i as i32;
            }
        }
        h
    }

    fn try_typing(&mut self, text: &str, max: i32, field: Field) -> Vec<Candidate> {
        let list = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_typing(text, max, field);
        self.changed();
        list
    }

    fn select_at(&mut self, index: i32) {
        self.pick(index);
    }

    fn highlight_at(&mut self, index: i32) {
        let composing = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .composing();
        if self.model_shown && composing {
            if self.candidate_at(index).is_some() {
                self.highlight = index;
            }
            return;
        }
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .highlight_at(index);
        self.changed();
    }

    fn label(&mut self, index_on_page: i32) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .label(index_on_page)
    }

    fn latin(&mut self) -> bool {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).latin()
    }

    fn set_latin(&mut self, on: bool) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_latin(on);
        self.changed();
    }

    fn shift_tap_switches(&mut self, sym: u32) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shift_tap_switches(sym)
    }

    fn alternate(&mut self) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .alternate()
    }

    fn set_alternate(&mut self, on: bool) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_alternate(on);
        self.changed();
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        self.list(max, true);
        self.shown.iter().map(|it| it.candidate.clone()).collect()
    }

    fn set_field(&mut self, field: Field) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_field(field);
        self.field = field;
        if field == Field::Password {
            self.context.clear();
        }
        self.sync_base_context("", false);
        self.changed();
    }

    fn set_keys(&mut self, keys: Keys, landscape: bool) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_keys(keys, landscape);
        if self.keys != keys {
            self.keys = keys;
            self.changed();
        }
    }

    fn syllable_prefixes(&mut self) -> Vec<String> {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .syllable_prefixes()
    }

    fn select_syllable_prefix(&mut self, index: i32) -> bool {
        let ok = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .select_syllable_prefix(index);
        if !ok {
            return false;
        }
        self.lock_gen += 1;
        self.changed();
        let ps = self
            .rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_size()
            .max(1);
        self.list(ps * 2, false);
        true
    }

    fn reset_digit_separator(&mut self) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_digit_separator();
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        if before.as_bytes().last().is_none_or(|&b| !b.is_ascii_digit()) {
            self.rime
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reset_digit_separator();
        }
        self.context = if self.field == Field::Password {
            String::new()
        } else {
            before.to_owned()
        };
        self.trim_context();
        self.sync_base_context(after, selection);
        self.changed();
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_recent_context(recent.clone(), scope);
        let same_ptr = match (&self.recent, &recent) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same_ptr && self.recent_scope == scope {
            return;
        }
        self.recent = recent;
        self.recent_scope = scope.to_owned();
        {
            let mut st = self
                .shared
                .mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.result.clear();
            st.result_rev = u64::MAX;
        }
        self.sync_base_context("", false);
        self.changed();
    }

    fn move_cursor(&mut self, chars: i32) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .move_cursor(chars);
        self.changed();
    }

    fn undo(&mut self) -> bool {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).undo()
    }

    fn take_edit(&mut self) -> Edit {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_edit()
    }

    fn apply_settings(&mut self, settings: &Settings, learning: bool) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_settings(settings, learning);
        self.learning = learning;
        self.changed();
    }

    fn forget(&mut self) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget();
        self.context.clear();
        self.sync_base_context("", false);
        self.changed();
    }

    fn forget_error(&self) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget_error()
    }

    fn reload(&mut self) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reload();
    }

    fn deploy(&mut self) {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .deploy();
        self.changed();
    }

    fn save(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).save();
    }

    fn trim(&mut self) {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).trim();
        let mut st = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.model && st.wanted.is_none() {
            st.trim_wanted = true;
            self.shared.wake.notify_one();
        }
    }

    fn busy(&mut self) -> bool {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).busy()
    }

    fn available(&mut self) -> bool {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .available()
    }

    fn updating(&mut self) -> bool {
        let st = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.coming(self.rev)
    }

    fn list_coming(&mut self) -> bool {
        let st = self
            .shared
            .mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.coming(self.rev)
    }

    fn list_held(&mut self) -> Duration {
        let Some(until) = self.held_until else {
            return Duration::ZERO;
        };
        let now = Instant::now();
        if until <= now {
            return Duration::from_millis(1);
        }
        let rem = until.duration_since(now);
        let ms = (rem.as_nanos().div_ceil(1_000_000) as u64).max(1);
        Duration::from_millis(ms)
    }

    fn input(&mut self) -> String {
        self.rime.lock().unwrap_or_else(|e| e.into_inner()).input()
    }

    fn active_input(&mut self) -> String {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_input()
    }

    fn fuzzy_pinyin(&self) -> u16 {
        self.rime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fuzzy_pinyin()
    }
}

fn worker_loop(
    rime: Arc<Mutex<Box<dyn Engine>>>,
    shared: Arc<Shared>,
    cfg: WorkerConfig,
    ready: Option<Box<dyn Fn() + Send>>,
) {
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn setpriority(which: i32, who: u32, prio: i32) -> i32;
        }
        const PRIO_PROCESS: i32 = 0;
        unsafe {
            let _ = setpriority(PRIO_PROCESS, 0, 5);
        }
    }

    let s2t = |s: &str| -> String {
        if s.is_empty() {
            return String::new();
        }
        rime.lock()
            .unwrap_or_else(|e| e.into_inner())
            .to_traditional(s)
    };
    let t2s = |s: &str| -> String {
        if s.is_empty() {
            return String::new();
        }
        rime.lock()
            .unwrap_or_else(|e| e.into_inner())
            .to_simplified(s)
    };
    let mut readings = Readings::new(&cfg.readings, Arc::clone(&rime));

    let mut model: Option<ZhLm> = None;
    {
        let _trace = TraceSection::new(c"SebType zh load");
        if !cfg.model.is_empty() {
            match ZhLm::open(
                &cfg.model,
                cfg.threads,
                cfg.polling,
                cfg.model_offset,
                cfg.model_length,
            ) {
                Ok(mut m) => {
                    if cfg.next_words {
                        m.set_context_budget(128, 224);
                    } else {
                        m.set_context_budget(192, 320);
                    }
                    model = Some(m);
                }
                Err(e) => {
                    let _ = writeln!(io::stderr(), "sebtype: {e}");
                }
            }
        }
    }

    let mut st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    st.loading = false;
    st.model = model.is_some();
    shared.done.notify_all();
    let Some(mut model) = model else {
        let held = st.asked_rev == shared.rev_now.load(AtomicOrdering::SeqCst);
        drop(st);
        if held {
            if let Some(ref cb) = ready {
                cb();
            }
        }
        return;
    };

    let stale_shared = Arc::clone(&shared);
    model.set_stale_check(move || {
        stale_shared.rev_now.load(AtomicOrdering::Relaxed)
            != stale_shared.working.load(AtomicOrdering::Relaxed)
    });

    loop {
        while !st.stop && st.wanted.is_none() && !st.trim_wanted {
            st = shared.wake.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.stop {
            return;
        }
        if st.wanted.is_none() && st.trim_wanted {
            st.trim_wanted = false;
            drop(st);
            model.trim();
            st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        st.trim_wanted = false;
        let job = st.wanted.take().unwrap();
        shared.working.store(job.rev, AtomicOrdering::SeqCst);
        drop(st);

        let context = if job.traditional {
            t2s(&job.context)
        } else {
            job.context.clone()
        };
        let mut dump = if job.dump && !job.input.is_empty() {
            Some(ChineseRankDump::default())
        } else {
            None
        };
        let mut plain_cache: HashMap<String, f32> = HashMap::new();
        let raw_letters: String = job.input.chars().filter(|&c| c != '\'').collect();
        let canon_syls = if job.nine_key {
            Vec::new()
        } else {
            readings.canonicalize_swaps(&job.syllables, raw_letters.len())
        };
        let model_letters = if !canon_syls.is_empty() {
            canon_syls.concat()
        } else {
            raw_letters.clone()
        };

        let has_dump = dump.is_some();
        let mut items: Vec<Item> = if job.input.is_empty() {
            let _trace = TraceSection::new(c"SebType zh next");
            match model.next_words(&context, NEXT_WORDS_COUNT) {
                Ok(words) => words
                    .into_iter()
                    .map(|w| make_own(&w.text, job.traditional, &s2t))
                    .collect(),
                Err(e) => {
                    let _ = writeln!(io::stderr(), "sebtype: {e}");
                    Vec::new()
                }
            }
        } else {
            let _trace = TraceSection::new(c"SebType zh rank");
            match rank_job(
                &mut model,
                &mut readings,
                &shared,
                &cfg,
                &job,
                &context,
                &raw_letters,
                &model_letters,
                &canon_syls,
                &t2s,
                &s2t,
                dump.as_mut(),
                if has_dump {
                    Some(&mut plain_cache)
                } else {
                    None
                },
            ) {
                Ok(ranked) => ranked,
                Err(e) => {
                    let _ = writeln!(io::stderr(), "sebtype: {e}");
                    dump = None;
                    Vec::new()
                }
            }
        };

        if let Some(ref mut d) = dump {
            if job.rev == shared.rev_now.load(AtomicOrdering::SeqCst) {
                if let Err(e) = finish_dump(
                    &mut model,
                    &mut readings,
                    &cfg,
                    &job,
                    &context,
                    &raw_letters,
                    &model_letters,
                    &s2t,
                    d,
                    &mut plain_cache,
                ) {
                    let _ = writeln!(io::stderr(), "sebtype: dump: {e}");
                } else if job.rev == shared.rev_now.load(AtomicOrdering::SeqCst) {
                    if let Some(ref cb) = cfg.on_dump {
                        cb(d);
                    }
                }
            }
        }

        if !cfg.rank_delay.is_zero() {
            thread::sleep(cfg.rank_delay);
        }

        st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if job.rev != shared.rev_now.load(AtomicOrdering::SeqCst) {
            continue;
        }
        let learn_syls = if canon_syls.is_empty() {
            &job.syllables
        } else {
            &canon_syls
        };
        if !learn_syls.is_empty()
            && learn_syls.iter().all(|s| readings.syllables.contains(s))
        {
            let code = learn_syls.join(" ");
            for it in &mut items {
                if it.rime < 0
                    && whole_input(&it.simplified, learn_syls.len())
                    && (canon_syls.is_empty()
                        || readings.spell(&it.simplified, &canon_syls, job.fuzzy_mask))
                {
                    it.code = code.clone();
                }
            }
        }
        st.result = items;
        st.result_rev = job.rev;
        if job.rev == st.asked_rev {
            st.wait_from = None;
        }
        shared.results.fetch_add(1, AtomicOrdering::SeqCst);
        shared.done.notify_all();
        drop(st);
        if let Some(ref cb) = ready {
            cb();
        }
        st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    }
}

fn make_own<F: Fn(&str) -> String>(text: &str, traditional: bool, s2t: &F) -> Item {
    Item {
        candidate: Candidate::new(if traditional { s2t(text) } else { text.to_owned() }),
        rime: -1,
        simplified: text.to_owned(),
        misread: false,
        after_page1: false,
        deferred: false,
        page_end: false,
        code: String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn rank_job<F1: Fn(&str) -> String, F2: Fn(&str) -> String>(
    model: &mut ZhLm,
    readings: &mut Readings,
    shared: &Shared,
    cfg: &WorkerConfig,
    job: &Job,
    context: &str,
    raw_letters: &str,
    model_letters: &str,
    canon_syls: &[String],
    t2s: &F1,
    s2t: &F2,
    mut dump: Option<&mut ChineseRankDump>,
    mut plain_cache: Option<&mut HashMap<String, f32>>,
) -> Result<Vec<Item>, String> {
    if job.nine_key {
        let texts: Vec<String> = job
            .rime
            .iter()
            .map(|t| if job.traditional { t2s(t) } else { t.clone() })
            .collect();
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let alone = !context.chars().any(han);
        if alone && job.word {
            return Ok(Vec::new());
        }
        let mut score = model.plain(context, &texts)?;
        let has_real_word = job.rime_sentence.iter().any(|&s| !s);
        let plain_weight = if alone { PLAIN_WEIGHT } else { 0.75 };
        let mut items = Vec::with_capacity(texts.len());
        for i in 0..texts.len() {
            let mut sc =
                plain_weight * score[i] - RANK_WEIGHT * (job.rime_index[i] as f32).ln_1p();
            if has_real_word && i < job.rime_sentence.len() && job.rime_sentence[i] {
                sc -= SYNTHETIC_SENTENCE_PENALTY;
            }
            score[i] = sc;
            items.push(Item {
                candidate: Candidate::new(job.rime[i].clone()),
                rime: job.rime_index[i],
                simplified: texts[i].clone(),
                misread: false,
                after_page1: false,
                deferred: false,
                page_end: false,
                code: String::new(),
            });
        }
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by(|&a, &b| desc_f32(score[a], score[b]));
        return Ok(order.into_iter().map(|i| items[i].clone()).collect());
    }

    let spell_syls = if canon_syls.is_empty() {
        &job.syllables
    } else {
        canon_syls
    };
    let all_full_syls = !spell_syls.is_empty()
        && spell_syls.iter().all(|s| readings.syllables.contains(s));
    let all_spellable = !spell_syls.is_empty()
        && spell_syls
            .iter()
            .all(|s| readings.syllables.contains(s) || readings.is_syllable_prefix(s));
    let guard_misread = (job.word && all_spellable) || (job.has_whole_word && all_full_syls);

    let mut texts: Vec<String> = job
        .rime
        .iter()
        .map(|t| if job.traditional { t2s(t) } else { t.clone() })
        .collect();
    let rime_count = texts.len();

    let mut fix_simp = String::new();
    let mut fix_match = MatchResult::default();
    let mut fix_text_idx: i32 = -1;
    let mut fix_dup_rime_idx: i32 = -1;
    if !job.fix.is_empty() {
        fix_simp = if job.traditional {
            t2s(&job.fix)
        } else {
            job.fix.clone()
        };
        fix_match = readings.match_text(&fix_simp, raw_letters, job.fuzzy_mask, all_full_syls);
        if let Some(d) = dump.as_deref_mut() {
            d.fix = Some(DumpFixCandidate {
                text: job.fix.clone(),
                simplified: fix_simp.clone(),
                edits: fix_match.edits,
                leaves_out: fix_match.edits > TYPOS,
                scored: false,
                cond: 0.0,
                plain: 0.0,
            });
        }
        if fix_match.edits <= TYPOS {
            for (i, t) in texts.iter().enumerate().take(rime_count) {
                if *t == fix_simp {
                    fix_dup_rime_idx = i as i32;
                    break;
                }
            }
            if fix_dup_rime_idx < 0 {
                fix_text_idx = texts.len() as i32;
                texts.push(fix_simp.clone());
            }
        }
    }

    let session_weight_of = |simp: &str| -> f32 {
        job.session_weights.get(simp).copied().unwrap_or(0.0)
    };

    let mut session_injected: Vec<(usize, String, f32, MatchResult)> = Vec::new();
    for (simp, w) in &job.session_inject {
        if texts.iter().any(|t| t == simp) {
            continue;
        }
        let m = readings.match_text(simp, raw_letters, job.fuzzy_mask, all_full_syls);
        if m.edits > 0 {
            continue;
        }
        let idx = texts.len();
        texts.push(simp.clone());
        session_injected.push((idx, simp.clone(), *w, m));
    }

    let raw_score = if texts.is_empty() {
        Vec::new()
    } else {
        model.score(context, model_letters, &texts)?
    };
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }

    let alone = !context.chars().any(han);
    let pure_synth = !job.rime_sentence.is_empty() && job.rime_sentence[0];
    let alone_word = alone && !pure_synth;
    let rank_weight = if alone_word {
        ALONE_RANK_WEIGHT
    } else {
        RANK_WEIGHT
    };
    let own_penalty = if alone_word {
        ALONE_OWN_PENALTY
    } else {
        RANK_WEIGHT * OWN_RANK.ln_1p()
    };
    let gen_own_penalty = if alone && pure_synth && all_full_syls {
        ALONE_OWN_PENALTY
    } else {
        own_penalty
    };
    let fix_penalty = RANK_WEIGHT * OWN_RANK.ln_1p();

    let mismatch_penalty = |m: &MatchResult| -> f32 {
        let mut p = 0.0f32;
        if guard_misread {
            p += LM_FUZZY_PENALTY * (m.enabled_fuzzy as f32);
        } else {
            p += LM_FUZZY_CLAUSE_PENALTY * (m.enabled_fuzzy as f32);
            p += LM_DOUBLE_FUZZY_CLAUSE_EXTRA * (m.double_fuzzy as f32);
            p += DISABLED_FUZZY_CLAUSE_PENALTY * (m.disabled_fuzzy as f32);
            p += DISABLED_DOUBLE_FUZZY_CLAUSE_EXTRA * (m.disabled_double_fuzzy as f32);
        }
        if all_full_syls && (m.edits + m.cut_short) > 0 {
            p += LM_EDIT_PENALTY * ((m.edits + m.cut_short) as f32);
        }
        p
    };

    let mut items: Vec<Item> = Vec::new();
    let mut cond: Vec<f32> = Vec::new();
    let mut score: Vec<f32> = Vec::new();
    let mut is_real_word: Vec<bool> = Vec::new();
    let mut is_fix_item: Vec<bool> = Vec::new();
    let mut is_extra_tail: Vec<bool> = Vec::new();
    let mut item_match: Vec<MatchResult> = Vec::new();

    let base_offset = job.rime_index.first().copied().unwrap_or(0);
    let mut prev_eff: i32 = -1;
    for i in 0..rime_count {
        let real_word = i < job.rime_sentence.len() && !job.rime_sentence[i];
        let extra_tail = i < job.rime_extra.len() && job.rime_extra[i];
        let eff_rank = if pure_synth {
            i as i32
        } else if extra_tail {
            job.rime_index[i].min((prev_eff + 1).max(i as i32 + base_offset))
        } else {
            job.rime_index[i]
        };
        prev_eff = eff_rank;
        let m = readings.match_text(&texts[i], raw_letters, job.fuzzy_mask, all_full_syls);
        let c = raw_score[i];
        let mut sc = c - rank_weight * (eff_rank as f32).ln_1p() - mismatch_penalty(&m);
        if job.has_whole_word && !real_word {
            sc -= SYNTHETIC_SENTENCE_PENALTY;
        }
        let sw = session_weight_of(&texts[i]);
        if sw > 0.0 {
            sc += SESSION_BOOST * sw;
        }
        items.push(Item {
            candidate: Candidate::new(job.rime[i].clone()),
            rime: job.rime_index[i],
            simplified: texts[i].clone(),
            misread: false,
            after_page1: false,
            deferred: false,
            page_end: false,
            code: String::new(),
        });
        cond.push(c);
        score.push(sc);
        is_real_word.push(real_word);
        is_fix_item.push(false);
        is_extra_tail.push(extra_tail);
        item_match.push(m);
    }

    let mut fix_item_idx: i32 = -1;
    if fix_text_idx >= 0 && (fix_text_idx as usize) < raw_score.len() {
        let c = raw_score[fix_text_idx as usize];
        if let Some(d) = dump.as_deref_mut() {
            if let Some(ref mut fx) = d.fix {
                fx.cond = c;
                fx.scored = true;
            }
        }
        let misread = guard_misread && !readings.spell(&fix_simp, spell_syls, job.fuzzy_mask);
        fix_item_idx = items.len() as i32;
        let mut it = make_own(&fix_simp, job.traditional, s2t);
        it.misread = misread;
        items.push(it);
        cond.push(c);
        let mut fix_sc = c - fix_penalty - mismatch_penalty(&fix_match);
        let sw = session_weight_of(&fix_simp);
        if sw > 0.0 {
            fix_sc += SESSION_BOOST * sw;
        }
        score.push(fix_sc);
        is_real_word.push(false);
        is_fix_item.push(true);
        is_extra_tail.push(false);
        item_match.push(fix_match);
    } else if fix_dup_rime_idx >= 0 && (fix_dup_rime_idx as usize) < raw_score.len() {
        if let Some(d) = dump.as_deref_mut() {
            if let Some(ref mut fx) = d.fix {
                fx.cond = raw_score[fix_dup_rime_idx as usize];
                fx.scored = true;
            }
        }
    }

    for (t_idx, simp, sw, m) in session_injected {
        if t_idx >= raw_score.len() {
            continue;
        }
        let c = raw_score[t_idx];
        items.push(make_own(&simp, job.traditional, s2t));
        cond.push(c);
        score.push(c + SESSION_BOOST * sw - mismatch_penalty(&m));
        is_real_word.push(false);
        is_fix_item.push(false);
        is_extra_tail.push(false);
        item_match.push(m);
    }

    let beam = if cfg.beam > 0 {
        cfg.beam
    } else if cfg.beam < 0 {
        0
    } else {
        BEAM
    };
    let skip_gen = beam == 0
        || (cfg.max_gen_syllables > 0 && (job.syllables.len() as i32) > cfg.max_gen_syllables);
    let generated = if skip_gen {
        Vec::new()
    } else {
        model.generate(context, model_letters, beam as usize, model_letters.len())?
    };
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }

    for (gi, g) in generated.iter().enumerate() {
        let dup = items.iter().any(|it| it.simplified == g.text);
        let m = readings.match_text(&g.text, raw_letters, job.fuzzy_mask, all_full_syls);
        let misread = guard_misread && !readings.spell(&g.text, spell_syls, job.fuzzy_mask);
        if let Some(d) = dump.as_deref_mut() {
            d.generated.push(DumpGenCandidate {
                index: gi as i32,
                text: if job.traditional {
                    s2t(&g.text)
                } else {
                    g.text.clone()
                },
                simplified: g.text.clone(),
                cond: g.log_prob,
                plain: 0.0,
                edits: m.edits,
                leaves_out: m.edits > TYPOS,
                misread,
            });
        }
        if dup || m.edits > TYPOS {
            continue;
        }
        let mut it = make_own(&g.text, job.traditional, s2t);
        it.misread = misread;
        items.push(it);
        cond.push(g.log_prob);
        let mut sc = g.log_prob - gen_own_penalty - mismatch_penalty(&m);
        if job.has_whole_word && all_full_syls && m.edits == 0 && m.cut_short == 0 {
            sc -= SYNTHETIC_SENTENCE_PENALTY;
        }
        let sw = session_weight_of(&g.text);
        if sw > 0.0 {
            sc += SESSION_BOOST * sw;
        }
        score.push(sc);
        is_real_word.push(false);
        is_fix_item.push(false);
        is_extra_tail.push(false);
        item_match.push(m);
    }

    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| desc_f32(score[a], score[b]));

    // Stable partition: !misread first, misread second.
    let stable_partition_clean = |order: &mut Vec<usize>, items: &[Item]| -> usize {
        let mut clean = Vec::with_capacity(order.len());
        let mut dirty = Vec::new();
        for &idx in order.iter() {
            if !items[idx].misread {
                clean.push(idx);
            } else {
                dirty.push(idx);
            }
        }
        let cnt = clean.len();
        clean.extend(dirty);
        *order = clean;
        cnt
    };

    let mut clean_count = stable_partition_clean(&mut order, &items);
    let active_count = if clean_count > 0 {
        clean_count
    } else {
        order.len()
    };
    let head_count = active_count.min(PLAIN_TOP);
    let check_clones = !job.nine_key && job.syllables.len() >= 3 && active_count > 1;

    let mut plain_idx: Vec<usize> = Vec::new();
    let mut best: Vec<String> = Vec::new();
    let queue_plain = |plain_idx: &mut Vec<usize>, best: &mut Vec<String>, idx: usize| {
        if !plain_idx.contains(&idx) {
            plain_idx.push(idx);
            best.push(items[idx].simplified.clone());
        }
    };
    for &idx in order.iter().take(head_count) {
        queue_plain(&mut plain_idx, &mut best, idx);
    }
    let mut fix_extra_plain = false;
    if fix_item_idx >= 0 && !items[fix_item_idx as usize].misread {
        let fi = fix_item_idx as usize;
        if !plain_idx.contains(&fi) {
            queue_plain(&mut plain_idx, &mut best, fi);
            fix_extra_plain = true;
        }
    }
    for &idx in order.iter().take(active_count).skip(head_count) {
        if check_clones || is_real_word[idx] {
            queue_plain(&mut plain_idx, &mut best, idx);
        }
    }
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }
    let plain = if best.is_empty() {
        Vec::new()
    } else {
        model.plain(context, &best)?
    };
    if shared.rev_now.load(AtomicOrdering::SeqCst) != job.rev {
        return Ok(Vec::new());
    }

    let mut has_plain = vec![false; items.len()];
    let mut applied_plain = vec![false; items.len()];
    let mut plain_score = vec![0.0f32; items.len()];

    let item_is_own_gen: Vec<bool> = (0..items.len())
        .map(|idx| items[idx].rime < 0 && !is_fix_item[idx])
        .collect();
    let plain_weight_for = |idx: usize| -> f32 {
        if item_is_own_gen[idx] {
            OWN_PLAIN_WEIGHT
        } else {
            PLAIN_WEIGHT
        }
    };
    for (j, &ps) in plain.iter().enumerate() {
        let idx = plain_idx[j];
        let apply_plain = j < head_count || (fix_extra_plain && idx as i32 == fix_item_idx);
        if apply_plain {
            score[idx] += plain_weight_for(idx) * ps;
            applied_plain[idx] = true;
        }
        if !ps.is_finite() {
            continue;
        }
        if let Some(cache) = plain_cache.as_deref_mut() {
            cache.entry(items[idx].simplified.clone()).or_insert(ps);
        }
        has_plain[idx] = true;
        plain_score[idx] = ps;
    }
    if let Some(d) = dump.as_deref_mut() {
        if let Some(ref mut fx) = d.fix {
            if fx.scored {
                if fix_item_idx >= 0 && has_plain[fix_item_idx as usize] {
                    fx.plain = plain_score[fix_item_idx as usize];
                } else if fix_dup_rime_idx >= 0 && has_plain[fix_dup_rime_idx as usize] {
                    fx.plain = plain_score[fix_dup_rime_idx as usize];
                }
            }
        }
    }

    let combined_score = |idx: usize, score: &[f32], applied_plain: &[bool]| -> f32 {
        score[idx]
            + if !applied_plain[idx] && has_plain[idx] {
                plain_weight_for(idx) * plain_score[idx]
            } else {
                0.0
            }
    };

    order[..head_count].sort_by(|&a, &b| desc_f32(score[a], score[b]));

    if active_count > head_count {
        if check_clones {
            order[head_count..active_count].sort_by(|&a, &b| {
                desc_f32(
                    combined_score(a, &score, &applied_plain),
                    combined_score(b, &score, &applied_plain),
                )
            });
        }
        for pos in head_count..active_count {
            let r_idx = order[pos];
            if !is_real_word[r_idx] || !has_plain[r_idx] {
                continue;
            }
            let comb = combined_score(r_idx, &score, &applied_plain);
            if comb > score[order[head_count - 1]] {
                score[r_idx] = comb;
                applied_plain[r_idx] = true;
                order.remove(pos);
                let mut ins = 0usize;
                while ins < head_count && score[order[ins]] >= score[r_idx] {
                    ins += 1;
                }
                order.insert(ins, r_idx);
            }
        }
        if check_clones {
            let head_has_rime = order[..head_count].iter().any(|&idx| items[idx].rime >= 0);
            if !head_has_rime {
                for pos in head_count..active_count {
                    let r_idx = order[pos];
                    if items[r_idx].rime >= 0 && has_plain[r_idx] {
                        let comb = combined_score(r_idx, &score, &applied_plain);
                        if comb > score[order[head_count - 1]] {
                            score[r_idx] = comb;
                            applied_plain[r_idx] = true;
                            order.remove(pos);
                            let mut ins = 0usize;
                            while ins < head_count && score[order[ins]] >= score[r_idx] {
                                ins += 1;
                            }
                            order.insert(ins, r_idx);
                        }
                        break;
                    }
                }
            }
        }
    }

    if fix_item_idx >= 0 && !items[fix_item_idx as usize].misread && !order.is_empty() {
        let f_idx = fix_item_idx as usize;
        let top_score = score[order[0]];
        if fix_extra_plain {
            if let Some(pos) = order.iter().position(|&x| x == f_idx) {
                if score[f_idx] > score[order[head_count - 1]] {
                    order.remove(pos);
                    let mut ins = 0usize;
                    while ins < head_count && score[order[ins]] >= score[f_idx] {
                        ins += 1;
                    }
                    order.insert(ins, f_idx);
                } else if score[f_idx] >= top_score - FIX_FLOOR {
                    items[f_idx].page_end = true;
                } else {
                    order.remove(pos);
                    clean_count = clean_count.saturating_sub(1);
                }
            }
        } else if order[0] != f_idx && score[f_idx] < top_score - FIX_FLOOR {
            if let Some(pos) = order.iter().position(|&x| x == f_idx) {
                order.remove(pos);
                clean_count = clean_count.saturating_sub(1);
            }
        }
    }

    // Real-word vs unvouched 0-edit LM beam generation guard (3+ full syllables)
    if all_full_syls
        && !job.nine_key
        && job.has_whole_word
        && job.syllables.len() >= 3
        && clean_count > 0
        && !order.is_empty()
    {
        let n_clean = clean_count.min(order.len());
        let mut best_real_idx = items.len();
        let mut best_real_comb = f32::NEG_INFINITY;
        let mut best_real_plain = f32::NEG_INFINITY;
        for &idx in order.iter().take(n_clean) {
            if is_real_word[idx]
                && !items[idx].misread
                && item_match[idx].edits == 0
                && item_match[idx].cut_short == 0
                && item_match[idx].enabled_fuzzy == 0
                && item_match[idx].disabled_fuzzy == 0
            {
                let comb = combined_score(idx, &score, &applied_plain);
                if best_real_idx == items.len() || comb > best_real_comb {
                    best_real_idx = idx;
                    best_real_comb = comb;
                }
                if has_plain[idx] {
                    best_real_plain = best_real_plain.max(plain_score[idx]);
                }
            }
        }
        if best_real_idx < items.len() && has_plain[best_real_idx] {
            let mut adjusted = false;
            for pos in 0..n_clean {
                let idx = order[pos];
                if items[idx].rime >= 0 || is_fix_item[idx] || items[idx].misread {
                    continue;
                }
                if item_match[idx].edits != 0
                    || item_match[idx].cut_short != 0
                    || item_match[idx].disabled_fuzzy != 0
                {
                    continue;
                }
                let chars = items[idx].simplified.chars().count().max(1) as f32;
                let clearly_fluent = has_plain[idx]
                    && best_real_plain.is_finite()
                    && (plain_score[idx] - best_real_plain >= REAL_WORD_GEN_PLAIN_MARGIN)
                    && (plain_score[idx] / chars >= REAL_WORD_GEN_PLAIN_PER_CHAR);
                if !clearly_fluent && combined_score(idx, &score, &applied_plain) >= best_real_comb {
                    if !applied_plain[idx] && has_plain[idx] {
                        score[idx] = combined_score(idx, &score, &applied_plain);
                        applied_plain[idx] = true;
                    }
                    score[idx] = best_real_comb - 0.01 * ((pos + 1) as f32);
                    adjusted = true;
                }
            }
            if adjusted {
                for &idx in order.iter().take(n_clean) {
                    if !applied_plain[idx] && has_plain[idx] {
                        score[idx] = combined_score(idx, &score, &applied_plain);
                        applied_plain[idx] = true;
                    }
                }
                order[..n_clean].sort_by(|&a, &b| desc_f32(score[a], score[b]));
            }
        }
    }

    // Demote low-confidence edited/cut-short LM/fix candidates on coherent exact multi-word inputs
    if all_full_syls && !guard_misread && clean_count > 0 {
        let mut best_exact_cond = f32::NEG_INFINITY;
        let mut best_exact_cond_per_char = f32::NEG_INFINITY;
        let mut best_exact_plain = f32::NEG_INFINITY;
        let mut best_exact_plain_per_char = f32::NEG_INFINITY;
        for &i in &order {
            if !items[i].misread
                && item_match[i].edits == 0
                && item_match[i].cut_short == 0
                && item_match[i].disabled_fuzzy == 0
            {
                best_exact_cond = best_exact_cond.max(cond[i]);
                let chars = items[i].simplified.chars().count().max(1) as f32;
                best_exact_cond_per_char = best_exact_cond_per_char.max(cond[i] / chars);
                if has_plain[i] {
                    best_exact_plain = best_exact_plain.max(plain_score[i]);
                    best_exact_plain_per_char =
                        best_exact_plain_per_char.max(plain_score[i] / chars);
                }
            }
        }
        if best_exact_cond.is_finite()
            && (best_exact_plain_per_char > EDIT_EXACT_PLAIN_PER_CHAR
                || best_exact_cond_per_char > -1.2)
        {
            let mut demoted_any = false;
            for &i in &order {
                if items[i].rime >= 0
                    || items[i].misread
                    || is_real_word[i]
                    || (is_fix_item[i] && !job.fix_sentence)
                {
                    continue;
                }
                let real_edits = item_match[i].edits;
                let edits = real_edits + item_match[i].cut_short;
                if edits <= 0 {
                    continue;
                }
                let chars = items[i].simplified.chars().count().max(1) as f32;
                let gap = cond[i] - best_exact_cond;
                let has_plain_both = has_plain[i] && best_exact_plain.is_finite();
                let plain_gain = if has_plain_both {
                    plain_score[i] - best_exact_plain
                } else {
                    0.0
                };
                let low_conf = (real_edits <= 1
                    && gap < EDIT_COND_GAP
                    && ((cond[i] < EDIT_COND_FLOOR && (cond[i] / chars) < EDIT_COND_PER_CHAR)
                        || (has_plain_both && plain_gain < EDIT_WEAK_PLAIN_GAIN)))
                    || (real_edits >= 2 && gap < TWO_EDIT_COND_GAP);
                if low_conf {
                    items[i].misread = true;
                    items[i].page_end = false;
                    demoted_any = true;
                }
            }
            if demoted_any {
                clean_count = stable_partition_clean(&mut order, &items);
            }
        }
    }

    // Demote disabled-fuzzy LM/fix generations right after page 1 under fuzzy OFF
    if all_full_syls
        && !guard_misread
        && job.syllables.len() >= 2
        && clean_count > 0
        && !order.is_empty()
    {
        let mut top_exact_pos = order.len();
        let mut best_exact_cond = f32::NEG_INFINITY;
        let mut best_exact_plain = f32::NEG_INFINITY;
        for (pos, &idx) in order.iter().enumerate() {
            if !items[idx].misread
                && item_match[idx].edits == 0
                && item_match[idx].cut_short == 0
                && item_match[idx].disabled_fuzzy == 0
            {
                if top_exact_pos == order.len() {
                    top_exact_pos = pos;
                }
                best_exact_cond = best_exact_cond.max(cond[idx]);
                if has_plain[idx] {
                    best_exact_plain = best_exact_plain.max(plain_score[idx]);
                }
            }
        }
        if top_exact_pos < order.len() {
            let mut demoted_fuzzy = false;
            for (pos, &idx) in order.iter().enumerate() {
                if items[idx].rime < 0
                    && !items[idx].misread
                    && item_match[idx].disabled_fuzzy > 0
                {
                    let need_cond = if job.syllables.len() >= 7 {
                        DISABLED_FUZZY_LONG_RESCUE_COND_GAP
                    } else {
                        DISABLED_FUZZY_RESCUE_COND_GAP
                    };
                    let need_plain = if job.syllables.len() >= 7 {
                        DISABLED_FUZZY_LONG_RESCUE_PLAIN_GAP
                    } else {
                        DISABLED_FUZZY_RESCUE_PLAIN_GAP
                    };
                    let rescue_garbled = pos < top_exact_pos
                        && (cond[idx] - best_exact_cond >= need_cond)
                        && has_plain[idx]
                        && best_exact_plain.is_finite()
                        && (plain_score[idx] - best_exact_plain >= need_plain);
                    if !rescue_garbled {
                        items[idx].misread = true;
                        items[idx].after_page1 = true;
                        items[idx].page_end = false;
                        demoted_fuzzy = true;
                    }
                }
            }
            if demoted_fuzzy {
                clean_count = stable_partition_clean(&mut order, &items);
            }
        }
    }

    // Clone deferral on 3+ syllable inputs (#769, #779)
    if check_clones && !order.is_empty() && !items[order[0]].misread {
        let top = order[0];
        let best_cond = cond[top];
        let best_score = combined_score(top, &score, &applied_plain);
        let top_is_word = is_real_word[top];
        let top_is_fuzzy = item_match[top].enabled_fuzzy > 0;
        let mut kept_exact_under_fuzzy = false;

        let prefix2 = |s: &str| -> String {
            let mut it = s.char_indices();
            let _ = it.next();
            let _ = it.next();
            match it.next() {
                Some((byte_idx, _)) => s[..byte_idx].to_owned(),
                None => String::new(),
            }
        };
        let stem_except_last = |s: &str| -> String {
            if s.chars().count() < 4 {
                return String::new();
            }
            match s.char_indices().next_back() {
                Some((byte_idx, _)) => s[..byte_idx].to_owned(),
                None => String::new(),
            }
        };

        let mut kept_prefix2: HashMap<String, i32> = HashMap::new();
        let mut kept_own_prefix2: HashMap<String, i32> = HashMap::new();
        let mut kept_stem: HashMap<String, i32> = HashMap::new();
        let p0 = prefix2(&items[top].simplified);
        if !p0.is_empty() {
            kept_prefix2.insert(p0.clone(), 1);
            if items[top].rime < 0 && !is_fix_item[top] {
                kept_own_prefix2.insert(p0, 1);
            }
        }
        let st0 = stem_except_last(&items[top].simplified);
        if !st0.is_empty() {
            kept_stem.insert(st0, 1);
        }

        for &idx in order.iter().skip(1) {
            if items[idx].misread || is_real_word[idx] || !has_plain[top] || !has_plain[idx] {
                continue;
            }
            let is_exact = item_match[idx].edits == 0
                && item_match[idx].cut_short == 0
                && item_match[idx].enabled_fuzzy == 0
                && item_match[idx].disabled_fuzzy == 0;
            let is_own_gen = items[idx].rime < 0 && !is_fix_item[idx];
            if top_is_fuzzy && is_exact && !kept_exact_under_fuzzy {
                kept_exact_under_fuzzy = true;
                let p = prefix2(&items[idx].simplified);
                if !p.is_empty() {
                    *kept_prefix2.entry(p.clone()).or_insert(0) += 1;
                    if is_own_gen {
                        *kept_own_prefix2.entry(p).or_insert(0) += 1;
                    }
                }
                let st_s = stem_except_last(&items[idx].simplified);
                if !st_s.is_empty() {
                    *kept_stem.entry(st_s).or_insert(0) += 1;
                }
                continue;
            }
            let cond_gap = best_cond - cond[idx];
            let plain_gap = plain_score[top] - plain_score[idx];
            let lm_gap = cond_gap + PLAIN_WEIGHT * plain_gap;
            let score_gap = best_score - combined_score(idx, &score, &applied_plain);
            let chars = items[idx].simplified.chars().count().max(1) as f32;
            let plain_per_char = plain_score[idx] / chars;
            let rime_idx = items[idx].rime;

            let defer_composed = ((cond_gap >= SENTENCE_CLONE_COND_MARGIN
                && plain_gap >= SENTENCE_CLONE_PLAIN_MARGIN
                && lm_gap >= SENTENCE_CLONE_LM_MARGIN
                && plain_per_char
                    <= if rime_idx == 0 {
                        -6.5
                    } else {
                        SENTENCE_CLONE_PLAIN_PER_CHAR
                    })
                && (rime_idx != 0 || score_gap >= SENTENCE_CLONE_LM_MARGIN))
                || (rime_idx != 0
                    && cond_gap >= SENTENCE_CLONE_SECONDARY_COND_MARGIN
                    && plain_per_char <= SENTENCE_CLONE_SECONDARY_PLAIN_PER_CHAR);
            let defer_word_top = top_is_word
                && score_gap >= WORD_TOP_CLONE_SCORE_MARGIN
                && plain_per_char <= SENTENCE_CLONE_PLAIN_PER_CHAR;

            let p = prefix2(&items[idx].simplified);
            let st_s = stem_except_last(&items[idx].simplified);
            let kp = kept_prefix2.get(&p).copied().unwrap_or(0);
            let kop = kept_own_prefix2.get(&p).copied().unwrap_or(0);
            let ks = kept_stem.get(&st_s).copied().unwrap_or(0);

            let defer_own_clone = is_own_gen
                && !p.is_empty()
                && ((score_gap >= 0.5
                    && plain_gap >= 0.0
                    && ((kop >= 1 && plain_per_char <= -5.2)
                        || (kp >= 1 && plain_per_char <= -5.6)))
                    || (score_gap >= 1.0
                        && ((kp >= 1 && plain_per_char <= -6.2)
                            || (plain_gap >= 4.0 && plain_per_char <= -5.8)))
                    || (!st_s.is_empty()
                        && ks >= 1
                        && plain_per_char <= -4.2
                        && plain_gap >= -1.5
                        && (chars >= 6.0 || cond_gap >= 1.0)));
            let defer_fuzzy_clone = !is_own_gen
                && rime_idx != 0
                && item_match[idx].enabled_fuzzy > 0
                && score_gap >= 0.5
                && ((!st_s.is_empty()
                    && ks >= 1
                    && plain_per_char <= -5.2
                    && plain_gap >= 0.0)
                    || (!p.is_empty() && kp >= 1 && plain_gap >= 3.0 && plain_per_char <= -5.6));

            if defer_composed || defer_word_top || defer_own_clone || defer_fuzzy_clone {
                items[idx].deferred = true;
            } else {
                if !p.is_empty() {
                    *kept_prefix2.entry(p.clone()).or_insert(0) += 1;
                    if is_own_gen {
                        *kept_own_prefix2.entry(p).or_insert(0) += 1;
                    }
                }
                if !st_s.is_empty() {
                    *kept_stem.entry(st_s).or_insert(0) += 1;
                }
            }
        }
    }

    let mut out: Vec<Item> = Vec::with_capacity(order.len());
    for (pos, &i) in order.iter().enumerate() {
        if is_extra_tail[i] && pos >= EXTRA_TAIL_MAX_RANK {
            continue;
        }
        if guard_misread && clean_count > 0 && items[i].misread {
            let wrong_length = items[i].simplified.chars().count() != spell_syls.len();
            let disabled_fuzzy = item_match[i].disabled_fuzzy > 0;
            if wrong_length || disabled_fuzzy {
                continue;
            }
        }
        out.push(items[i].clone());
    }

    if let Some(d) = dump {
        d.ranked = true;
        d.alone = alone;
        d.word = job.word;
        d.syllables = job.syllables.len() as i32;
        d.letters = raw_letters.len() as i32;
        d.page_size = job.page_size;
        d.score_count = job.score_count;
        d.beam = beam;
        d.max_gen_syllables = cfg.max_gen_syllables;
        d.traditional = job.traditional;
        d.rime = job.dump_rime.clone();
        if job.traditional {
            for r in &mut d.rime {
                r.simplified = t2s(&r.text);
            }
        }
        for (i, &idx) in job.rime_index.iter().enumerate() {
            if idx >= 0 && (idx as usize) < d.rime.len() && i < raw_score.len() {
                d.rime[idx as usize].scored = true;
                d.rime[idx as usize].cond = raw_score[i];
            }
        }
    }

    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn finish_dump<F: Fn(&str) -> String>(
    model: &mut ZhLm,
    readings: &mut Readings,
    cfg: &WorkerConfig,
    job: &Job,
    context: &str,
    raw_letters: &str,
    model_letters: &str,
    s2t: &F,
    dump: &mut ChineseRankDump,
    plain_cache: &mut HashMap<String, f32>,
) -> Result<(), String> {
    if cfg.dump_score_count > job.score_count {
        let extra_idx: Vec<usize> = dump
            .rime
            .iter()
            .enumerate()
            .filter(|(_, r)| r.whole && !r.scored && r.index < cfg.dump_score_count)
            .map(|(i, _)| i)
            .collect();
        for chunk_idx in extra_idx.chunks(4) {
            let chunk: Vec<String> = chunk_idx
                .iter()
                .map(|&i| dump.rime[i].simplified.clone())
                .collect();
            let scores = model.score(context, model_letters, &chunk)?;
            for (k, &ri) in chunk_idx.iter().enumerate() {
                dump.rime[ri].scored = true;
                dump.rime[ri].cond = scores[k];
            }
        }
    }
    if !job.fix.is_empty() && dump.fix.is_none() {
        let edits = readings.edits(&job.fix, raw_letters, job.fuzzy_mask);
        let mut fx = DumpFixCandidate {
            text: if job.traditional {
                s2t(&job.fix)
            } else {
                job.fix.clone()
            },
            simplified: job.fix.clone(),
            edits,
            leaves_out: edits > TYPOS,
            scored: false,
            cond: 0.0,
            plain: 0.0,
        };
        if edits <= TYPOS {
            fx.cond = model.score(context, model_letters, std::slice::from_ref(&job.fix))?[0];
            fx.plain = model.plain(context, std::slice::from_ref(&job.fix))?[0];
            fx.scored = true;
        }
        dump.fix = Some(fx);
    }

    let mut need_plain: Vec<String> = Vec::new();
    let mut add_need = |s: &str| {
        if !plain_cache.contains_key(s) && !need_plain.iter().any(|x| x == s) {
            need_plain.push(s.to_owned());
        }
    };
    for r in &dump.rime {
        if r.scored {
            add_need(&r.simplified);
        }
    }
    for g in &dump.generated {
        add_need(&g.simplified);
    }
    if let Some(ref fx) = dump.fix {
        if fx.scored {
            add_need(&fx.simplified);
        }
    }
    for chunk in need_plain.chunks(3) {
        let scores = model.plain(context, chunk)?;
        for (k, s) in chunk.iter().enumerate() {
            plain_cache.entry(s.clone()).or_insert(scores[k]);
        }
    }
    for r in &mut dump.rime {
        if r.scored {
            if let Some(&p) = plain_cache.get(&r.simplified) {
                r.plain = p;
            }
        }
    }
    for g in &mut dump.generated {
        if let Some(&p) = plain_cache.get(&g.simplified) {
            g.plain = p;
        }
    }
    if let Some(ref mut fx) = dump.fix {
        if fx.scored {
            if let Some(&p) = plain_cache.get(&fx.simplified) {
                fx.plain = p;
            }
        }
    }
    Ok(())
}

pub fn with_chinese_model(
    rime: Box<dyn Engine>,
    paths: ChineseModelPaths,
    ready: Option<Box<dyn Fn() + Send>>,
) -> Box<dyn Engine> {
    Box::new(Chinese::new(rime, paths, ready))
}

#[allow(dead_code)]
fn _assert_send() {
    fn check<T: Send>() {}
    check::<Chinese>();
    check::<crate::engine::PinyinEngine>();
}
