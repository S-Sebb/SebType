//! SebType's English language model (`EnglishLm`) on the `sebtype-lm` runtime:
//! next-word prediction, candidate scoring, and keyboard autocorrection ranking
//! (`ranked_words`, `decide`, `rank`). Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use crate::cjk_context::rfind_at_most;
use crate::model::Model;
use crate::session::{BatchItem, Session};

const CELLS: usize = 768;
const MAX_HINT_LETTERS: usize = 64;
const NEXT_WORD_PIECES: usize = 5;
const NEXT_WORD_MAX_PIECES: usize = 4;
const NEXT_WORDS_SHOWN: usize = 3;
const DECODER_WEIGHT: f32 = 1.5;
const MIN_DECODER_SCORE: f32 = 1e-3;
const MAX_DECODER_SCORE: f32 = 10.0;
const MARGIN_WORD: f32 = 4.0;
const MARGIN_NON_WORD: f32 = 10.0;
const NON_WORD_LOW_DECODER: f32 = 0.025;
const MARGIN_NON_WORD_LOW_DECODER: f32 = 14.0;
const NON_WORD_STRONG_DECODER: f32 = 0.22;
const MARGIN_NON_WORD_STRONG_DECODER: f32 = 5.5;
const NON_WORD_MED_DECODER: f32 = 0.175;
const MARGIN_NON_WORD_MED_DECODER: f32 = 8.0;
const STRONG_DECODER_MIN_CAND_LP: f32 = -6.5;
const STRONG_DECODER_TYPED_KEEP_LP: f32 = -0.75;
/// Weight for pooling pure-context candidate log-probabilities `P(w | context)` with the
/// hint-conditioned `P(w | context, <T> letters <S>)` distribution on non-word typos with context,
/// countering synthetic training-noise bias on short confusable typos (e.g. `A cup ot` -> `of`).
const CONTEXT_PRIOR_BLEND: f32 = 0.50;
const SP_SPACE: &str = "\u{2581}";
const ALPHABET: &str = "abcdefghijklmnopqrstuvwxyz'";

pub const SCORED_CANDIDATES: usize = 6;
pub const SCORED_CANDIDATES_WITH_CONTEXT: usize = 8;

#[inline]
pub fn scored_limit(context: &str) -> usize {
    if context
        .bytes()
        .any(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        SCORED_CANDIDATES_WITH_CONTEXT
    } else {
        SCORED_CANDIDATES
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub word: String,
    pub log_prob: f32,
}

#[derive(Debug, Clone, Default)]
pub struct PieceScores {
    pub prompt: Vec<i32>,
    pub pieces: Vec<Vec<i32>>,
    pub log_probs: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub word: String,
    pub decoder_score: f32,
    pub learned: bool,
}

impl Candidate {
    pub fn new(word: impl Into<String>, decoder_score: f32) -> Self {
        Self {
            word: word.into(),
            decoder_score,
            learned: false,
        }
    }

    pub fn learned(word: impl Into<String>, decoder_score: f32) -> Self {
        Self {
            word: word.into(),
            decoder_score,
            learned: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked {
    pub strip: Vec<String>,
    pub committed: String,
}

#[inline]
fn desc_f32(a: f32, b: f32) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => b.total_cmp(&a),
    }
}

fn is_contraction_end(s: &str) -> bool {
    matches!(s, "t" | "s" | "d" | "m" | "ll" | "re" | "ve")
}

fn sentence_start(context: &str) -> bool {
    match context.bytes().rposition(|b| b != b' ' && b != b'\t') {
        None => true,
        Some(idx) => matches!(context.as_bytes()[idx], b'.' | b'!' | b'?' | b'\r' | b'\n'),
    }
}

fn normalize_en_context(context: &str) -> String {
    let bytes = context.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 8);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            while i < bytes.len() && matches!(bytes[i], b'\n' | b'\r' | b' ') {
                i += 1;
            }
            while matches!(out.last(), Some(b' ')) {
                out.pop();
            }
            if !out.is_empty() {
                let has_punct = matches!(out.last(), Some(b'.' | b'!' | b'?' | b',' | b';' | b':'));
                if !has_punct {
                    out.push(b'.');
                }
                if i < bytes.len() {
                    out.push(b' ');
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    match out.iter().rposition(|&b| b != b' ') {
        None => String::new(),
        Some(last) => {
            out.truncate(last + 1);
            String::from_utf8(out).expect("valid UTF-8")
        }
    }
}

fn lower_ascii(s: &str) -> String {
    s.bytes().map(|b| b.to_ascii_lowercase() as char).collect()
}

const FOLDED: &[(u32, &str)] = &[
    (0xa0, " "),
    (0xa8, " "),
    (0xaa, "a"),
    (0xaf, " "),
    (0xb2, "2"),
    (0xb3, "3"),
    (0xb4, " "),
    (0xb8, " "),
    (0xb9, "1"),
    (0xba, "o"),
    (0xc0, "A"),
    (0xc1, "A"),
    (0xc2, "A"),
    (0xc3, "A"),
    (0xc4, "A"),
    (0xc5, "A"),
    (0xc6, "AE"),
    (0xc7, "C"),
    (0xc8, "E"),
    (0xc9, "E"),
    (0xca, "E"),
    (0xcb, "E"),
    (0xcc, "I"),
    (0xcd, "I"),
    (0xce, "I"),
    (0xcf, "I"),
    (0xd1, "N"),
    (0xd2, "O"),
    (0xd3, "O"),
    (0xd4, "O"),
    (0xd5, "O"),
    (0xd6, "O"),
    (0xd8, "O"),
    (0xd9, "U"),
    (0xda, "U"),
    (0xdb, "U"),
    (0xdc, "U"),
    (0xdd, "Y"),
    (0xdf, "ss"),
    (0xe0, "a"),
    (0xe1, "a"),
    (0xe2, "a"),
    (0xe3, "a"),
    (0xe4, "a"),
    (0xe5, "a"),
    (0xe6, "ae"),
    (0xe7, "c"),
    (0xe8, "e"),
    (0xe9, "e"),
    (0xea, "e"),
    (0xeb, "e"),
    (0xec, "i"),
    (0xed, "i"),
    (0xee, "i"),
    (0xef, "i"),
    (0xf1, "n"),
    (0xf2, "o"),
    (0xf3, "o"),
    (0xf4, "o"),
    (0xf5, "o"),
    (0xf6, "o"),
    (0xf8, "o"),
    (0xf9, "u"),
    (0xfa, "u"),
    (0xfb, "u"),
    (0xfc, "u"),
    (0xfd, "y"),
    (0xff, "y"),
    (0x100, "A"),
    (0x101, "a"),
    (0x102, "A"),
    (0x103, "a"),
    (0x104, "A"),
    (0x105, "a"),
    (0x106, "C"),
    (0x107, "c"),
    (0x108, "C"),
    (0x109, "c"),
    (0x10a, "C"),
    (0x10b, "c"),
    (0x10c, "C"),
    (0x10d, "c"),
    (0x10e, "D"),
    (0x10f, "d"),
    (0x111, "d"),
    (0x112, "E"),
    (0x113, "e"),
    (0x114, "E"),
    (0x115, "e"),
    (0x116, "E"),
    (0x117, "e"),
    (0x118, "E"),
    (0x119, "e"),
    (0x11a, "E"),
    (0x11b, "e"),
    (0x11c, "G"),
    (0x11d, "g"),
    (0x11e, "G"),
    (0x11f, "g"),
    (0x120, "G"),
    (0x121, "g"),
    (0x122, "G"),
    (0x123, "g"),
    (0x124, "H"),
    (0x125, "h"),
    (0x128, "I"),
    (0x129, "i"),
    (0x12a, "I"),
    (0x12b, "i"),
    (0x12c, "I"),
    (0x12d, "i"),
    (0x12e, "I"),
    (0x12f, "i"),
    (0x130, "I"),
    (0x131, "i"),
    (0x132, "IJ"),
    (0x133, "ij"),
    (0x134, "J"),
    (0x135, "j"),
    (0x136, "K"),
    (0x137, "k"),
    (0x139, "L"),
    (0x13a, "l"),
    (0x13b, "L"),
    (0x13c, "l"),
    (0x13d, "L"),
    (0x13e, "l"),
    (0x141, "L"),
    (0x142, "l"),
    (0x143, "N"),
    (0x144, "n"),
    (0x145, "N"),
    (0x146, "n"),
    (0x147, "N"),
    (0x148, "n"),
    (0x14c, "O"),
    (0x14d, "o"),
    (0x14e, "O"),
    (0x14f, "o"),
    (0x150, "O"),
    (0x151, "o"),
    (0x154, "R"),
    (0x155, "r"),
    (0x156, "R"),
    (0x157, "r"),
    (0x158, "R"),
    (0x159, "r"),
    (0x15a, "S"),
    (0x15b, "s"),
    (0x15c, "S"),
    (0x15d, "s"),
    (0x15e, "S"),
    (0x15f, "s"),
    (0x160, "S"),
    (0x161, "s"),
    (0x162, "T"),
    (0x163, "t"),
    (0x164, "T"),
    (0x165, "t"),
    (0x168, "U"),
    (0x169, "u"),
    (0x16a, "U"),
    (0x16b, "u"),
    (0x16c, "U"),
    (0x16d, "u"),
    (0x16e, "U"),
    (0x16f, "u"),
    (0x170, "U"),
    (0x171, "u"),
    (0x172, "U"),
    (0x173, "u"),
    (0x174, "W"),
    (0x175, "w"),
    (0x176, "Y"),
    (0x177, "y"),
    (0x178, "Y"),
    (0x179, "Z"),
    (0x17a, "z"),
    (0x17b, "Z"),
    (0x17c, "z"),
    (0x17d, "Z"),
    (0x17e, "z"),
    (0x17f, "s"),
    (0x2009, " "),
    (0x2013, "-"),
    (0x2014, "-"),
    (0x2018, "'"),
    (0x2019, "'"),
    (0x201a, "'"),
    (0x201c, "\""),
    (0x201d, "\""),
    (0x201e, "\""),
    (0x2026, "..."),
    (0x202f, " "),
];

fn fold(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c < 0x80 {
            out.push(c as char);
            i += 1;
            continue;
        }
        if c < 0xc0 {
            i += 1;
            continue;
        }
        let n = if c >= 0xf0 {
            4
        } else if c >= 0xe0 {
            3
        } else {
            2
        };
        let mut cp = (c & (0x3f >> (n - 1))) as u32;
        for k in 1..n {
            if i + k < bytes.len() {
                cp = (cp << 6) | ((bytes[i + k] & 0x3f) as u32);
            }
        }
        i += n;
        if let Ok(idx) = FOLDED.binary_search_by_key(&cp, |&(k, _)| k) {
            out.push_str(FOLDED[idx].1);
        }
    }
    out
}

fn hint_letters(word: &str) -> String {
    word.bytes()
        .map(|b| b.to_ascii_lowercase())
        .filter(|&b| b.is_ascii_lowercase() || b == b'\'')
        .map(|b| b as char)
        .collect()
}

fn stripped(s: &str) -> String {
    s.bytes()
        .filter(|&b| b != b'\'')
        .map(|b| b as char)
        .collect()
}

fn common_contraction(own: &str) -> bool {
    let Some(at) = own.rfind('\'') else {
        return false;
    };
    let stem = &own[..at];
    let end = &own[at + 1..];
    (end == "t" && stem.ends_with('n'))
        || matches!(end, "re" | "ve" | "ll" | "d")
        || (end == "m" && stem == "i")
        || (end == "s"
            && matches!(
                stem,
                "it" | "he"
                    | "she"
                    | "that"
                    | "there"
                    | "here"
                    | "what"
                    | "where"
                    | "when"
                    | "why"
                    | "how"
                    | "who"
                    | "let"
                    | "this"
                    | "everyone"
                    | "everybody"
                    | "someone"
                    | "somebody"
                    | "nobody"
                    | "one"
            ))
        || matches!(own, "o'clock" | "y'all" | "ma'am")
}

fn contraction_of(word: &str, letters: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let own = hint_letters(&fold(word));
    !word.contains(' ')
        && (!word.as_bytes()[0].is_ascii_uppercase() || word.starts_with("I'"))
        && own != letters
        && own.contains('\'')
        && stripped(&own) == stripped(letters)
        && common_contraction(&own)
}

fn capitals(w: &str) -> bool {
    let upper = w.bytes().filter(|b| b.is_ascii_uppercase()).count();
    upper > 1 && !w.bytes().any(|b| b.is_ascii_lowercase())
}

fn last_word(text: &str) -> &str {
    let trimmed = match text.bytes().rposition(|b| b != b' ') {
        Some(idx) => &text[..=idx],
        None => "",
    };
    let after_nl = match trimmed.rfind('\n') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    };
    match after_nl.rfind(' ') {
        Some(idx) => &after_nl[idx + 1..],
        None => after_nl,
    }
}

fn shouted_text(text: &str) -> bool {
    let last = last_word(text);
    let end = match text.bytes().rposition(|b| b != b' ') {
        Some(idx) => idx + 1,
        None => 0,
    };
    let before = last_word(&text[..end.saturating_sub(last.len())]);
    capitals(last) && (hint_letters(before) == "i" || capitals(before) || last.contains('\''))
}

#[derive(Clone, Copy)]
struct Row {
    top: f32,
    log: f32,
    end: f32,
    next: i32,
}

pub struct EnglishLm {
    session: Session,
    vocab_size: usize,
    typo: i32,
    sep: i32,
    letter: Vec<i32>,
    ends_word: Vec<bool>,
    word_start: Vec<bool>,
    text: Vec<String>,

    cached: Vec<i32>,
    cached_cells: Vec<i32>,
    branch_cells: Vec<i32>,
    branch_logits: Vec<f32>,
    branch_logit_slot: Vec<i32>,
    min_context_chars: usize,
    max_context_chars: usize,
    window_str: String,
}

impl EnglishLm {
    pub fn open(
        path: impl AsRef<Path>,
        threads: usize,
        polling: bool,
        offset: i64,
        length: i64,
    ) -> Result<Self, String> {
        let model = Model::from_file(path.as_ref(), offset, length)
            .ok_or_else(|| format!("sblm-en-lm: can't load {}", path.as_ref().display()))?;
        Self::from_model(Arc::new(model), threads, polling)
    }

    pub fn from_model(model: Arc<Model>, threads: usize, polling: bool) -> Result<Self, String> {
        let tok = model.tokenizer();
        let vocab_size = tok.vocab_size();
        let mut typo = tok.tok_t_id();
        let mut sep = tok.tok_s_id();

        let mut single: HashMap<String, i32> = HashMap::new();
        let mut ends_word = vec![false; vocab_size];
        let mut word_start = vec![false; vocab_size];
        let mut text = vec![String::new(); vocab_size];

        for t in 0..vocab_size {
            let raw = tok.piece_raw(t);
            if raw == "<T>" {
                typo = t as i32;
            }
            if raw == "<S>" {
                sep = t as i32;
            }
            let space = raw.starts_with(SP_SPACE);
            let word = if space { &raw[SP_SPACE.len()..] } else { raw };
            let first_b = word.as_bytes().first().copied();
            let is_letter = first_b.is_some_and(|b| b.is_ascii_alphabetic());
            let is_apostrophe = first_b == Some(b'\'');
            let control = tok.is_control(t) || (t as i32) == tok.eos_id();
            ends_word[t] = space || control || !(is_letter || is_apostrophe);
            word_start[t] = space && is_letter && !control;
            text[t] = if space {
                let mut s = String::with_capacity(1 + word.len());
                s.push(' ');
                s.push_str(word);
                s
            } else {
                word.to_string()
            };
            if !space && !control {
                single.entry(word.to_string()).or_insert(t as i32);
            }
        }

        let mut letter = Vec::with_capacity(ALPHABET.len());
        for c in ALPHABET.chars() {
            let s = c.to_string();
            let &id = single
                .get(&s)
                .ok_or_else(|| "sblm-en-lm: no piece for typed letter".to_string())?;
            letter.push(id);
        }
        if typo < 0 || sep < 0 {
            return Err("sblm-en-lm: missing <T> or <S>".to_string());
        }

        let session = Session::try_new(model, threads, polling, CELLS, None)?;
        Ok(Self {
            session,
            vocab_size,
            typo,
            sep,
            letter,
            ends_word,
            word_start,
            text,
            cached: Vec::new(),
            cached_cells: Vec::new(),
            branch_cells: Vec::new(),
            branch_logits: Vec::new(),
            branch_logit_slot: Vec::new(),
            min_context_chars: 450,
            max_context_chars: 900,
            window_str: String::new(),
        })
    }

    #[inline]
    pub fn raw_model(&self) -> &Model {
        self.session.model()
    }

    #[inline]
    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn set_context_budget(&mut self, min_chars: usize, max_chars: usize) {
        const MAX_BUDGET_CHARS: usize = 4096;
        self.max_context_chars = max_chars.min(MAX_BUDGET_CHARS);
        self.min_context_chars = if self.max_context_chars == 0 {
            0
        } else {
            min_chars.clamp(1, self.max_context_chars)
        };
    }

    pub fn window(&self, context: &str) -> String {
        if self.max_context_chars == 0 {
            return String::new();
        }
        let line = normalize_en_context(context);
        if line.len() <= self.max_context_chars {
            return line;
        }
        let earliest = line.len() - self.max_context_chars;
        let latest = line.len() - self.min_context_chars;
        if self.min_context_chars < self.max_context_chars && !self.window_str.is_empty() {
            let line_b = line.as_bytes();
            let win_b = self.window_str.as_bytes();
            let mut search_end = latest;
            while let Some(at) = rfind_at_most(line_b, win_b, search_end) {
                if at < earliest {
                    break;
                }
                if at > 0 && line_b[at - 1] == b' ' {
                    return line[at..].to_string();
                }
                if at == 0 {
                    break;
                }
                search_end = at - 1;
            }
        }
        let line_b = line.as_bytes();
        let mut space = if latest > 0 {
            line_b[..latest].iter().rposition(|&b| b == b' ')
        } else {
            None
        };
        if space.is_none_or(|sp| sp + 1 < earliest) {
            space = line_b[latest..]
                .iter()
                .position(|&b| b == b' ')
                .map(|rel| latest + rel);
        }
        match space {
            None => String::new(),
            Some(sp) => line[sp + 1..].to_string(),
        }
    }

    fn tokenize(&self, text: &str, bos: bool) -> Vec<i32> {
        self.session.model().tokenizer().encode(text, bos)
    }

    fn context_tokens(&mut self, context: &str) -> Vec<i32> {
        self.window_str = self.window(&fold(context));
        let mut toks = self.tokenize(&self.window_str, true);
        let max_ctx = self.session.model().header().max_ctx as usize;
        let max_toks = if max_ctx > 96 {
            max_ctx - 96
        } else {
            (max_ctx / 2).max(1)
        };
        if toks.len() > max_toks {
            let target_toks = ((max_toks * 3) / 4).max(1);
            while toks.len() > max_toks
                || (toks.len() > target_toks && self.window_str.len() > self.min_context_chars)
            {
                let Some(sp) = self.window_str.find(' ') else {
                    break;
                };
                if sp + 1 >= self.window_str.len() {
                    break;
                }
                let goal = if self.window_str.len() > self.min_context_chars {
                    target_toks
                } else {
                    max_toks
                };
                let excess = if toks.len() > goal {
                    toks.len() - goal
                } else {
                    1
                };
                let jump = (self.window_str.len() - 1).min((sp + 1).max(excess));
                let cut = self.window_str[jump..]
                    .find(' ')
                    .map(|rel| jump + rel)
                    .filter(|&c| c + 1 < self.window_str.len())
                    .unwrap_or(sp);
                self.window_str.drain(..cut + 1);
                toks = self.tokenize(&self.window_str, true);
            }
            if toks.len() > max_toks {
                if max_toks <= 1 {
                    toks.truncate(max_toks);
                } else {
                    let keep_tail = max_toks - 1;
                    let drop_end = toks.len() - keep_tail;
                    toks.drain(1..drop_end);
                }
            }
        }
        toks
    }

    fn drop_branches(&mut self) {
        self.session.free_cells(&self.branch_cells);
        self.branch_cells.clear();
        self.branch_logits.clear();
        self.branch_logit_slot.clear();
    }

    pub fn trim(&mut self) {
        self.drop_branches();
        self.branch_cells.shrink_to_fit();
        self.branch_logits.shrink_to_fit();
        self.branch_logit_slot.shrink_to_fit();
        self.session.trim();
    }

    fn advance(&mut self, prefix: &[i32]) -> Result<Vec<f32>, String> {
        if prefix.is_empty() {
            return Err("sblm-en-lm: empty prefix in advance()".to_string());
        }
        self.drop_branches();
        let mut keep = 0usize;
        while keep < self.cached.len() && keep < prefix.len() && self.cached[keep] == prefix[keep] {
            keep += 1;
        }
        keep = keep.min(prefix.len() - 1);
        for &c in &self.cached_cells[keep..] {
            self.session.free_cell(c);
        }
        self.cached.truncate(keep);
        self.cached_cells.truncate(keep);

        let mut batch = Vec::with_capacity(prefix.len() - keep);
        let mut parent = if keep > 0 {
            self.cached_cells[keep - 1]
        } else {
            -1
        };
        for i in keep..prefix.len() {
            let c = self.session.alloc_cell(prefix[i], parent);
            if c < 0 {
                self.session.reset();
                self.cached.clear();
                self.cached_cells.clear();
                return Err("sblm-en-lm: arena full in advance()".to_string());
            }
            self.cached.push(prefix[i]);
            self.cached_cells.push(c);
            batch.push(BatchItem {
                cell: c,
                need_logits: i + 1 == prefix.len(),
            });
            parent = c;
        }
        let mut logits = Vec::new();
        if self.session.eval_batch(&batch, &mut logits) != 1 {
            self.session.reset();
            self.cached.clear();
            self.cached_cells.clear();
            return Err("sblm-en-lm: eval_batch failed in advance()".to_string());
        }
        Ok(logits)
    }

    fn branch(
        &mut self,
        followers: &[Vec<i32>],
        from: &[usize],
        read: &[Vec<bool>],
        out_node_cells: Option<&mut Vec<i32>>,
    ) -> Result<Vec<Vec<usize>>, String> {
        self.drop_branches();
        let mut node: BTreeMap<(usize, Vec<i32>), usize> = BTreeMap::new();
        let mut index = vec![Vec::new(); followers.len()];
        let mut tokens = Vec::new();
        let mut need_logits = Vec::new();

        for i in 0..followers.len() {
            if followers[i].is_empty() {
                continue;
            }
            let start = if from.is_empty() {
                self.cached.len()
            } else {
                from[i]
            };
            let mut prev_cell = if start > 0 {
                self.cached_cells[start - 1]
            } else {
                -1
            };
            let mut path_toks = Vec::with_capacity(followers[i].len());
            for j in 0..followers[i].len() {
                let t = followers[i][j];
                path_toks.push(t);
                let key = (start, path_toks.clone());
                let idx = if let Some(&existing) = node.get(&key) {
                    existing
                } else {
                    let new_idx = tokens.len();
                    let c = self.session.alloc_cell(t, prev_cell);
                    if c < 0 {
                        self.drop_branches();
                        return Err("sblm-en-lm: arena full in branch()".to_string());
                    }
                    self.branch_cells.push(c);
                    tokens.push(t);
                    need_logits.push(false);
                    node.insert(key, new_idx);
                    new_idx
                };
                if read[i][j] {
                    need_logits[idx] = true;
                }
                prev_cell = self.branch_cells[idx];
                index[i].push(idx);
            }
        }
        if let Some(out) = out_node_cells {
            *out = self.branch_cells.clone();
        }
        if tokens.is_empty() {
            return Ok(index);
        }

        let mut batch = Vec::with_capacity(tokens.len());
        self.branch_logit_slot.clear();
        self.branch_logit_slot.resize(tokens.len(), -1);
        let mut slot = 0i32;
        for i in 0..tokens.len() {
            batch.push(BatchItem {
                cell: self.branch_cells[i],
                need_logits: need_logits[i],
            });
            if need_logits[i] {
                self.branch_logit_slot[i] = slot;
                slot += 1;
            }
        }
        let n_logits = self.session.eval_batch(&batch, &mut self.branch_logits);
        if n_logits != slot {
            self.drop_branches();
            return Err("sblm-en-lm: eval_batch failed in branch()".to_string());
        }
        Ok(index)
    }

    #[inline]
    fn branch_logits(&self, at: usize) -> &[f32] {
        let slot = self.branch_logit_slot[at] as usize;
        let off = slot * self.vocab_size;
        &self.branch_logits[off..off + self.vocab_size]
    }

    fn row(&self, logits: &[f32]) -> Row {
        let mut top = f32::NEG_INFINITY;
        let mut top_end = f32::NEG_INFINITY;
        let mut next_val = f32::NEG_INFINITY;
        let mut next = -1i32;
        for t in 0..self.vocab_size {
            let v = logits[t];
            if v > top {
                top = v;
            }
            if self.ends_word[t] {
                if v > top_end {
                    top_end = v;
                }
            } else if next < 0 || v > next_val {
                next = t as i32;
                next_val = v;
            }
        }
        let sum_cutoff = top - 18.0;
        let end_cutoff = top_end - 18.0;
        let mut sum = 0.0f32;
        let mut end = 0.0f32;
        if top_end > sum_cutoff {
            for t in 0..self.vocab_size {
                let v = logits[t];
                if v > sum_cutoff {
                    let p = (v - top).exp();
                    sum += p;
                    if self.ends_word[t] {
                        end += p;
                    }
                } else if self.ends_word[t] && v > end_cutoff {
                    end += (v - top).exp();
                }
            }
            let log_sum = sum.ln();
            return Row {
                top,
                log: log_sum,
                end: end.ln() - log_sum,
                next,
            };
        }
        for t in 0..self.vocab_size {
            let v = logits[t];
            if v > sum_cutoff {
                sum += (v - top).exp();
            }
            if self.ends_word[t] && v > end_cutoff {
                end += (v - top_end).exp();
            }
        }
        let log_sum = sum.ln();
        let log_end = if end > 0.0 {
            top_end + end.ln() - top - log_sum
        } else {
            f32::NEG_INFINITY
        };
        Row {
            top,
            log: log_sum,
            end: log_end,
            next,
        }
    }

    #[inline]
    fn log_softmax(logits: &[f32], token: i32, r: Row) -> f32 {
        logits[token as usize] - r.top - r.log
    }

    pub fn next_words(&mut self, context: &str, n: usize) -> Result<Vec<Word>, String> {
        if n == 0 {
            return Ok(Vec::new());
        }
        let folded = fold(context);
        let shouted = shouted_text(&folded);
        let ctx_str = if shouted {
            lower_ascii(&folded)
        } else {
            context.to_string()
        };
        let ctx_toks = self.context_tokens(&ctx_str);
        let root_logits = self.advance(&ctx_toks)?;

        let mut first_buf = [0usize; NEXT_WORD_PIECES];
        let mut first_count = 0usize;
        for t in 0..self.vocab_size {
            if !self.word_start[t] {
                continue;
            }
            let v = root_logits[t];
            if first_count < NEXT_WORD_PIECES {
                let mut j = first_count;
                first_count += 1;
                while j > 0 && v > root_logits[first_buf[j - 1]] {
                    first_buf[j] = first_buf[j - 1];
                    j -= 1;
                }
                first_buf[j] = t;
            } else if v > root_logits[first_buf[NEXT_WORD_PIECES - 1]] {
                let mut j = NEXT_WORD_PIECES - 1;
                while j > 0 && v > root_logits[first_buf[j - 1]] {
                    first_buf[j] = first_buf[j - 1];
                    j -= 1;
                }
                first_buf[j] = t;
            }
        }
        let first = &first_buf[..first_count];

        struct PathItem {
            piece: i32,
            cell: i32,
            at: usize,
            word: String,
            log_prob: f32,
            stem: i32,
        }
        let mut paths = Vec::with_capacity(first.len());
        let start = self.row(&root_logits);
        let mut followers = Vec::with_capacity(first.len());
        for &tok in first {
            paths.push(PathItem {
                piece: tok as i32,
                cell: -1,
                at: 0,
                word: self.text[tok][1..].to_string(),
                log_prob: Self::log_softmax(&root_logits, tok as i32, start),
                stem: -1,
            });
            followers.push(vec![tok as i32]);
        }
        let mut node_cells = Vec::new();
        let read = vec![vec![true]; first.len()];
        let index = self.branch(&followers, &[], &read, Some(&mut node_cells))?;
        for i in 0..paths.len() {
            paths[i].at = index[i][0];
            paths[i].cell = node_cells[index[i][0]];
        }

        let mut words: Vec<Word> = Vec::new();
        let shown = n.min(NEXT_WORDS_SHOWN);
        let nth = |words: &[Word]| -> f32 {
            if words.len() < shown {
                return f32::NEG_INFINITY;
            }
            let mut lp: Vec<f32> = words.iter().map(|w| w.log_prob).collect();
            lp.select_nth_unstable_by(shown - 1, |&a, &b| desc_f32(a, b));
            lp[shown - 1]
        };

        let mut step_logits: Vec<f32> = Vec::new();
        let mut use_step_logits = false;
        let mut depth = 1usize;
        while !paths.is_empty() {
            let mut longer = Vec::new();
            for p in &paths {
                let after = if use_step_logits {
                    let off = p.at * self.vocab_size;
                    &step_logits[off..off + self.vocab_size]
                } else {
                    self.branch_logits(p.at)
                };
                let r = self.row(after);
                let ends_with_apos = p.word.ends_with('\'');
                if !ends_with_apos {
                    words.push(Word {
                        word: p.word.clone(),
                        log_prob: p.log_prob + r.end,
                    });
                }
                if r.next < 0 || depth >= NEXT_WORD_MAX_PIECES {
                    continue;
                }
                let next_piece = &self.text[r.next as usize];
                let mut q = PathItem {
                    piece: r.next,
                    cell: p.cell,
                    at: 0,
                    word: format!("{}{}", p.word, next_piece),
                    log_prob: p.log_prob + Self::log_softmax(after, r.next, r),
                    stem: p.stem,
                };
                if !ends_with_apos {
                    q.stem = if q.log_prob > words.last().unwrap().log_prob {
                        (words.len() - 1) as i32
                    } else {
                        -1
                    };
                }
                if ends_with_apos && is_contraction_end(next_piece) {
                    words.push(Word {
                        word: q.word,
                        log_prob: q.log_prob,
                    });
                    if q.stem >= 0 {
                        words[q.stem as usize].log_prob = f32::NEG_INFINITY;
                    }
                } else {
                    longer.push(q);
                }
            }
            let bar = nth(&words);
            longer.retain(|p| {
                if p.log_prob > bar {
                    true
                } else {
                    if p.stem >= 0 {
                        words[p.stem as usize].log_prob = f32::NEG_INFINITY;
                    }
                    false
                }
            });
            paths = longer;
            if paths.is_empty() {
                break;
            }

            let mut batch = Vec::with_capacity(paths.len());
            for (i, p) in paths.iter_mut().enumerate() {
                let c = self.session.alloc_cell(p.piece, p.cell);
                if c < 0 {
                    self.drop_branches();
                    return Err("sblm-en-lm: arena full in next_words()".to_string());
                }
                self.branch_cells.push(c);
                p.cell = c;
                p.at = i;
                batch.push(BatchItem {
                    cell: c,
                    need_logits: true,
                });
            }
            if self.session.eval_batch(&batch, &mut step_logits) != batch.len() as i32 {
                self.drop_branches();
                return Err("sblm-en-lm: eval_batch failed in next_words()".to_string());
            }
            use_step_logits = true;
            depth += 1;
        }

        words.sort_by(|a, b| desc_f32(a.log_prob, b.log_prob));
        let mut out: Vec<Word> = Vec::new();
        for mut w in words {
            if w.word == "i" || w.word.starts_with("i'") {
                w.word[..1].make_ascii_uppercase();
            }
            if shouted {
                w.word = w
                    .word
                    .bytes()
                    .map(|b| b.to_ascii_uppercase() as char)
                    .collect();
            }
            let wl = lower_ascii(&w.word);
            let seen = out.iter().any(|o| lower_ascii(&o.word) == wl);
            if !seen && out.len() < n && w.log_prob > f32::NEG_INFINITY {
                out.push(w);
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn score(
        &mut self,
        context: &str,
        typed: &str,
        words: &[String],
        typed_is_word: bool,
        as_typed: Option<&mut Vec<f32>>,
        typed_kept: bool,
        typed_end: Option<&mut f32>,
        piece_scores: Option<&mut PieceScores>,
    ) -> Result<Vec<f32>, String> {
        self.score_inner(
            context,
            typed,
            words,
            typed_is_word,
            as_typed,
            typed_kept,
            typed_end,
            piece_scores,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn score_inner(
        &mut self,
        context: &str,
        typed: &str,
        words: &[String],
        typed_is_word: bool,
        as_typed: Option<&mut Vec<f32>>,
        typed_kept: bool,
        typed_end: Option<&mut f32>,
        piece_scores: Option<&mut PieceScores>,
        ctx_candidate_log_probs: Option<&mut Vec<f32>>,
    ) -> Result<Vec<f32>, String> {
        let typed_text = fold(typed);
        let folded = fold(context);
        let shouted = capitals(&typed_text);
        let text_shouted = shouted && shouted_text(&format!("{folded} {typed_text}"));
        let typed_capital = typed_text
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_uppercase());
        let capital = !text_shouted && (sentence_start(&folded) || (typed_capital && !shouted));
        let shown = |w: &str, first: bool| -> String {
            let mut s = if shouted && w == typed_text {
                lower_ascii(w)
            } else {
                w.to_string()
            };
            if first && capital && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase) {
                s[..1].make_ascii_uppercase();
            }
            s
        };

        let ctx_src = if text_shouted {
            lower_ascii(&folded)
        } else {
            context.to_string()
        };
        let mut prefix = self.context_tokens(&ctx_src);
        let max_ctx = self.session.model().header().max_ctx as usize;
        prefix.push(self.typo);
        let hint_start = prefix.len();
        let letters = hint_letters(&typed_text);
        let max_hint = MAX_HINT_LETTERS.min(if max_ctx > hint_start + 2 {
            max_ctx - hint_start - 2
        } else {
            0
        });
        for b in letters.bytes().take(max_hint) {
            if let Some(pos) = ALPHABET.as_bytes().iter().position(|&c| c == b) {
                prefix.push(self.letter[pos]);
            }
        }
        prefix.push(self.sep);
        let root_logits = self.advance(&prefix)?;

        #[derive(Clone, Copy)]
        struct Term {
            after: i32,
            token: i32,
        }
        let mut followers: Vec<Vec<i32>> = vec![Vec::new(); words.len()];
        let mut from: Vec<usize> = vec![prefix.len(); words.len()];
        let mut terms: Vec<Vec<Term>> = vec![Vec::new(); words.len()];
        let mut out: Vec<f32> = vec![0.0; words.len()];
        let mut contractions: Vec<usize> = Vec::new();
        let mut spelt: Vec<Vec<i32>> = vec![Vec::new(); words.len()];

        for i in 0..words.len() {
            let w_full = &words[i];
            let mut start = 0usize;
            while start <= w_full.len() {
                let space = w_full[start..]
                    .find(' ')
                    .map(|rel| start + rel)
                    .unwrap_or(w_full.len());
                let w = shown(&fold(&w_full[start..space]), start == 0);
                if start == 0 && contraction_of(w_full, &letters) {
                    contractions.push(i);
                }
                let pieces = self.tokenize(&w, false);
                if pieces.is_empty() {
                    out[i] = f32::NEG_INFINITY;
                }
                for &t in &pieces {
                    let after = (followers[i].len() as i32) - 1;
                    terms[i].push(Term { after, token: t });
                    followers[i].push(t);
                }
                spelt[i].extend_from_slice(&pieces);
                start = space + 1;
            }
        }

        let typed_ends = !typed_kept || !contractions.is_empty();
        let starts =
            |a: &[i32], b: &[i32]| !a.is_empty() && b.len() > a.len() && &b[..a.len()] == a;
        let mut goes_on: Vec<BTreeSet<i32>> = vec![BTreeSet::new(); words.len()];
        for i in 0..words.len() {
            for o in &spelt {
                if starts(&spelt[i], o) {
                    goes_on[i].insert(o[spelt[i].len()]);
                }
            }
        }

        for i in 0..words.len() {
            let continued = !goes_on[i].is_empty();
            if (i + 1 == words.len() && typed_ends) || continued {
                let after = (followers[i].len() as i32) - 1;
                terms[i].push(Term { after, token: -1 });
            } else if !followers[i].is_empty() {
                followers[i].pop();
            }
            if from[i] + followers[i].len() > max_ctx {
                followers[i].clear();
                terms[i].clear();
                out[i] = f32::NEG_INFINITY;
            }
        }

        let in_text = |w_full: &str,
                       followers: &mut Vec<Vec<i32>>,
                       from: &mut Vec<usize>,
                       terms: &mut Vec<Vec<Term>>,
                       out: &mut Vec<f32>|
         -> usize {
            let mut f = vec![prefix[hint_start - 2]];
            let mut t_vec = Vec::new();
            let mut pos = 0usize;
            let mut valid = true;
            while pos <= w_full.len() {
                let space = w_full[pos..]
                    .find(' ')
                    .map(|rel| pos + rel)
                    .unwrap_or(w_full.len());
                let toks = self.tokenize(&shown(&fold(&w_full[pos..space]), pos == 0), false);
                if toks.is_empty() {
                    valid = false;
                    break;
                }
                for t in toks {
                    let after = (f.len() as i32) - 1;
                    t_vec.push(Term { after, token: t });
                    f.push(t);
                }
                pos = space + 1;
            }
            let after = (f.len() as i32) - 1;
            t_vec.push(Term { after, token: -1 });
            let start_at = hint_start - 2;
            if !valid || start_at + f.len() > max_ctx {
                followers.push(Vec::new());
                from.push(start_at);
                terms.push(Vec::new());
                out.push(f32::NEG_INFINITY);
            } else {
                followers.push(f);
                from.push(start_at);
                terms.push(t_vec);
                out.push(0.0);
            }
            out.len() - 1
        };

        struct Share {
            capped: Vec<(usize, usize)>,
            raised: Vec<(usize, usize)>,
        }
        let mut shares: Vec<Share> = Vec::new();
        if !contractions.is_empty() {
            let mut s = Share {
                capped: Vec::new(),
                raised: Vec::new(),
            };
            for (i, word) in words.iter().enumerate() {
                if !word.contains(' ')
                    && hint_letters(&fold(word)) == letters
                    && (typed_is_word || word != typed)
                {
                    let idx = in_text(word, &mut followers, &mut from, &mut terms, &mut out);
                    s.raised.push((i, idx));
                }
            }
            if !s.raised.is_empty() {
                for &i in &contractions {
                    let idx = in_text(&words[i], &mut followers, &mut from, &mut terms, &mut out);
                    s.capped.push((i, idx));
                }
                shares.push(s);
            }
        }
        let mut same_letters: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for i in 0..words.len().saturating_sub(1) {
            if !words[i].contains(' ') && out[i] > f32::NEG_INFINITY {
                same_letters
                    .entry(stripped(&hint_letters(&fold(&words[i]))))
                    .or_default()
                    .push(i);
            }
        }
        let stripped_letters = stripped(&letters);
        for (key, group) in &same_letters {
            let has_apos = group.iter().any(|&i| words[i].contains('\''));
            let all_apos = group.iter().all(|&i| words[i].contains('\''));
            if key != &stripped_letters && has_apos && !all_apos {
                let mut s = Share {
                    capped: Vec::new(),
                    raised: Vec::new(),
                };
                for &i in group {
                    let idx = in_text(&words[i], &mut followers, &mut from, &mut terms, &mut out);
                    if words[i].contains('\'') {
                        s.capped.push((i, idx));
                    } else {
                        s.raised.push((i, idx));
                    }
                }
                shares.push(s);
            }
        }

        // For short confusable non-word typos (2-3 letters, e.g. `ot` -> `of`/`or`/`to`/`not`)
        // with preceding sentence context, also score up to 5 competing candidates in pure context
        // `P(w | context)` (sharing the already-cached prefix before `<T>`) so `rank()` can pool it
        // with the hint-conditioned distribution without inflating latency on longer words.
        let mut ctx_cand_indices: Vec<Option<usize>> = Vec::new();
        if ctx_candidate_log_probs.is_some()
            && hint_start >= 3
            && !typed_is_word
            && contractions.is_empty()
            && (2..=3).contains(&letters.len())
            && words.len() >= 3
        {
            const MAX_CTX_BLEND_CANDS: usize = 5;
            let cand_n = words.len() - 1;
            let max_len = typed_text.len() + 2;
            let eligible: Vec<usize> = (0..cand_n.min(MAX_CTX_BLEND_CANDS))
                .filter(|&i| {
                    out[i].is_finite()
                        && !words[i].contains(' ')
                        && words[i].len() <= max_len
                        && spelt[i].len() <= 2
                })
                .collect();
            if eligible.len() >= 2 {
                ctx_cand_indices.resize(cand_n, None);
                for share in &shares {
                    for &(i, text_idx) in share.capped.iter().chain(share.raised.iter()) {
                        if i < cand_n && eligible.contains(&i) {
                            ctx_cand_indices[i] = Some(text_idx);
                        }
                    }
                }
                for i in eligible {
                    if ctx_cand_indices[i].is_none() {
                        let idx =
                            in_text(&words[i], &mut followers, &mut from, &mut terms, &mut out);
                        ctx_cand_indices[i] = Some(idx);
                    }
                }
            }
        }

        let ending = |i: usize, l: &[f32], r: Row| -> f32 {
            if i + 1 >= words.len() {
                return r.end;
            }
            let mut p = 0.0f32;
            for &t in &goes_on[i] {
                p += Self::log_softmax(l, t, r).exp();
            }
            (-p.min(0.999)).ln_1p()
        };

        let hint = self.row(&root_logits);
        let mut own = vec![0.0f32; words.len()];
        for i in 0..terms.len() {
            for &t in &terms[i] {
                if t.after < 0 {
                    let lp = if t.token < 0 {
                        ending(i, &root_logits, hint)
                    } else {
                        Self::log_softmax(&root_logits, t.token, hint)
                    };
                    out[i] += lp;
                    if t.token >= 0 && i < own.len() {
                        own[i] += lp;
                    }
                }
            }
        }

        let mut end = 0.0f32;
        let mut read = Vec::with_capacity(followers.len());
        for i in 0..followers.len() {
            let mut rv = vec![false; followers[i].len()];
            for &t in &terms[i] {
                if t.after >= 0 {
                    rv[t.after as usize] = true;
                }
            }
            read.push(rv);
        }
        let index = self.branch(&followers, &from, &read, None)?;
        let mut rows: HashMap<usize, Row> = HashMap::new();
        for i in 0..terms.len() {
            for &t in &terms[i] {
                if t.after < 0 {
                    continue;
                }
                let at = index[i][t.after as usize];
                let after = self.branch_logits(at);
                let r = *rows.entry(at).or_insert_with(|| self.row(after));
                let lp = if t.token < 0 {
                    ending(i, after, r)
                } else {
                    Self::log_softmax(after, t.token, r)
                };
                out[i] += lp;
                if t.token >= 0 && i < own.len() {
                    own[i] += lp;
                }
                if t.token < 0 && i + 1 == words.len() {
                    end = r.end;
                }
            }
        }
        if let Some(te) = typed_end {
            *te = end;
        }
        if let Some(ps) = piece_scores {
            *ps = PieceScores {
                prompt: prefix,
                pieces: spelt,
                log_probs: own,
            };
        }
        let hinted = out.clone();
        if let Some(at_out) = as_typed {
            at_out.clear();
            at_out.extend_from_slice(&hinted[..words.len()]);
        }

        let log_sum = |v: &[f32]| -> f32 {
            let top = v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            if !top.is_finite() {
                return f32::NEG_INFINITY;
            }
            let sum: f32 = v.iter().map(|&x| (x - top).exp()).sum();
            top + sum.ln()
        };
        for share in &shares {
            let mut hints = Vec::new();
            let mut texts_lp = Vec::new();
            for &(i, text_idx) in share.capped.iter().chain(share.raised.iter()) {
                hints.push(hinted[i]);
                texts_lp.push(out[text_idx]);
            }
            let both = log_sum(&hints);
            let all = log_sum(&texts_lp);
            if !both.is_finite() || !all.is_finite() {
                continue;
            }
            for &(c, text_idx) in &share.capped {
                out[c] = out[c].min(both + out[text_idx] - all);
            }
            let rh: Vec<f32> = share.raised.iter().map(|&(t, _)| hinted[t]).collect();
            let rt: Vec<f32> = share
                .raised
                .iter()
                .map(|&(_, text_idx)| out[text_idx])
                .collect();
            let rhl = log_sum(&rh);
            let rtl = log_sum(&rt);
            if !rhl.is_finite() || !rtl.is_finite() {
                continue;
            }
            let lift = (both + rtl - all - rhl).max(0.0);
            for &(t, _) in &share.raised {
                out[t] = hinted[t] + lift;
            }
        }
        if let Some(ctx_out) = ctx_candidate_log_probs {
            ctx_out.clear();
            if !ctx_cand_indices.is_empty() {
                ctx_out.reserve(ctx_cand_indices.len());
                for slot in &ctx_cand_indices {
                    ctx_out.push(slot.map_or(f32::NEG_INFINITY, |idx| out[idx]));
                }
            }
        }
        out.truncate(words.len());
        if shouted && !text_shouted && typed_is_word {
            for &i in &contractions {
                out[i] = f32::NEG_INFINITY;
            }
        }
        Ok(out)
    }

    pub fn score_in_context(
        &mut self,
        context: &str,
        words: &[String],
    ) -> Result<Vec<f32>, String> {
        let mut out = vec![0.0f32; words.len()];
        if words.is_empty() {
            return Ok(out);
        }
        let folded = fold(context);
        let shouted = shouted_text(&folded);
        let ctx_src = if shouted {
            lower_ascii(&folded)
        } else {
            context.to_string()
        };
        let prefix = self.context_tokens(&ctx_src);
        let root_logits = self.advance(&prefix)?;
        let start = self.row(&root_logits);

        let max_ctx = self.session.model().header().max_ctx as usize;
        let mut pieces: Vec<Vec<i32>> = vec![Vec::new(); words.len()];
        for i in 0..words.len() {
            let mut pos = 0usize;
            while pos <= words[i].len() {
                let space = words[i][pos..]
                    .find(' ')
                    .map(|rel| pos + rel)
                    .unwrap_or(words[i].len());
                let mut w = fold(&words[i][pos..space]);
                if shouted {
                    w = lower_ascii(&w);
                }
                let part = self.tokenize(&w, false);
                pieces[i].extend_from_slice(&part);
                pos = space + 1;
            }
            if pieces[i].is_empty() || prefix.len() + pieces[i].len() > max_ctx {
                pieces[i].clear();
                out[i] = f32::NEG_INFINITY;
            } else {
                out[i] = Self::log_softmax(&root_logits, pieces[i][0], start);
            }
        }

        const CHUNK: usize = 32;
        let mut base = 0usize;
        while base < words.len() {
            let count = CHUNK.min(words.len() - base);
            let mut followers = vec![Vec::new(); count];
            let mut read = vec![Vec::new(); count];
            for k in 0..count {
                let p = &pieces[base + k];
                if p.is_empty() {
                    continue;
                }
                followers[k] = p.clone();
                read[k] = vec![true; p.len()];
            }
            let index = self.branch(&followers, &[], &read, None)?;
            let mut rows: HashMap<usize, Row> = HashMap::new();
            for k in 0..count {
                let p = &pieces[base + k];
                if p.is_empty() {
                    continue;
                }
                for j in 1..p.len() {
                    let at = index[k][j - 1];
                    let after = self.branch_logits(at);
                    let r = *rows.entry(at).or_insert_with(|| self.row(after));
                    out[base + k] += Self::log_softmax(after, p[j], r);
                }
                let end_at = index[k][p.len() - 1];
                let after = self.branch_logits(end_at);
                let r = *rows.entry(end_at).or_insert_with(|| self.row(after));
                out[base + k] += r.end;
            }
            base += CHUNK;
        }
        Ok(out)
    }
}

pub fn ranked_words(typed: &str, candidates: &[Candidate], max_candidates: usize) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for c in candidates {
        if c.word != typed && words.len() < max_candidates && !words.contains(&c.word) {
            words.push(c.word.clone());
        }
    }
    words.push(typed.to_string());
    words
}

#[allow(clippy::too_many_arguments)]
pub fn decide(
    typed: &str,
    candidates: &[Candidate],
    typed_is_word: bool,
    log_probs: &[f32],
    typed_is_learned: bool,
    as_typed: &[f32],
    typed_end: f32,
    max_candidates: usize,
) -> Ranked {
    let words = ranked_words(typed, candidates, max_candidates);
    let decoder = |word: &str| -> f32 {
        let mut d = 0.0f32;
        for c in candidates {
            if c.word == word && c.decoder_score > d {
                d = c.decoder_score;
            }
        }
        d.max(MIN_DECODER_SCORE)
    };
    let cap = if typed_is_word {
        MAX_DECODER_SCORE
    } else {
        f32::INFINITY
    };
    let typed_decoder = decoder(typed).min(cap);
    let last_idx = words.len() - 1;
    let mut score = vec![0.0f32; words.len()];
    score[last_idx] = log_probs[last_idx] + DECODER_WEIGHT * typed_decoder.ln();
    let letters = hint_letters(&fold(typed));
    let contraction = |i: usize| contraction_of(&words[i], &letters);
    let titled = !typed.is_empty()
        && typed.as_bytes()[0].is_ascii_uppercase()
        && !typed.as_bytes()[1..].iter().any(|b| b.is_ascii_uppercase());
    let mut commit = vec![f32::NEG_INFINITY; words.len()];
    let mut contractions = false;
    for i in 0..last_idx {
        contractions |= contraction(i);
    }
    let typed_lower = lower_ascii(typed);
    let mut typed_best = log_probs[last_idx];
    for i in 0..last_idx {
        if lower_ascii(&words[i]) == typed_lower && log_probs[i] > typed_best {
            typed_best = log_probs[i];
        }
    }
    let stripped_letters = stripped(&letters);
    for i in 0..last_idx {
        let own_letters = stripped(&hint_letters(&fold(&words[i]))) == stripped_letters;
        score[i] = log_probs[i]
            + DECODER_WEIGHT
                * decoder(&words[i])
                    .min(if own_letters { cap } else { MAX_DECODER_SCORE })
                    .ln();
        if !typed_is_word || !contraction(i) {
            if typed_is_word || !contractions || contraction(i) {
                commit[i] = score[i];
            }
            if !typed_is_word || lower_ascii(&words[i]) != typed_lower {
                commit[i] += typed_end;
            }
            continue;
        }
        score[i] = log_probs[i] + DECODER_WEIGHT * typed_decoder.ln();
        if !as_typed.is_empty() && log_probs[i] > typed_best {
            commit[i] = score[last_idx] + as_typed[i] - as_typed[last_idx]
                + DECODER_WEIGHT * (decoder(&words[i]) / typed_decoder).ln();
            score[i] = score[i].max(commit[i]);
        }
    }

    let mut order: Vec<usize> = (0..last_idx).collect();
    order.sort_by(|&a, &b| desc_f32(score[a], score[b]));
    let learned = |i: usize| candidates.iter().any(|c| c.learned && c.word == words[i]);

    let mut out = Ranked {
        strip: Vec::new(),
        committed: typed.to_string(),
    };
    for &i in &order {
        if !learned(i) {
            out.strip.push(words[i].clone());
        }
    }
    for (i, word) in words[..last_idx].iter().enumerate() {
        if learned(i) {
            let pos = i.min(out.strip.len());
            out.strip.insert(pos, word.clone());
        }
    }

    if !order.is_empty() {
        let mut best = 0usize;
        for i in 1..last_idx {
            if commit[i] > commit[best] {
                best = i;
            }
        }
        let one_letter = typed.bytes().filter(|&b| (b & 0xc0) != 0x80).count() == 1;
        let same_word = lower_ascii(&words[best]) == typed_lower;
        let recased = !one_letter && same_word;
        let margin = if (recased && titled) || (!typed_is_word && contractions) {
            0.0
        } else if typed_is_word {
            MARGIN_WORD
        } else {
            let best_dec = decoder(&words[best]);
            let best_lp = log_probs[best];
            let typed_lp = log_probs[last_idx];
            if best_dec < NON_WORD_LOW_DECODER {
                MARGIN_NON_WORD_LOW_DECODER
            } else if letters.len() >= 3
                && best_dec >= NON_WORD_STRONG_DECODER
                && best_lp >= STRONG_DECODER_MIN_CAND_LP
                && !(typed_lp > STRONG_DECODER_TYPED_KEEP_LP && best_lp < typed_lp)
            {
                MARGIN_NON_WORD_STRONG_DECODER
            } else if letters.len() >= 3 && best_dec >= NON_WORD_MED_DECODER && best_lp > typed_lp {
                MARGIN_NON_WORD_MED_DECODER
            } else {
                MARGIN_NON_WORD
            }
        };
        if !typed_is_learned
            && (!one_letter || same_word)
            && commit[best] - score[last_idx] > margin
        {
            out.committed = words[best].clone();
        }
    }
    out
}

pub fn rank(
    model: &mut EnglishLm,
    context: &str,
    typed: &str,
    candidates: &[Candidate],
    typed_is_word: bool,
    typed_is_learned: bool,
) -> Result<Ranked, String> {
    let mut as_typed = Vec::new();
    let mut ctx_lps = Vec::new();
    let mut typed_end = 0.0f32;
    let limit = scored_limit(context);
    let words = ranked_words(typed, candidates, limit);
    let mut log_probs = model.score_inner(
        context,
        typed,
        &words,
        typed_is_word,
        Some(&mut as_typed),
        typed_is_learned,
        Some(&mut typed_end),
        None,
        Some(&mut ctx_lps),
    )?;
    if ctx_lps.len() + 1 == log_probs.len() && ctx_lps.len() >= 2 {
        let log_sum = |vals: &[f32]| -> f32 {
            let top = vals.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            if !top.is_finite() {
                return f32::NEG_INFINITY;
            }
            let sum: f32 = vals
                .iter()
                .filter(|x| x.is_finite())
                .map(|&x| (x - top).exp())
                .sum();
            top + sum.ln()
        };
        let mut h_vals = Vec::with_capacity(ctx_lps.len());
        let mut c_vals = Vec::with_capacity(ctx_lps.len());
        for i in 0..ctx_lps.len() {
            if log_probs[i].is_finite() && ctx_lps[i].is_finite() {
                h_vals.push(log_probs[i]);
                c_vals.push(ctx_lps[i]);
            }
        }
        if h_vals.len() >= 2 {
            let z_hint = log_sum(&h_vals);
            let z_ctx = log_sum(&c_vals);
            if z_hint.is_finite() && z_ctx.is_finite() {
                for (i, &c_lp) in ctx_lps.iter().enumerate() {
                    if log_probs[i].is_finite() && c_lp.is_finite() {
                        let ctx_norm = c_lp - z_ctx + z_hint;
                        log_probs[i] = (1.0 - CONTEXT_PRIOR_BLEND) * log_probs[i]
                            + CONTEXT_PRIOR_BLEND * ctx_norm;
                    }
                }
            }
        }
    }
    Ok(decide(
        typed,
        candidates,
        typed_is_word,
        &log_probs,
        typed_is_learned,
        &as_typed,
        typed_end,
        limit,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_non_word_calibration_protects_low_decoder_oov_and_fixes_strong_typos() {
        // Distant low-decoder candidate (`constexpr` -> `context`, dec=0.0139) requires
        // MARGIN_NON_WORD_LOW_DECODER (14.0) so it does not hijack OOV technical keywords.
        let constexpr_cands = vec![Candidate::new("context", 0.0139)];
        let constexpr_res = decide(
            "constexpr",
            &constexpr_cands,
            false,
            &[-3.27, -11.56],
            false,
            &[],
            -0.06,
            SCORED_CANDIDATES,
        );
        assert_eq!(constexpr_res.committed, "constexpr");

        // Strong spatial typo (`teh` -> `the`, dec=0.2509) commits under strong-decoder margin.
        let teh_cands = vec![Candidate::new("the", 0.2509)];
        let teh_res = decide(
            "teh",
            &teh_cands,
            false,
            &[-2.34, -4.45],
            false,
            &[],
            -1.09,
            SCORED_CANDIDATES,
        );
        assert_eq!(teh_res.committed, "the");

        // Valid OOV spelling strongly preferred by the LM (`licence` lp=-0.65 vs `license` lp=-1.16)
        // is preserved despite strong decoder proximity.
        let licence_cands = vec![Candidate::new("license", 0.2313)];
        let licence_res = decide(
            "licence",
            &licence_cands,
            false,
            &[-1.16, -0.65],
            false,
            &[],
            0.0,
            SCORED_CANDIDATES,
        );
        assert_eq!(licence_res.committed, "licence");
    }
}
