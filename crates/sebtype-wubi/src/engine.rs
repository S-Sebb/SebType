// SebType core: 中文 Wubi 86 Engine implementation (`make_wubi`). Zero external deps. Apache-2.0, SebType.

use std::collections::HashSet;
use std::mem;
use std::sync::Arc;

use sebtype_core::{
    keysym, modifier, Candidate, Engine, Field, Key, Lang, Preedit, RecentContext, Segment,
    Settings,
};

use crate::dict::{
    is_all_han, is_valid_wubi_code, is_valid_wubi_pattern, unpack_code, WubiDict,
};
use crate::store::WubiStore;

const MAX_RAW_INPUT: usize = 64;
const LM_RANK_WEIGHT: f32 = 2.5;
const SESSION_BOOST: f32 = 0.8;
const LM_MAX_SCORED: usize = 6;
const MAX_CONTEXT_BYTES: usize = 1024;

pub type LmScorer = Box<dyn FnMut(&str, &[String]) -> Vec<f32> + Send>;

/// Configuration for creating a `WubiEngine`.
#[derive(Default)]
pub struct WubiPaths {
    /// Path to `wb86.dict` (or container path when `dict_length > 0`).
    pub dict_file: String,
    /// Direct container mmap offset.
    pub dict_offset: i64,
    /// `0` means whole file.
    pub dict_length: i64,
    /// Directory for `wb86_learned.tsv` and shared `zh_my_words.tsv`.
    pub user_dir: String,
    /// Optional Pinyin engine for Pinyin fallback / 混输 (e.g. `sebtype-pinyin`).
    pub pinyin_fallback: Option<Box<dyn Engine>>,
    /// Optional plain-text LM scorer for tie-breaking multi-candidate 4-key Wubi codes.
    pub lm_score: Option<LmScorer>,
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

fn is_committing_punct(sym: u32) -> bool {
    if !(0x21..=0x7e).contains(&sym) {
        return false;
    }
    let c = sym as u8;
    if c.is_ascii_alphanumeric() {
        return false;
    }
    !matches!(c, b'-' | b'=' | b'[' | b']')
}

// Sorted canonical Mandarin syllables (v = ü) for distinguishing valid Pinyin from pure Wubi codes.
const PINYIN_SYLLABLES: &[&str] = &[
    "a", "ai", "an", "ang", "ao", "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi",
    "bian", "biao", "bie", "bin", "bing", "bo", "bu", "ca", "cai", "can", "cang", "cao", "ce",
    "cen", "ceng", "cha", "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong",
    "chou", "chu", "chua", "chuai", "chuan", "chuang", "chui", "chun", "chuo", "ci", "cong", "cou",
    "cu", "cuan", "cui", "cun", "cuo", "da", "dai", "dan", "dang", "dao", "de", "dei", "den",
    "deng", "di", "dia", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "dui",
    "dun", "duo", "e", "ei", "en", "eng", "er", "fa", "fan", "fang", "fei", "fen", "feng", "fiao",
    "fo", "fou", "fu", "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong",
    "gou", "gu", "gua", "guai", "guan", "guang", "gui", "gun", "guo", "ha", "hai", "han", "hang",
    "hao", "he", "hei", "hen", "heng", "hong", "hou", "hu", "hua", "huai", "huan", "huang", "hui",
    "hun", "huo", "ji", "jia", "jian", "jiang", "jiao", "jie", "jin", "jing", "jiong", "jiu", "ju",
    "juan", "jue", "jun", "jv", "jvan", "jve", "jvn", "ka", "kai", "kan", "kang", "kao", "ke",
    "kei", "ken", "keng", "kong", "kou", "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo",
    "la", "lai", "lan", "lang", "lao", "le", "lei", "leng", "li", "lia", "lian", "liang", "liao",
    "lie", "lin", "ling", "liu", "lo", "long", "lou", "lu", "luan", "lue", "lun", "luo", "lv",
    "lve", "ma", "mai", "man", "mang", "mao", "me", "mei", "men", "meng", "mi", "mian", "miao",
    "mie", "min", "ming", "miu", "mo", "mou", "mu", "na", "nai", "nan", "nang", "nao", "ne", "nei",
    "nen", "neng", "ni", "nian", "niang", "niao", "nie", "nin", "ning", "niu", "nong", "nou", "nu",
    "nuan", "nue", "nun", "nuo", "nv", "nve", "o", "ou", "pa", "pai", "pan", "pang", "pao", "pei",
    "pen", "peng", "pi", "pian", "piao", "pie", "pin", "ping", "po", "pou", "pu", "qi", "qia",
    "qian", "qiang", "qiao", "qie", "qin", "qing", "qiong", "qiu", "qu", "quan", "que", "qun",
    "qv", "qvan", "qve", "qvn", "ran", "rang", "rao", "re", "ren", "reng", "ri", "rong", "rou",
    "ru", "rua", "ruan", "rui", "run", "ruo", "sa", "sai", "san", "sang", "sao", "se", "sen",
    "seng", "sha", "shai", "shan", "shang", "shao", "she", "shei", "shen", "sheng", "shi", "shou",
    "shu", "shua", "shuai", "shuan", "shuang", "shui", "shun", "shuo", "si", "song", "sou", "su",
    "suan", "sui", "sun", "suo", "ta", "tai", "tan", "tang", "tao", "te", "tei", "teng", "ti",
    "tian", "tiao", "tie", "ting", "tong", "tou", "tu", "tuan", "tui", "tun", "tuo", "wa", "wai",
    "wan", "wang", "wei", "wen", "weng", "wo", "wu", "xi", "xia", "xian", "xiang", "xiao", "xie",
    "xin", "xing", "xiong", "xiu", "xu", "xuan", "xue", "xun", "xv", "xvan", "xve", "xvn", "ya",
    "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yo", "yong", "you", "yu", "yuan", "yue",
    "yun", "yv", "yvan", "yve", "yvn", "za", "zai", "zan", "zang", "zao", "ze", "zei", "zen",
    "zeng", "zha", "zhai", "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong",
    "zhou", "zhu", "zhua", "zhuai", "zhuan", "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou",
    "zu", "zuan", "zui", "zun", "zuo",
];

fn is_pinyin_syllable(s: &str) -> bool {
    PINYIN_SYLLABLES.binary_search(&s).is_ok()
}

fn has_syllable_with_prefix(pfx: &str) -> bool {
    if pfx.is_empty() {
        return false;
    }
    let idx = PINYIN_SYLLABLES.partition_point(|&syl| syl < pfx);
    idx < PINYIN_SYLLABLES.len() && PINYIN_SYLLABLES[idx].starts_with(pfx)
}

fn is_bare_vowel_syllable(s: &str) -> bool {
    matches!(s, "a" | "e" | "o")
}

fn match_pinyin(s: &str, allow_trailing_prefix: bool) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut pos = 0usize;
    while pos < s.len() {
        let (chunk, last_chunk) = match s[pos..].find('\'') {
            Some(rel) => {
                let c = &s[pos..pos + rel];
                pos += rel + 1;
                (c, false)
            }
            None => {
                let c = &s[pos..];
                pos = s.len();
                (c, true)
            }
        };
        if chunk.is_empty() {
            return last_chunk && allow_trailing_prefix;
        }
        let n = chunk.len();
        let mut dp_normal = vec![false; n + 1];
        let mut dp_bare = vec![false; n + 1];
        dp_normal[0] = true;
        for i in 0..n {
            if !dp_normal[i] && !dp_bare[i] {
                continue;
            }
            let max_end = n.min(i + 6);
            for j in (i + 1)..=max_end {
                let sub = &chunk[i..j];
                if !is_pinyin_syllable(sub) {
                    continue;
                }
                if is_bare_vowel_syllable(sub) {
                    if dp_normal[i] {
                        dp_bare[j] = true;
                    }
                } else {
                    dp_normal[j] = true;
                }
            }
        }
        if dp_normal[n] || dp_bare[n] {
            continue;
        }
        if !last_chunk || !allow_trailing_prefix {
            return false;
        }
        let mut prefix_ok = false;
        for i in 0..n {
            if !dp_normal[i] && !dp_bare[i] {
                continue;
            }
            let tail = &chunk[i..];
            if tail.len() > 6 {
                continue;
            }
            if dp_bare[i] && is_bare_vowel_syllable(tail) {
                continue;
            }
            if has_syllable_with_prefix(tail) {
                prefix_ok = true;
                break;
            }
        }
        if !prefix_ok {
            return false;
        }
    }
    true
}

fn is_exact_pinyin(s: &str) -> bool {
    s.len() >= 2 && match_pinyin(s, false)
}

fn is_plausible_pinyin_prefix(s: &str) -> bool {
    s.len() >= 2 && match_pinyin(s, true)
}

fn is_leading_z_pinyin(s: &str) -> bool {
    s.len() >= 2 && s.starts_with('z') && is_plausible_pinyin_prefix(s)
}

fn is_z_prefixed_pinyin(s: &str) -> bool {
    s.len() >= 3
        && s.starts_with('z')
        && !is_plausible_pinyin_prefix(s)
        && is_plausible_pinyin_prefix(&s[1..])
}

#[derive(Clone, Debug)]
struct WubiCandidate {
    text: String,
    comment: String,
    code: String,
    pinyin_query: String,
    pinyin_idx: i32,
    learned: bool,
    my_word: bool,
    from_pinyin: bool,
}

pub struct WubiEngine {
    dict: WubiDict,
    store: WubiStore,
    pinyin_fallback: Option<Box<dyn Engine>>,
    lm_score: Option<LmScorer>,

    field: Field,
    plain: bool,
    latin: bool,
    caps_lock: bool,
    latin_before_caps: bool,
    traditional: bool,
    full_width_punct: bool,
    learning: bool,
    page_size: i32,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,

    double_quote_open: bool,
    single_quote_open: bool,
    last_committed_digit: bool,
    last_digit_sep: u8,

    raw_input: String,
    cursor_pos: usize,
    highlighted: i32,
    commit: String,
    context_before: String,

    cands: Vec<WubiCandidate>,
    pinyin_preedit: String,
    cands_exhausted: bool,
    force_pinyin_mode: bool,
}

impl WubiEngine {
    pub fn new(paths: WubiPaths) -> Self {
        let mut dict = WubiDict::new();
        if !paths.dict_file.is_empty() {
            dict.open_file(&paths.dict_file, paths.dict_offset, paths.dict_length);
        }
        let mut store = WubiStore::new();
        store.init(paths.user_dir, Some(&dict), None);
        let mut pinyin_fallback = paths.pinyin_fallback;
        if let Some(ref mut pf) = pinyin_fallback {
            pf.set_alternate(false);
        }
        Self {
            dict,
            store,
            pinyin_fallback,
            lm_score: paths.lm_score,
            field: Field::Text,
            plain: false,
            latin: false,
            caps_lock: false,
            latin_before_caps: false,
            traditional: false,
            full_width_punct: true,
            learning: true,
            page_size: 6,
            recent: None,
            recent_scope: String::new(),
            double_quote_open: false,
            single_quote_open: false,
            last_committed_digit: false,
            last_digit_sep: 0,
            raw_input: String::new(),
            cursor_pos: 0,
            highlighted: 0,
            commit: String::new(),
            context_before: String::new(),
            cands: Vec::new(),
            pinyin_preedit: String::new(),
            cands_exhausted: false,
            force_pinyin_mode: false,
        }
    }

    pub fn dict(&self) -> &WubiDict {
        &self.dict
    }

    fn clear_composition(&mut self) {
        self.raw_input.clear();
        self.cursor_pos = 0;
        self.highlighted = 0;
        self.force_pinyin_mode = false;
        self.invalidate();
    }

    fn invalidate(&mut self) {
        self.cands.clear();
        self.pinyin_preedit.clear();
        self.cands_exhausted = false;
    }

    fn is_dict_exact_entry(&self, code: &str, text: &str) -> bool {
        self.dict
            .lookup_exact(code, 256)
            .iter()
            .any(|m| m.text == text)
    }

    fn trim_context(&mut self) {
        self.context_before = RecentContext::utf8_tail(&self.context_before, MAX_CONTEXT_BYTES);
    }

    fn append_context(&mut self, text: &str) {
        if text.is_empty() || self.field == Field::Password {
            return;
        }
        self.context_before.push_str(text);
        self.trim_context();
    }

    fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.context_before.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.context_before.clone();
        };
        let rec = self.to_simplified(&recent.recent_text(&self.recent_scope, MAX_CONTEXT_BYTES));
        RecentContext::compose_context(&rec, &self.context_before, MAX_CONTEXT_BYTES)
    }

    fn has_exact_wubi_match(&self, code: &str) -> bool {
        self.dict.exact_count(code) > 0 || !self.store.lookup_exact(code).is_empty()
    }

    fn unique_exact_wubi_count(&self, code: &str) -> usize {
        let user_matches = self.store.lookup_exact(code);
        let dict_matches = self.dict.lookup_exact(code, 4);
        let mut seen: HashSet<&str> = HashSet::new();
        for m in &user_matches {
            seen.insert(&m.text);
            if seen.len() >= 2 {
                return 2;
            }
        }
        for m in &dict_matches {
            seen.insert(m.text);
            if seen.len() >= 2 {
                return 2;
            }
        }
        seen.len()
    }

    fn reverse_code_hint(&self, simplified_text: &str) -> String {
        if let Some(rev) = self.dict.lookup_reverse(simplified_text) {
            return rev.short_code;
        }
        self.dict.encode_phrase(simplified_text)
    }

    fn sync_pinyin_fallback_context(&mut self) {
        if self.pinyin_fallback.is_none() {
            return;
        }
        let eff = if self.field != Field::Password {
            if !self.context_before.is_empty() {
                self.context_before.clone()
            } else if self.field == Field::Text && !self.recent_scope.is_empty() {
                self.recent
                    .as_ref()
                    .map(|r| r.recent_text(&self.recent_scope, 64))
                    .unwrap_or_default()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let simp = if eff.is_empty() {
            String::new()
        } else {
            self.to_simplified(&eff)
        };
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.set_context(&simp, "", false);
        }
    }

    fn query_pinyin_fallback(
        &mut self,
        query: &str,
        max_results: i32,
        capture_preedit: bool,
    ) -> (Vec<WubiCandidate>, String, bool) {
        let mut out = Vec::new();
        let mut preedit_text = String::new();
        if self.pinyin_fallback.is_none() || query.is_empty() || max_results <= 0 {
            return (out, preedit_text, true);
        }
        self.sync_pinyin_fallback_context();
        let py_cands = {
            let pf = self.pinyin_fallback.as_mut().unwrap();
            pf.set_field(Field::Text);
            pf.set_alternate(false);
            pf.clear();
            for b in query.bytes() {
                pf.key(&Key::press(b as u32, 0));
            }
            pf.settle();
            if capture_preedit {
                preedit_text = pf.preedit().text();
            }
            let cands = pf.candidates(max_results);
            pf.clear();
            let _ = pf.take_commit();
            let _ = pf.take_edit();
            cands
        };
        let exhausted = (py_cands.len() as i32) < max_results;

        out.reserve(py_cands.len());
        for (i, pc) in py_cands.into_iter().enumerate() {
            if pc.text.is_empty() || pc.text == query {
                continue;
            }
            let hint = self.reverse_code_hint(&pc.text);
            out.push(WubiCandidate {
                text: pc.text,
                comment: hint.clone(),
                code: hint,
                pinyin_query: query.to_owned(),
                pinyin_idx: i as i32,
                learned: pc.learned,
                my_word: false,
                from_pinyin: true,
            });
        }
        (out, preedit_text, exhausted)
    }

    fn apply_lm_tie_break(&mut self, exact_dict: &mut Vec<WubiCandidate>) {
        if self.lm_score.is_none() || self.raw_input.len() != 4 || exact_dict.len() < 2 {
            return;
        }
        let eff_ctx = self.effective_lm_context();
        if eff_ctx.is_empty() {
            return;
        }
        let n = exact_dict.len().min(LM_MAX_SCORED);
        let texts: Vec<String> = exact_dict[..n].iter().map(|c| c.text.clone()).collect();
        let scores = (self.lm_score.as_mut().unwrap())(&eff_ctx, &texts);
        if scores.len() != n {
            return;
        }

        let mut session_weights = vec![0.0f32; n];
        if self.field == Field::Text && self.learning && !self.recent_scope.is_empty() {
            if let Some(ref recent) = self.recent {
                for (i, sw) in session_weights.iter_mut().enumerate() {
                    let simp = &exact_dict[i].text;
                    let mut w = recent.recency_weight(&self.recent_scope, simp, Some(Lang::Chinese));
                    if self.traditional {
                        let trad = self.to_traditional(simp);
                        if trad != *simp {
                            w = w.max(recent.recency_weight(
                                &self.recent_scope,
                                &trad,
                                Some(Lang::Chinese),
                            ));
                        }
                    }
                    *sw = w;
                }
            }
        }

        let mut ranked: Vec<(usize, f32)> = (0..n)
            .map(|i| {
                let lp = if scores[i].is_finite() {
                    scores[i]
                } else {
                    -1e6
                };
                let prior = -LM_RANK_WEIGHT * (1.0 + i as f32).ln();
                let rec = SESSION_BOOST * session_weights[i];
                (i, lp + prior + rec)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut old = mem::take(exact_dict);
        let mut slots: Vec<Option<WubiCandidate>> = old.drain(..n).map(Some).collect();
        let mut reordered = Vec::with_capacity(n + old.len());
        for (orig_idx, _) in ranked {
            if let Some(c) = slots[orig_idx].take() {
                reordered.push(c);
            }
        }
        reordered.extend(old);
        *exact_dict = reordered;
    }

    fn ensure_candidates(&mut self, want: i32) {
        if self.raw_input.is_empty() || want <= 0 {
            return;
        }
        if (self.cands.len() as i32) >= want || self.cands_exhausted {
            return;
        }
        let target = want.max((self.page_size * 2).max(24));
        self.cands.clear();
        self.pinyin_preedit.clear();
        self.cands_exhausted = false;

        let mut seen: HashSet<String> = HashSet::new();
        let mut cands: Vec<WubiCandidate> = Vec::new();
        fn push_unique(
            seen: &mut HashSet<String>,
            cands: &mut Vec<WubiCandidate>,
            c: WubiCandidate,
        ) {
            if c.text.is_empty() || !seen.insert(c.text.clone()) {
                return;
            }
            cands.push(c);
        }

        // Case 1: Lone 'z' waits cleanly with aux() hint
        if self.raw_input == "z" {
            self.cands_exhausted = true;
            return;
        }

        let has_wildcard = self.raw_input.contains('z');
        let has_apos = self.raw_input.contains('\'');

        // Case 2: Pure Wubi 86 code (1..4 letters in 'a'..'y'), unless continuing a partial Pinyin selection
        if !self.force_pinyin_mode
            && !has_wildcard
            && !has_apos
            && is_valid_wubi_code(&self.raw_input)
        {
            let user_exact = self.store.lookup_exact(&self.raw_input);
            // 2a. Explicit My words stay pinned at rank 0
            for m in &user_exact {
                if m.my_word {
                    push_unique(
                        &mut seen,
                        &mut cands,
                        WubiCandidate {
                            text: m.text.clone(),
                            comment: String::new(),
                            code: m.code.clone(),
                            pinyin_query: String::new(),
                            pinyin_idx: -1,
                            learned: true,
                            my_word: true,
                            from_pinyin: false,
                        },
                    );
                }
            }
            // 2b. Load ALL fixed dictionary exact matches before lower-priority candidates
            let mut exact_dict: Vec<WubiCandidate> = self
                .dict
                .lookup_exact(&self.raw_input, usize::MAX)
                .into_iter()
                .filter(|m| !seen.contains(m.text))
                .map(|m| WubiCandidate {
                    text: m.text.to_owned(),
                    comment: String::new(),
                    code: self.raw_input.clone(),
                    pinyin_query: String::new(),
                    pinyin_idx: -1,
                    learned: false,
                    my_word: false,
                    from_pinyin: false,
                })
                .collect();
            self.apply_lm_tie_break(&mut exact_dict);
            for c in exact_dict {
                push_unique(&mut seen, &mut cands, c);
            }

            // 2c. Novel learned / user words not already in the fixed dictionary
            for m in &user_exact {
                if !m.my_word {
                    push_unique(
                        &mut seen,
                        &mut cands,
                        WubiCandidate {
                            text: m.text.clone(),
                            comment: String::new(),
                            code: m.code.clone(),
                            pinyin_query: String::new(),
                            pinyin_idx: -1,
                            learned: m.learned,
                            my_word: false,
                            from_pinyin: false,
                        },
                    );
                }
            }

            // 2d. Secondary Pinyin 混输 candidates for valid 2..4 letter Pinyin
            let mut py_exhausted = true;
            if self.pinyin_fallback.is_some() && is_exact_pinyin(&self.raw_input) {
                let py_rem = (target - cands.len() as i32).max(0);
                let py_budget = (py_rem + seen.len() as i32 + 4).max(self.page_size.max(8));
                let raw = self.raw_input.clone();
                let (py_cands, _, exh) = self.query_pinyin_fallback(&raw, py_budget, false);
                py_exhausted = exh;
                for pc in py_cands {
                    if is_all_han(&pc.text) {
                        push_unique(&mut seen, &mut cands, pc);
                    }
                }
            }

            // 2e. Prefix completions for 1..3 letter Wubi codes (showing "~suffix" hint)
            let mut prefix_exhausted = true;
            if self.raw_input.len() < 4 && py_exhausted && (cands.len() as i32) < target {
                let rem = (target - cands.len() as i32) as usize;
                let user_budget = rem + seen.len();
                let raw_len = self.raw_input.len();
                for m in self.store.lookup_prefix(&self.raw_input, user_budget) {
                    let hint = if m.code.len() > raw_len {
                        format!("~{}", &m.code[raw_len..])
                    } else {
                        String::new()
                    };
                    push_unique(
                        &mut seen,
                        &mut cands,
                        WubiCandidate {
                            text: m.text,
                            comment: hint,
                            code: m.code,
                            pinyin_query: String::new(),
                            pinyin_idx: -1,
                            learned: m.learned,
                            my_word: m.my_word,
                            from_pinyin: false,
                        },
                    );
                }
                let dict_budget = (target as usize) + seen.len();
                let dict_pref = self.dict.lookup_prefix(&self.raw_input, dict_budget);
                prefix_exhausted = dict_pref.len() < dict_budget;
                for m in dict_pref {
                    if (cands.len() as i32) >= target {
                        break;
                    }
                    let full_code = unpack_code(m.code_key);
                    let hint = if full_code.len() > raw_len {
                        format!("~{}", &full_code[raw_len..])
                    } else {
                        String::new()
                    };
                    push_unique(
                        &mut seen,
                        &mut cands,
                        WubiCandidate {
                            text: m.text.to_owned(),
                            comment: hint,
                            code: full_code,
                            pinyin_query: String::new(),
                            pinyin_idx: -1,
                            learned: false,
                            my_word: false,
                            from_pinyin: false,
                        },
                    );
                }
            }

            self.cands_exhausted = py_exhausted && prefix_exhausted && (cands.len() as i32) < target;
            self.cands = cands;
            return;
        }

        // Case 3: Pure Wubi 'z' wildcard pattern (2..4 letters containing 'z')
        let z_pinyin_mode = self.pinyin_fallback.is_some()
            && !has_apos
            && (is_leading_z_pinyin(&self.raw_input) || is_z_prefixed_pinyin(&self.raw_input));
        if !self.force_pinyin_mode
            && !z_pinyin_mode
            && has_wildcard
            && !has_apos
            && self.raw_input.len() <= 4
            && is_valid_wubi_pattern(&self.raw_input)
        {
            let wild_budget = (target as usize) + seen.len();
            for m in self.store.lookup_wildcard(&self.raw_input, wild_budget) {
                push_unique(
                    &mut seen,
                    &mut cands,
                    WubiCandidate {
                        text: m.text,
                        comment: m.code.clone(),
                        code: m.code,
                        pinyin_query: String::new(),
                        pinyin_idx: -1,
                        learned: m.learned,
                        my_word: m.my_word,
                        from_pinyin: false,
                    },
                );
            }
            let dict_wild = self.dict.lookup_wildcard(&self.raw_input, wild_budget);
            let wild_exhausted = dict_wild.len() < wild_budget;
            for m in dict_wild {
                if (cands.len() as i32) >= target {
                    break;
                }
                let code = unpack_code(m.code_key);
                push_unique(
                    &mut seen,
                    &mut cands,
                    WubiCandidate {
                        text: m.text.to_owned(),
                        comment: code.clone(),
                        code,
                        pinyin_query: String::new(),
                        pinyin_idx: -1,
                        learned: false,
                        my_word: false,
                        from_pinyin: false,
                    },
                );
            }
            self.cands_exhausted = wild_exhausted && (cands.len() as i32) < target;
            self.cands = cands;
            return;
        }

        // Case 4: Pinyin fallback / 混输
        if self.pinyin_fallback.is_some() {
            let (py_query, stripped_z) = if is_z_prefixed_pinyin(&self.raw_input) {
                (self.raw_input[1..].to_owned(), true)
            } else {
                (self.raw_input.clone(), false)
            };
            let py_budget = target + 4;
            let (py_cands, mut py_pre, py_exhausted) =
                self.query_pinyin_fallback(&py_query, py_budget, true);
            if stripped_z && !py_pre.is_empty() {
                py_pre = format!("z {py_pre}");
            }
            self.pinyin_preedit = py_pre;
            for pc in py_cands {
                push_unique(&mut seen, &mut cands, pc);
            }
            self.cands_exhausted = py_exhausted && (cands.len() as i32) < target;
            self.cands = cands;
        } else {
            self.cands_exhausted = true;
        }
    }

    fn to_public_candidate(&self, c: &WubiCandidate, is_first: bool) -> Candidate {
        Candidate {
            text: if self.traditional {
                self.to_traditional(&c.text)
            } else {
                c.text.clone()
            },
            comment: c.comment.clone(),
            learned: is_first && c.learned,
            sentence: false,
            partial: false,
        }
    }

    fn select_character(&mut self, first: bool) {
        self.ensure_candidates(self.highlighted + 1);
        if self.highlighted < 0 || self.highlighted >= self.cands.len() as i32 {
            return;
        }
        let raw_text = &self.cands[self.highlighted as usize].text;
        let text = if self.traditional {
            self.to_traditional(raw_text)
        } else {
            raw_text.clone()
        };
        let picked = if first {
            text.chars().next()
        } else {
            text.chars().last()
        };
        let Some(cp) = picked else {
            return;
        };
        let mut buf = [0u8; 4];
        let ch_str = cp.encode_utf8(&mut buf);
        self.commit.push_str(ch_str);
        let simp = self.to_simplified(ch_str);
        self.append_context(&simp);
        self.clear_composition();
    }

    fn handle_punctuation(&mut self, ch: char) -> bool {
        if !self.full_width_punct {
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            return false;
        }
        let emit = |this: &mut Self, s: &str| {
            this.commit.push_str(s);
            this.append_context(s);
        };
        if matches!(ch, ',' | '.' | ':') {
            if self.last_committed_digit {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                emit(self, s);
                self.last_committed_digit = false;
                self.last_digit_sep = ch as u8;
                return true;
            }
            if self.last_digit_sep == ch as u8 {
                self.last_digit_sep = 0;
                emit(
                    self,
                    match ch {
                        ',' => "，",
                        '.' => "。",
                        _ => "：",
                    },
                );
                return true;
            }
        }
        self.last_committed_digit = false;
        self.last_digit_sep = 0;

        let mapped = match ch {
            ',' => "，",
            '.' => "。",
            ';' => "；",
            ':' => "：",
            '?' => "？",
            '!' => "！",
            '(' => "（",
            ')' => "）",
            '<' => "《",
            '>' => "》",
            '[' => "【",
            ']' => "】",
            '\\' => "、",
            '^' => "……",
            '_' => "——",
            '$' => "￥",
            '~' => "～",
            '"' => {
                let q = if self.double_quote_open { "”" } else { "“" };
                self.double_quote_open = !self.double_quote_open;
                q
            }
            '\'' => {
                let q = if self.single_quote_open { "’" } else { "‘" };
                self.single_quote_open = !self.single_quote_open;
                q
            }
            _ => return false,
        };
        emit(self, mapped);
        true
    }
}

impl Engine for WubiEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        if k.sym == keysym::CAPS_LOCK {
            if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0 {
                let next_caps = (k.mods & modifier::LOCK) == 0;
                if !self.caps_lock && next_caps {
                    self.latin_before_caps = self.latin;
                }
                let mut restore = false;
                if self.caps_lock && !next_caps {
                    restore = self.latin_before_caps;
                    self.latin_before_caps = false;
                }
                self.caps_lock = next_caps;
                self.set_latin(if next_caps { true } else { restore });
            }
            return false;
        }
        if self.plain || !self.dict.valid() {
            return false;
        }
        if self.latin {
            return false;
        }
        if (k.mods & modifier::LOCK) != 0 {
            if !self.raw_input.is_empty() {
                let raw = self.raw_input.clone();
                self.commit.push_str(&raw);
                self.append_context(&raw);
                self.clear_composition();
            }
            return false;
        }

        let has_ctrl = (k.mods & modifier::CTRL) != 0;
        let has_alt_or_super = (k.mods & (modifier::ALT | modifier::SUPER)) != 0;
        let has_shift = (k.mods & modifier::SHIFT) != 0;
        if has_alt_or_super {
            if self.raw_input.is_empty()
                && (k.mods & modifier::ALT) != 0
                && k.sym == keysym::BACK_SPACE
            {
                self.context_before.clear();
                self.last_committed_digit = false;
                self.last_digit_sep = 0;
            }
            return false;
        }

        // Ctrl+Delete: tombstone highlighted learned candidate while composing
        if has_ctrl && k.sym == keysym::DELETE && !self.raw_input.is_empty() {
            self.ensure_candidates(self.highlighted + 1);
            if self.highlighted >= 0 && (self.highlighted as usize) < self.cands.len() {
                let c = self.cands[self.highlighted as usize].clone();
                if c.from_pinyin
                    && c.learned
                    && self.pinyin_fallback.is_some()
                    && c.pinyin_idx >= 0
                    && !c.pinyin_query.is_empty()
                {
                    self.sync_pinyin_fallback_context();
                    if let Some(ref mut pf) = self.pinyin_fallback {
                        pf.set_field(Field::Text);
                        pf.set_alternate(false);
                        pf.clear();
                        for b in c.pinyin_query.bytes() {
                            pf.key(&Key::press(b as u32, 0));
                        }
                        pf.settle();
                        pf.highlight_at(c.pinyin_idx);
                        pf.key(&Key::press(keysym::DELETE, modifier::CTRL));
                        pf.clear();
                        let _ = pf.take_commit();
                        let _ = pf.take_edit();
                    }
                    self.invalidate();
                } else if !c.from_pinyin && c.learned && !c.my_word && !c.code.is_empty() {
                    self.store.remove_learned(&c.code, &c.text);
                    self.invalidate();
                }
            }
            return true;
        }

        // Ctrl+BackSpace: clear entire composition (or clear live context when idle)
        if has_ctrl && k.sym == keysym::BACK_SPACE {
            if !self.raw_input.is_empty() {
                self.clear_composition();
                return true;
            }
            self.context_before.clear();
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            return false;
        }
        if has_ctrl {
            return false;
        }

        // Lowercase letters (a-z): Wubi 86 roots (a-y), 'z' wildcard, and Pinyin fallback/混输
        if !has_shift && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            let ch = k.sym as u8 as char;

            // 5th-key commit-and-continue (顶屏)
            if !self.force_pinyin_mode
                && self.raw_input.len() >= 4
                && self.cursor_pos == self.raw_input.len()
            {
                let in_z_pinyin_mode = self.pinyin_fallback.is_some()
                    && (is_leading_z_pinyin(&self.raw_input)
                        || is_z_prefixed_pinyin(&self.raw_input));
                if !in_z_pinyin_mode {
                    let pure_exact4 = self.raw_input.len() == 4
                        && is_valid_wubi_code(&self.raw_input)
                        && self.has_exact_wubi_match(&self.raw_input);
                    let pure_wild4 = self.raw_input.len() == 4
                        && is_valid_wubi_pattern(&self.raw_input)
                        && self.raw_input.contains('z');
                    if pure_exact4 || pure_wild4 {
                        self.ensure_candidates(self.highlighted + 1);
                        let mut pick_idx: i32 = -1;
                        if self.highlighted >= 0
                            && (self.highlighted as usize) < self.cands.len()
                            && !self.cands[self.highlighted as usize].from_pinyin
                        {
                            pick_idx = self.highlighted;
                        } else {
                            for (i, c) in self.cands.iter().enumerate() {
                                if !c.from_pinyin {
                                    pick_idx = i as i32;
                                    break;
                                }
                            }
                        }
                        if pick_idx >= 0 {
                            self.select_at(pick_idx);
                        } else if self.pinyin_fallback.is_none() {
                            self.clear_composition();
                        }
                    } else if self.pinyin_fallback.is_none() {
                        self.clear_composition();
                    }
                }
            }

            if self.raw_input.len() < MAX_RAW_INPUT {
                self.raw_input.insert(self.cursor_pos, ch);
                self.cursor_pos += 1;
                self.highlighted = 0;
                self.invalidate();
            }

            // 4th-key unique auto-commit
            if !self.force_pinyin_mode
                && self.raw_input.len() == 4
                && self.cursor_pos == 4
                && is_valid_wubi_code(&self.raw_input)
            {
                let defer_for_exact_pinyin =
                    self.pinyin_fallback.is_some() && is_exact_pinyin(&self.raw_input);
                if !defer_for_exact_pinyin && self.unique_exact_wubi_count(&self.raw_input) == 1 {
                    self.ensure_candidates(1);
                    if !self.cands.is_empty() && !self.cands[0].from_pinyin {
                        self.select_at(0);
                    }
                }
            }
            return true;
        }

        // Apostrophe syllable separator while in Pinyin fallback mode
        if k.sym == b'\'' as u32
            && !self.raw_input.is_empty()
            && self.pinyin_fallback.is_some()
            && self.cursor_pos > 0
            && self.raw_input.as_bytes()[self.cursor_pos - 1] != b'\''
            && (self.force_pinyin_mode
                || is_plausible_pinyin_prefix(&self.raw_input)
                || is_z_prefixed_pinyin(&self.raw_input))
        {
            if self.raw_input.len() < MAX_RAW_INPUT {
                self.raw_input.insert(self.cursor_pos, '\'');
                self.cursor_pos += 1;
                self.highlighted = 0;
                self.invalidate();
            }
            return true;
        }

        if !self.raw_input.is_empty() {
            if k.sym == keysym::SPACE {
                self.ensure_candidates(self.highlighted + 1);
                if !self.cands.is_empty()
                    && self.highlighted >= 0
                    && (self.highlighted as usize) < self.cands.len()
                {
                    let h = self.highlighted;
                    self.select_at(h);
                } else {
                    self.clear_composition();
                }
                return true;
            }
            let d = digit_of(k.sym);
            if (0..=9).contains(&d) {
                let slot = if d == 0 { 9 } else { d - 1 };
                if slot < self.page_size {
                    let page_start = self.highlighted / self.page_size * self.page_size;
                    let idx = page_start + slot;
                    self.ensure_candidates(idx + 1);
                    if (idx as usize) < self.cands.len() {
                        self.select_at(idx);
                    }
                }
                return true;
            }
            if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER {
                let raw = self.raw_input.clone();
                self.commit.push_str(&raw);
                self.append_context(&raw);
                self.last_committed_digit = false;
                self.last_digit_sep = 0;
                self.clear_composition();
                return true;
            }
            if k.sym == keysym::ESCAPE {
                self.clear_composition();
                return true;
            }
            if k.sym == keysym::BACK_SPACE {
                if self.cursor_pos > 0 {
                    self.raw_input.remove(self.cursor_pos - 1);
                    self.cursor_pos -= 1;
                    if self.raw_input.is_empty() {
                        self.force_pinyin_mode = false;
                    }
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::DELETE {
                if self.cursor_pos < self.raw_input.len() {
                    self.raw_input.remove(self.cursor_pos);
                    if self.raw_input.is_empty() {
                        self.force_pinyin_mode = false;
                    }
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::UP {
                if self.highlighted > 0 {
                    self.highlighted -= 1;
                }
                return true;
            }
            if k.sym == keysym::DOWN {
                self.ensure_candidates(self.highlighted + 2);
                if self.highlighted + 1 < self.cands.len() as i32 {
                    self.highlighted += 1;
                }
                return true;
            }
            if k.sym == keysym::PAGE_UP || k.sym == b'-' as u32 {
                self.change_page(false);
                return true;
            }
            if k.sym == keysym::PAGE_DOWN || k.sym == b'=' as u32 {
                self.change_page(true);
                return true;
            }
            if k.sym == keysym::LEFT {
                if self.cursor_pos > 0 {
                    self.cursor_pos -= 1;
                }
                return true;
            }
            if k.sym == keysym::RIGHT {
                if self.cursor_pos < self.raw_input.len() {
                    self.cursor_pos += 1;
                }
                return true;
            }
            if k.sym == b'[' as u32 || k.sym == b']' as u32 {
                self.select_character(k.sym == b'[' as u32);
                return true;
            }
            if is_committing_punct(k.sym) {
                self.ensure_candidates(self.highlighted + 1);
                if !self.cands.is_empty() {
                    let idx = self.highlighted.clamp(0, self.cands.len() as i32 - 1);
                    self.select_at(idx);
                } else {
                    self.clear_composition();
                }
                return self.handle_punctuation(k.sym as u8 as char);
            }
            if (b'A' as u32..=b'Z' as u32).contains(&k.sym) {
                self.ensure_candidates(self.highlighted + 1);
                if !self.cands.is_empty() {
                    let idx = self.highlighted.clamp(0, self.cands.len() as i32 - 1);
                    self.select_at(idx);
                } else {
                    self.clear_composition();
                }
                self.last_committed_digit = false;
                self.last_digit_sep = 0;
                return false;
            }
            return false;
        }

        // Not composing: track idle BackSpace/Enter/ASCII and handle full-width Chinese punctuation
        if !has_shift && k.sym == keysym::BACK_SPACE {
            RecentContext::pop_last_utf8_char(&mut self.context_before);
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            return false;
        }
        if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER {
            self.context_before.clear();
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            return false;
        }
        let d = digit_of(k.sym);
        if d >= 0 {
            let ch = (b'0' + d as u8) as char;
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            self.append_context(s);
            self.last_committed_digit = true;
            self.last_digit_sep = 0;
            return false;
        }
        if k.sym == keysym::SPACE {
            self.append_context(" ");
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            return false;
        }
        if (0x21..=0x7e).contains(&k.sym) {
            let ch = k.sym as u8 as char;
            if self.handle_punctuation(ch) {
                return true;
            }
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            self.append_context(s);
            self.last_committed_digit = false;
            self.last_digit_sep = 0;
            return false;
        }
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
        false
    }

    fn take_commit(&mut self) -> String {
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        let mut p = Preedit::default();
        if self.raw_input.is_empty() {
            return p;
        }
        let mut shown = self.raw_input.clone();
        if self.force_pinyin_mode
            || self.raw_input.len() >= 5
            || self.raw_input.contains('\'')
            || (self.pinyin_fallback.is_some()
                && (is_leading_z_pinyin(&self.raw_input) || is_z_prefixed_pinyin(&self.raw_input)))
        {
            self.ensure_candidates(1);
            if !self.pinyin_preedit.is_empty() {
                shown = self.pinyin_preedit.clone();
            }
        }
        let cursor = if self.cursor_pos >= self.raw_input.len() {
            0
        } else {
            let mut raw_seen = 0usize;
            let mut pre_off = 0usize;
            let bytes = shown.as_bytes();
            while pre_off < bytes.len() && raw_seen < self.cursor_pos {
                if bytes[pre_off] == b' ' {
                    pre_off += 1;
                    continue;
                }
                pre_off += 1;
                raw_seen += 1;
            }
            pre_off as i32
        };
        p.segments.push(Segment::new(shown, true, true));
        p.cursor = cursor;
        p
    }

    fn aux(&mut self) -> String {
        if self.raw_input == "z" {
            if self.pinyin_fallback.is_some() {
                "z: 万能键 / 拼音".to_owned()
            } else {
                "z: 万能键".to_owned()
            }
        } else {
            String::new()
        }
    }

    fn unfinished(&mut self) -> String {
        self.preedit().text().replace(' ', "")
    }

    fn input(&mut self) -> String {
        self.raw_input.clone()
    }

    fn composing(&mut self) -> bool {
        !self.raw_input.is_empty()
    }

    fn flush(&mut self) {
        if self.raw_input.is_empty() {
            return;
        }
        self.ensure_candidates(1);
        if let Some(first) = self.cands.first().cloned() {
            let out = if self.traditional {
                self.to_traditional(&first.text)
            } else {
                first.text.clone()
            };
            self.commit.push_str(&out);
            self.append_context(&first.text);
        } else {
            let raw = self.raw_input.clone();
            self.commit.push_str(&raw);
            self.append_context(&raw);
        }
        self.clear_composition();
    }

    fn flush_input(&mut self) {
        self.commit.push_str(&self.raw_input);
        self.clear_composition();
    }

    fn clear(&mut self) {
        self.clear_composition();
        self.context_before.clear();
    }

    fn page_size(&mut self) -> i32 {
        self.page_size
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if self.raw_input.is_empty() || index < 0 {
            return None;
        }
        self.ensure_candidates(index + 1);
        self.cands
            .get(index as usize)
            .map(|c| self.to_public_candidate(c, index == 0))
    }

    fn highlighted(&mut self) -> i32 {
        if self.raw_input.is_empty() {
            -1
        } else {
            self.highlighted
        }
    }

    fn select_at(&mut self, index: i32) {
        if self.raw_input.is_empty() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        let Some(cand) = self.cands.get(index as usize).cloned() else {
            return;
        };

        // Check via pinyin_fallback whether picking this Pinyin candidate leaves unconsumed syllables.
        if cand.from_pinyin
            && self.pinyin_fallback.is_some()
            && cand.pinyin_idx >= 0
            && !cand.pinyin_query.is_empty()
        {
            self.sync_pinyin_fallback_context();
            let remaining = {
                let pf = self.pinyin_fallback.as_mut().unwrap();
                pf.set_field(Field::Text);
                pf.set_alternate(false);
                pf.clear();
                for b in cand.pinyin_query.bytes() {
                    pf.key(&Key::press(b as u32, 0));
                }
                pf.settle();
                pf.select_at(cand.pinyin_idx);
                let mut rem = String::new();
                if pf.composing() {
                    let pre = pf.preedit();
                    if pre.segments.len() >= 2 {
                        for b in pre.segments.last().unwrap().text.bytes() {
                            if b.is_ascii_lowercase() || b == b'\'' {
                                rem.push(b as char);
                            }
                        }
                    }
                }
                pf.clear();
                let _ = pf.take_commit();
                let _ = pf.take_edit();
                rem
            };
            if !remaining.is_empty() && remaining.len() < cand.pinyin_query.len() {
                let out = if self.traditional {
                    self.to_traditional(&cand.text)
                } else {
                    cand.text.clone()
                };
                self.commit.push_str(&out);
                self.append_context(&cand.text);
                self.last_committed_digit = false;
                self.last_digit_sep = 0;
                self.raw_input = remaining;
                self.cursor_pos = self.raw_input.len();
                self.highlighted = 0;
                self.force_pinyin_mode = true;
                self.invalidate();
                return;
            }
        }

        // Only learn novel Han phrases not already exact dictionary entries, never copying My words.
        if self.learning && !cand.my_word && !cand.text.is_empty() && is_all_han(&cand.text) {
            let mut learn_code = cand.code.clone();
            if learn_code.is_empty() && is_valid_wubi_code(&self.raw_input) {
                learn_code = self.raw_input.clone();
            }
            if learn_code.is_empty() {
                learn_code = self.dict.encode_phrase(&cand.text);
            }
            if is_valid_wubi_code(&learn_code) && !self.is_dict_exact_entry(&learn_code, &cand.text)
            {
                self.store
                    .learn(&learn_code, &cand.text, true, Some(&self.dict));
            }
        }

        let out = if self.traditional {
            self.to_traditional(&cand.text)
        } else {
            cand.text.clone()
        };
        self.commit.push_str(&out);
        self.append_context(&cand.text);
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
        self.clear_composition();
    }

    fn highlight_at(&mut self, index: i32) {
        if self.raw_input.is_empty() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        if (index as usize) < self.cands.len() {
            self.highlighted = index;
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        if self.raw_input.is_empty() || max <= 0 {
            return Vec::new();
        }
        self.ensure_candidates(max);
        let n = (max as usize).min(self.cands.len());
        (0..n)
            .map(|i| self.to_public_candidate(&self.cands[i], i == 0))
            .collect()
    }

    fn latin(&mut self) -> bool {
        self.latin
    }

    fn set_latin(&mut self, on: bool) {
        if on && !self.raw_input.is_empty() {
            self.commit.push_str(&self.raw_input);
            self.clear_composition();
        }
        self.latin = on;
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
    }

    fn shift_tap_switches(&mut self, sym: u32) -> bool {
        sym != keysym::SHIFT_R
    }

    fn alternate(&mut self) -> bool {
        self.traditional
    }

    fn set_alternate(&mut self, on: bool) {
        self.traditional = on;
    }

    fn learn(&mut self, _code: &str, text: &str) {
        if !self.dict.valid() || text.is_empty() {
            return;
        }
        let simp = self.to_simplified(text);
        if !is_all_han(&simp) {
            return;
        }
        self.store.learn("", &simp, self.learning, Some(&self.dict));
        self.invalidate();
    }

    fn to_traditional(&self, s: &str) -> String {
        let mut out = self.dict.to_traditional(s);
        if out == s {
            if let Some(ref pf) = self.pinyin_fallback {
                out = pf.to_traditional(s);
            }
        }
        out
    }

    fn to_simplified(&self, s: &str) -> String {
        let mut out = self.dict.to_simplified(s);
        if out == s {
            if let Some(ref pf) = self.pinyin_fallback {
                out = pf.to_simplified(s);
            }
        }
        out
    }

    fn char_readings(&self, cp: char) -> Vec<String> {
        self.pinyin_fallback
            .as_ref()
            .map(|pf| pf.char_readings(cp))
            .unwrap_or_default()
    }

    fn set_field(&mut self, field: Field) {
        self.field = field;
        self.plain = matches!(field, Field::Password | Field::Plain);
        if field == Field::Password {
            self.clear();
        } else if self.plain {
            self.clear_composition();
        }
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.set_field(field);
        }
    }

    fn reset_digit_separator(&mut self) {
        self.last_committed_digit = false;
        self.last_digit_sep = 0;
    }

    fn set_context(&mut self, before: &str, _after: &str, _selection: bool) {
        if before.as_bytes().last().is_none_or(|&b| !b.is_ascii_digit()) {
            self.reset_digit_separator();
        }
        self.context_before = if self.field == Field::Password {
            String::new()
        } else {
            self.to_simplified(before)
        };
        self.trim_context();
        self.invalidate();
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        let same_rc = match (&self.recent, &recent) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same_rc && self.recent_scope == scope {
            return;
        }
        self.recent = recent.clone();
        self.recent_scope = scope.to_owned();
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.set_recent_context(recent, scope);
        }
        self.invalidate();
    }

    fn move_cursor(&mut self, chars: i32) {
        if self.raw_input.is_empty() {
            return;
        }
        self.cursor_pos = if chars < 0 {
            0
        } else {
            (chars as usize).min(self.raw_input.len())
        };
    }

    fn apply_settings(&mut self, s: &Settings, learning: bool) {
        if let Some(t) = s.traditional {
            self.traditional = t;
        }
        if let Some(fwp) = s.full_width_punctuation {
            self.full_width_punct = fwp;
        }
        self.learning = learning;
        self.page_size = s.page_size.clamp(1, 128);
        if let Some(ref mut pf) = self.pinyin_fallback {
            let mut py_settings = s.clone();
            py_settings.traditional = Some(false);
            pf.apply_settings(&py_settings, learning);
            pf.set_alternate(false);
        }
        self.invalidate();
    }

    fn forget(&mut self) {
        self.context_before.clear();
        self.store.forget();
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.forget();
        }
        self.invalidate();
    }

    fn forget_error(&self) -> String {
        if !self.store.forget_error().is_empty() {
            return self.store.forget_error().to_owned();
        }
        self.pinyin_fallback
            .as_ref()
            .map(|pf| pf.forget_error())
            .unwrap_or_default()
    }

    fn reload(&mut self) {
        self.clear();
        self.store.reload(Some(&self.dict));
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.reload();
        }
    }

    fn deploy(&mut self) {
        self.reload();
    }

    fn save(&mut self) {
        self.store.save();
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.save();
        }
    }

    fn available(&mut self) -> bool {
        self.dict.valid()
    }
}

pub fn make_wubi(paths: WubiPaths) -> Box<dyn Engine> {
    Box::new(WubiEngine::new(paths))
}

#[cfg(test)]
mod tests {
    use super::PINYIN_SYLLABLES;

    #[test]
    fn pinyin_syllables_table_is_sorted() {
        for w in PINYIN_SYLLABLES.windows(2) {
            assert!(w[0] < w[1], "unsorted syllables: {} >= {}", w[0], w[1]);
        }
    }
}
