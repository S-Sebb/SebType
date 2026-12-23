//! SebType's Japanese language model (`JaLm`) on the `sebtype-lm` runtime.
//! Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::cjk_context::{next_codepoint, ContextWindow};
use crate::model::Model;
use crate::session::{BatchItem, Session, EVAL_CANCELLED};
use crate::zh_lm::{select_top_k, Profile, ProfileStep, Text};

pub const MAX_INPUT: usize = 64;

const CELLS: usize = 768;
const TREE_MAX: usize = 240;
const NEXT_FIRST: usize = 8;
const NEXT_BEAM: usize = 6;
const NEXT_MAX: usize = 6;

#[inline]
fn is_japanese(c: u32) -> bool {
    (0x3400..=0x4dbf).contains(&c)
        || (0x4e00..=0x9fff).contains(&c)
        || (0x3041..=0x3096).contains(&c)
        || (0x30a1..=0x30f6).contains(&c)
        || c == 0x30fc
        || c == 0x3005
}

fn is_single_japanese_piece(s: &str) -> bool {
    let mut pos = 0usize;
    let cp = next_codepoint(s, &mut pos);
    pos == s.len() && cp != 0 && is_japanese(cp)
}

#[inline]
fn is_typed_char(c: u32) -> bool {
    (0x3041..=0x3096).contains(&c)
        || c == 0x30fc
        || (b'a' as u32..=b'z' as u32).contains(&c)
        || c == b'\'' as u32
        || c == b'-' as u32
}

#[inline]
fn log_sigmoid(x: f32) -> f32 {
    if x >= 0.0 {
        -(-x).exp().ln_1p()
    } else {
        x - x.exp().ln_1p()
    }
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

struct Node {
    cell: i32,
    norm: f32,
    logit_slot: usize,
}

pub struct JaLm {
    session: Session,
    vocab_size: usize,
    tok_t: i32,
    tok_s: i32,
    tok_e: i32,
    tok_b: i32,
    bos: i32,
    ja_tokens: Vec<i32>,
    standalone_ja: Vec<i32>,

    cached: Vec<i32>,
    cached_cells: Vec<i32>,
    branch_cells: Vec<i32>,
    ctx_window: ContextWindow,

    example: Vec<i32>,
    nodes: BTreeMap<Vec<i32>, Node>,
    node_logits: Vec<f32>,
    guesses: Vec<Vec<i32>>,
    empty_words: (usize, Vec<Text>),

    pub profile: Profile,
    stale: Option<Box<dyn FnMut() -> bool + Send>>,
}

impl JaLm {
    pub fn open(
        path: impl AsRef<Path>,
        threads: usize,
        polling: bool,
        offset: i64,
        length: i64,
    ) -> Result<Self, String> {
        let model = Model::from_file(path.as_ref(), offset, length)
            .ok_or_else(|| format!("sblm-ja-lm: can't load {}", path.as_ref().display()))?;
        Self::from_model(Arc::new(model), threads, polling)
    }

    pub fn from_model(model: Arc<Model>, threads: usize, polling: bool) -> Result<Self, String> {
        let tok = model.tokenizer();
        let vocab_size = tok.vocab_size();
        let bos = tok.bos_id();
        let tok_t = tok.tok_t_id();
        let tok_s = tok.tok_s_id();
        let tok_e = tok.tok_e_id();
        let tok_b = tok.tok_b_id();
        if bos < 0 || tok_t < 0 || tok_s < 0 || tok_e < 0 || tok_b < 0 {
            return Err("sblm-ja-lm: missing special tokens (<T>/<S>/<E>/<B>/<s>)".to_string());
        }

        const STANDALONE_PARTICLES: &[&str] = &[
            "は", "が", "の", "を", "に", "で", "と", "も", "へ", "や", "か", "ね", "よ", "わ",
        ];
        let mut ja_tokens = Vec::new();
        let mut standalone_ja = Vec::new();
        for t in 0..vocab_size {
            let ti = t as i32;
            if tok.is_control(t) || ti == tok_t || ti == tok_s || ti == tok_e || ti == tok_b {
                continue;
            }
            let txt = tok.piece_text(t);
            if is_single_japanese_piece(txt) {
                ja_tokens.push(ti);
                if STANDALONE_PARTICLES.contains(&txt) {
                    standalone_ja.push(ti);
                }
            }
        }
        if ja_tokens.is_empty() {
            return Err("sblm-ja-lm: no Japanese pieces in vocabulary".to_string());
        }

        let session = Session::try_new(model, threads, polling, CELLS, None)?;
        let mut lm = Self {
            session,
            vocab_size,
            tok_t,
            tok_s,
            tok_e,
            tok_b,
            bos,
            ja_tokens,
            standalone_ja,
            cached: Vec::new(),
            cached_cells: Vec::new(),
            branch_cells: Vec::new(),
            ctx_window: ContextWindow::default(),
            example: Vec::new(),
            nodes: BTreeMap::new(),
            node_logits: Vec::new(),
            guesses: Vec::new(),
            empty_words: (0, Vec::new()),
            profile: Profile::default(),
            stale: None,
        };
        let max_text = lm.max_context_tokens().saturating_sub(1);
        lm.ctx_window.set_budget(128, 256, max_text);
        Ok(lm)
    }

    pub fn set_stale_check<F>(&mut self, f: F)
    where
        F: FnMut() -> bool + Send + 'static,
    {
        self.stale = Some(Box::new(f));
    }

    pub fn clear_stale_check(&mut self) {
        self.stale = None;
    }

    #[inline]
    fn is_stale(&mut self) -> bool {
        self.stale.as_mut().is_some_and(|f| f())
    }

    #[inline]
    fn eval_batch_cancel(&mut self, batch: &[BatchItem], logits: &mut Vec<f32>) -> i32 {
        let stale = &mut self.stale;
        self.session
            .eval_batch_with_cancel(batch, logits, || stale.as_mut().is_some_and(|f| f()))
    }

    fn rollback_cached(&mut self, keep: usize) {
        for &c in &self.cached_cells[keep..] {
            self.session.free_cell(c);
        }
        self.cached.truncate(keep);
        self.cached_cells.truncate(keep);
    }

    #[inline]
    fn node_logits_slice(&self, slot: usize) -> &[f32] {
        let off = slot * self.vocab_size;
        &self.node_logits[off..off + self.vocab_size]
    }

    #[inline]
    pub fn raw_model(&self) -> &Model {
        self.session.model()
    }

    #[inline]
    pub fn session(&self) -> &Session {
        &self.session
    }

    fn max_context_tokens(&self) -> usize {
        let max_ctx = self.session.model().header().max_ctx as usize;
        if max_ctx > MAX_INPUT + 48 {
            384.min(max_ctx - MAX_INPUT - 48)
        } else if max_ctx > 16 {
            max_ctx / 2
        } else {
            1
        }
    }

    pub fn set_context_budget(&mut self, min_chars: usize, max_chars: usize) {
        let max_text = self.max_context_tokens().saturating_sub(1);
        self.ctx_window.set_budget(min_chars, max_chars, max_text);
    }

    pub fn window(&self, context: &str) -> String {
        self.ctx_window.window(context)
    }

    fn tokenize(&self, text: &str) -> Vec<i32> {
        self.session.model().tokenizer().encode_char(text, false)
    }

    fn context_tokens(&mut self, context: &str) -> Vec<i32> {
        let max_ctx_toks = self.max_context_tokens();
        let bos = self.bos;
        let model = self.session.model_arc().clone();
        self.ctx_window
            .tokenize_clamped(context, bos, max_ctx_toks, |s| {
                model.tokenizer().encode_char(s, false)
            })
    }

    fn typed_tokens(&self, typed: &str) -> Vec<i32> {
        let mut filtered = String::with_capacity(typed.len());
        let mut pos = 0usize;
        while pos < typed.len() {
            let start = pos;
            let cp = next_codepoint(typed, &mut pos);
            if (b'A' as u32..=b'Z' as u32).contains(&cp) {
                filtered.push(((cp - b'A' as u32 + b'a' as u32) as u8) as char);
            } else if is_typed_char(cp) {
                filtered.push_str(&typed[start..pos]);
            }
        }
        let mut toks = self.tokenize(&filtered);
        if toks.len() > MAX_INPUT {
            toks.truncate(MAX_INPUT);
        }
        toks
    }

    fn example_prefix(&mut self, context: &str, typed: &str) -> Vec<i32> {
        let mut prefix = self.context_tokens(context);
        prefix.push(self.tok_t);
        let typ = self.typed_tokens(typed);
        prefix.extend_from_slice(&typ);
        prefix.push(self.tok_s);
        prefix
    }

    fn clear_branches(&mut self) {
        self.session.free_cells(&self.branch_cells);
        self.branch_cells.clear();
        self.example.clear();
        self.nodes.clear();
        self.node_logits.clear();
    }

    pub fn trim(&mut self) {
        self.clear_branches();
        self.branch_cells.shrink_to_fit();
        self.node_logits.shrink_to_fit();
        self.session.trim();
    }

    fn reset_state(&mut self) {
        self.session.reset();
        self.cached.clear();
        self.cached_cells.clear();
        self.branch_cells.clear();
        self.example.clear();
        self.nodes.clear();
        self.node_logits.clear();
        self.ctx_window.clear();
    }

    fn advance(&mut self, prefix: &[i32]) -> Result<Option<Vec<f32>>, String> {
        if prefix.is_empty() {
            return Err("sblm-ja-lm: empty prefix in advance()".to_string());
        }
        if self.is_stale() {
            return Ok(None);
        }
        let t0 = Instant::now();
        self.clear_branches();
        let mut keep = 0usize;
        while keep < self.cached.len() && keep < prefix.len() && self.cached[keep] == prefix[keep] {
            keep += 1;
        }
        keep = keep.min(prefix.len() - 1);
        self.rollback_cached(keep);

        let mut batch = Vec::with_capacity(prefix.len() - keep);
        let mut parent = if keep > 0 {
            self.cached_cells[keep - 1]
        } else {
            -1
        };
        for i in keep..prefix.len() {
            let c = self.session.alloc_cell(prefix[i], parent);
            if c < 0 {
                self.reset_state();
                return Err("sblm-ja-lm: arena full in advance()".to_string());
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
        self.profile.decodes += 1;
        self.profile.tokens += batch.len() as i32;
        let n_logits = self.eval_batch_cancel(&batch, &mut logits);
        if n_logits == EVAL_CANCELLED {
            self.rollback_cached(keep);
            return Ok(None);
        }
        if n_logits != 1 {
            self.reset_state();
            return Err("sblm-ja-lm: eval_batch failed in advance()".to_string());
        }
        self.profile.us[ProfileStep::Advance as usize] += t0.elapsed().as_secs_f64() * 1e6;
        Ok(Some(logits))
    }

    fn decode_example(&mut self, prefix: &[i32], followers: &[Vec<i32>]) -> Result<bool, String> {
        if prefix.is_empty() {
            return Err("sblm-ja-lm: empty prefix in decode_example()".to_string());
        }
        if self.is_stale() {
            return Ok(false);
        }
        let t_cache = Instant::now();
        let max_ctx = self.session.model().header().max_ctx as usize;
        let max_follower_len = max_ctx.saturating_sub(prefix.len());
        let mut at: BTreeMap<Vec<i32>, usize> = BTreeMap::new();
        let mut paths: Vec<Vec<i32>> = Vec::new();
        let mut parent_idx: Vec<i32> = Vec::new();

        for f in followers {
            if f.is_empty() || f.len() > max_follower_len {
                continue;
            }
            let mut added = 0usize;
            for n in 1..=f.len() {
                if !at.contains_key(&f[..n]) {
                    added += 1;
                }
            }
            if paths.len() + added > TREE_MAX {
                continue;
            }
            let mut path = Vec::with_capacity(f.len());
            let mut prev = -1i32;
            for &t in f {
                path.push(t);
                let idx = if let Some(&existing) = at.get(&path) {
                    existing
                } else {
                    let new_idx = paths.len();
                    at.insert(path.clone(), new_idx);
                    paths.push(path.clone());
                    parent_idx.push(prev);
                    new_idx
                };
                prev = idx as i32;
            }
        }

        let mut keep = 0usize;
        while keep < self.cached.len() && keep < prefix.len() && self.cached[keep] == prefix[keep] {
            keep += 1;
        }
        keep = keep.min(prefix.len() - 1);
        let aside =
            !paths.is_empty() && keep + 1 == prefix.len() && self.cached.len() > prefix.len();

        self.clear_branches();
        if !aside {
            self.rollback_cached(keep);
        }

        let mut batch = Vec::with_capacity((prefix.len() - keep) + paths.len());
        let mut root_cell = if keep > 0 {
            self.cached_cells[keep - 1]
        } else {
            -1
        };
        for i in keep..prefix.len() {
            let c = self.session.alloc_cell(prefix[i], root_cell);
            if c < 0 {
                self.reset_state();
                return Err("sblm-ja-lm: arena full for prefix".to_string());
            }
            if aside {
                self.branch_cells.push(c);
            } else {
                self.cached.push(prefix[i]);
                self.cached_cells.push(c);
            }
            batch.push(BatchItem {
                cell: c,
                need_logits: i + 1 == prefix.len(),
            });
            root_cell = c;
        }

        let mut tree_cells = vec![-1i32; paths.len()];
        for i in 0..paths.len() {
            let parent = if parent_idx[i] < 0 {
                root_cell
            } else {
                tree_cells[parent_idx[i] as usize]
            };
            let c = self.session.alloc_cell(*paths[i].last().unwrap(), parent);
            if c < 0 {
                self.reset_state();
                return Err("sblm-ja-lm: arena full for tree".to_string());
            }
            self.branch_cells.push(c);
            tree_cells[i] = c;
            batch.push(BatchItem {
                cell: c,
                need_logits: true,
            });
        }
        self.profile.us[ProfileStep::BranchCache as usize] += t_cache.elapsed().as_secs_f64() * 1e6;

        let t_dec = Instant::now();
        self.profile.decodes += 1;
        self.profile.tokens += batch.len() as i32;
        let n_logits = {
            let stale = &mut self.stale;
            let node_logits = &mut self.node_logits;
            self.session
                .eval_batch_with_cancel(&batch, node_logits, || stale.as_mut().is_some_and(|f| f()))
        };
        if n_logits == EVAL_CANCELLED {
            self.clear_branches();
            if !aside {
                self.rollback_cached(keep);
            }
            return Ok(false);
        }
        if n_logits != (1 + paths.len()) as i32 {
            self.reset_state();
            return Err("sblm-ja-lm: eval_batch failed in decode_example()".to_string());
        }
        self.profile.us[ProfileStep::BranchDecode as usize] += t_dec.elapsed().as_secs_f64() * 1e6;

        let t_norm = Instant::now();
        let root_norm = self.log_norm(self.node_logits_slice(0));
        self.nodes.insert(
            Vec::new(),
            Node {
                cell: root_cell,
                norm: root_norm,
                logit_slot: 0,
            },
        );
        for (i, path) in paths.into_iter().enumerate() {
            let slot = i + 1;
            let norm = self.log_norm(self.node_logits_slice(slot));
            self.nodes.insert(
                path,
                Node {
                    cell: tree_cells[i],
                    norm,
                    logit_slot: slot,
                },
            );
        }
        self.example = prefix.to_vec();
        self.profile.us[ProfileStep::ScoreNorm as usize] += t_norm.elapsed().as_secs_f64() * 1e6;
        Ok(true)
    }

    #[inline]
    fn log_norm(&self, logits: &[f32]) -> f32 {
        let skip = if self.tok_b >= 0 && (self.tok_b as usize) < self.vocab_size {
            self.tok_b as usize
        } else {
            self.vocab_size
        };
        self.session
            .kernels()
            .log_norm_f32(&logits[..self.vocab_size], skip, 16.0)
    }

    #[inline]
    fn log_end(&self, logits: &[f32]) -> f32 {
        log_sigmoid(logits[self.tok_b as usize])
    }

    fn path_scores(&mut self, paths: &[Vec<i32>]) -> Vec<f32> {
        let t0 = Instant::now();
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            let mut path = Vec::with_capacity(p.len());
            let mut acc = 0.0f32;
            for &tok in p {
                let Some(n) = self.nodes.get(&path) else {
                    acc = f32::NEG_INFINITY;
                    break;
                };
                let l = self.node_logits_slice(n.logit_slot);
                acc += l[tok as usize] - n.norm;
                if tok == self.tok_e {
                    acc += self.log_end(l);
                }
                path.push(tok);
            }
            out.push(acc);
        }
        self.profile.us[ProfileStep::ScoreNorm as usize] += t0.elapsed().as_secs_f64() * 1e6;
        out
    }

    pub fn prime(&mut self, context: &str) -> Result<(), String> {
        self.guesses.clear();
        let ctx = self.context_tokens(context);
        let _ = self.advance(&ctx)?;
        Ok(())
    }

    pub fn score(
        &mut self,
        context: &str,
        typed: &str,
        texts: &[String],
    ) -> Result<Vec<f32>, String> {
        if self.is_stale() {
            return Ok(vec![f32::NEG_INFINITY; texts.len()]);
        }
        let t0 = Instant::now();
        let prefix = self.example_prefix(context, typed);
        let max_ctx = self.session.model().header().max_ctx as usize;
        let max_cand_len = max_ctx.saturating_sub(prefix.len());
        let mut pieces = Vec::with_capacity(texts.len());
        let mut followers = Vec::with_capacity(texts.len());
        for text in texts {
            let mut p = self.tokenize(text);
            if p.len() < max_cand_len {
                followers.push(p.clone());
            }
            p.push(self.tok_e);
            pieces.push(p);
        }
        for g in &self.guesses {
            if !followers.contains(g) {
                followers.push(g.clone());
            }
        }
        self.profile.us[ProfileStep::Prefix as usize] += t0.elapsed().as_secs_f64() * 1e6;

        if !self.decode_example(&prefix, &followers)? {
            return Ok(vec![f32::NEG_INFINITY; texts.len()]);
        }
        Ok(self.path_scores(&pieces))
    }

    pub fn score_fast(
        &mut self,
        context: &str,
        typed: &str,
        texts: &[String],
    ) -> Result<Vec<f32>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        if self.is_stale() {
            return Ok(vec![f32::NEG_INFINITY; texts.len()]);
        }
        let t0 = Instant::now();
        let prefix = self.example_prefix(context, typed);
        let mut pieces: Vec<Vec<i32>> = Vec::with_capacity(texts.len());
        for text in texts {
            let mut p = self.tokenize(text);
            p.push(self.tok_e);
            pieces.push(p);
        }
        self.profile.us[ProfileStep::Prefix as usize] += t0.elapsed().as_secs_f64() * 1e6;

        let t_cache = Instant::now();
        let max_ctx = self.session.model().header().max_ctx as usize;
        let max_cand_len = max_ctx.saturating_sub(prefix.len());
        let mut at: BTreeMap<Vec<i32>, usize> = BTreeMap::new();
        let mut paths: Vec<Vec<i32>> = Vec::new();
        let mut parent_idx: Vec<i32> = Vec::new();
        let mut omitted = vec![false; pieces.len()];

        for (ci, p) in pieces.iter().enumerate() {
            if p.len() > max_cand_len {
                omitted[ci] = true;
                continue;
            }
            if p.len() <= 1 {
                continue;
            }
            let flen = p.len() - 1;
            let mut added = 0usize;
            for n in 1..=flen {
                if !at.contains_key(&p[..n]) {
                    added += 1;
                }
            }
            if paths.len() + added > TREE_MAX {
                omitted[ci] = true;
                continue;
            }
            let mut path = Vec::with_capacity(flen);
            let mut prev = -1i32;
            for &tok in &p[..flen] {
                path.push(tok);
                let idx = if let Some(&existing) = at.get(&path) {
                    existing
                } else {
                    let new_idx = paths.len();
                    at.insert(path.clone(), new_idx);
                    paths.push(path.clone());
                    parent_idx.push(prev);
                    new_idx
                };
                prev = idx as i32;
            }
        }

        let root_idx = paths.len();
        let mut queries: Vec<Vec<(usize, i32)>> = vec![Vec::new(); root_idx + 1];
        let mut out = vec![0.0f32; pieces.len()];
        let mut valid_count = 0usize;
        for (ci, p) in pieces.iter().enumerate() {
            if omitted[ci] {
                out[ci] = f32::NEG_INFINITY;
                continue;
            }
            valid_count += 1;
            let mut node_idx = root_idx;
            let mut path = Vec::with_capacity(p.len());
            for (j, &tok) in p.iter().enumerate() {
                queries[node_idx].push((ci, tok));
                if j + 1 < p.len() {
                    path.push(tok);
                    let Some(&next_idx) = at.get(&path) else {
                        out[ci] = f32::NEG_INFINITY;
                        break;
                    };
                    node_idx = next_idx;
                }
            }
        }

        let mut need_logits = vec![false; root_idx + 1];
        for (u, qs) in queries.iter().enumerate() {
            if qs.is_empty() {
                continue;
            }
            if valid_count >= 2 && qs.len() == valid_count {
                let tok0 = qs[0].1;
                if tok0 != self.tok_e && qs[1..].iter().all(|&(_, tok)| tok == tok0) {
                    continue;
                }
            }
            need_logits[u] = true;
        }

        let mut keep = 0usize;
        while keep < self.cached.len() && keep < prefix.len() && self.cached[keep] == prefix[keep] {
            keep += 1;
        }
        keep = keep.min(prefix.len() - 1);
        let aside =
            !paths.is_empty() && keep + 1 == prefix.len() && self.cached.len() > prefix.len();
        self.clear_branches();
        if !aside {
            for &c in &self.cached_cells[keep..] {
                self.session.free_cell(c);
            }
            self.cached.truncate(keep);
            self.cached_cells.truncate(keep);
        }

        let mut batch = Vec::with_capacity((prefix.len() - keep) + paths.len());
        let mut logit_node_order = Vec::new();
        let mut root_cell = if keep > 0 {
            self.cached_cells[keep - 1]
        } else {
            -1
        };
        for i in keep..prefix.len() {
            let c = self.session.alloc_cell(prefix[i], root_cell);
            if c < 0 {
                self.reset_state();
                return Err("sblm-ja-lm: arena full in score_fast()".to_string());
            }
            if aside {
                self.branch_cells.push(c);
            } else {
                self.cached.push(prefix[i]);
                self.cached_cells.push(c);
            }
            let need = (i + 1 == prefix.len()) && need_logits[root_idx];
            batch.push(BatchItem {
                cell: c,
                need_logits: need,
            });
            if need {
                logit_node_order.push(root_idx);
            }
            root_cell = c;
        }

        let mut tree_cells = vec![-1i32; paths.len()];
        for i in 0..paths.len() {
            let parent = if parent_idx[i] < 0 {
                root_cell
            } else {
                tree_cells[parent_idx[i] as usize]
            };
            let c = self.session.alloc_cell(*paths[i].last().unwrap(), parent);
            if c < 0 {
                self.reset_state();
                return Err("sblm-ja-lm: arena full in score_fast() tree".to_string());
            }
            self.branch_cells.push(c);
            tree_cells[i] = c;
            batch.push(BatchItem {
                cell: c,
                need_logits: need_logits[i],
            });
            if need_logits[i] {
                logit_node_order.push(i);
            }
        }
        self.profile.us[ProfileStep::BranchCache as usize] += t_cache.elapsed().as_secs_f64() * 1e6;

        let t_dec = Instant::now();
        let mut logits = Vec::new();
        self.profile.decodes += 1;
        self.profile.tokens += batch.len() as i32;
        let n_logits = self.eval_batch_cancel(&batch, &mut logits);
        if n_logits == EVAL_CANCELLED {
            self.clear_branches();
            if !aside {
                self.rollback_cached(keep);
            }
            return Ok(vec![f32::NEG_INFINITY; texts.len()]);
        }
        if n_logits != logit_node_order.len() as i32 {
            self.reset_state();
            return Err("sblm-ja-lm: eval_batch failed in score_fast()".to_string());
        }
        self.profile.us[ProfileStep::BranchDecode as usize] += t_dec.elapsed().as_secs_f64() * 1e6;

        let t_norm = Instant::now();
        let v = self.vocab_size;
        for (li, &u) in logit_node_order.iter().enumerate() {
            let l = &logits[li * v..(li + 1) * v];
            let norm = self.log_norm(l);
            for &(ci, tok) in &queries[u] {
                out[ci] += l[tok as usize] - norm;
                if tok == self.tok_e {
                    out[ci] += self.log_end(l);
                }
            }
        }
        self.profile.us[ProfileStep::ScoreNorm as usize] += t_norm.elapsed().as_secs_f64() * 1e6;
        Ok(out)
    }

    pub fn plain(&mut self, context: &str, texts: &[String]) -> Result<Vec<f32>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        if self.is_stale() {
            return Ok(vec![f32::NEG_INFINITY; texts.len()]);
        }
        let t0 = Instant::now();
        let prefix = self.context_tokens(context);
        let pieces: Vec<Vec<i32>> = texts.iter().map(|t| self.tokenize(t)).collect();
        self.profile.us[ProfileStep::Prefix as usize] += t0.elapsed().as_secs_f64() * 1e6;

        let t_cache = Instant::now();
        let max_ctx = self.session.model().header().max_ctx as usize;
        let max_follower_len = max_ctx.saturating_sub(prefix.len());
        let mut at: BTreeMap<Vec<i32>, usize> = BTreeMap::new();
        let mut paths: Vec<Vec<i32>> = Vec::new();
        let mut parent_idx: Vec<i32> = Vec::new();
        let mut omitted = vec![false; pieces.len()];

        for (ci, p) in pieces.iter().enumerate() {
            if p.is_empty() {
                continue;
            }
            if p.len() > max_follower_len {
                omitted[ci] = true;
                continue;
            }
            let flen = p.len() - 1;
            if flen == 0 {
                continue;
            }
            let mut added = 0usize;
            for n in 1..=flen {
                if !at.contains_key(&p[..n]) {
                    added += 1;
                }
            }
            if paths.len() + added > TREE_MAX {
                omitted[ci] = true;
                continue;
            }
            let mut path = Vec::with_capacity(flen);
            let mut prev = -1i32;
            for &tok in &p[..flen] {
                path.push(tok);
                let idx = if let Some(&existing) = at.get(&path) {
                    existing
                } else {
                    let new_idx = paths.len();
                    at.insert(path.clone(), new_idx);
                    paths.push(path.clone());
                    parent_idx.push(prev);
                    new_idx
                };
                prev = idx as i32;
            }
        }

        let root_idx = paths.len();
        let mut queries: Vec<Vec<(usize, i32)>> = vec![Vec::new(); root_idx + 1];
        let mut out = vec![0.0f32; pieces.len()];
        for (ci, p) in pieces.iter().enumerate() {
            if omitted[ci] {
                out[ci] = f32::NEG_INFINITY;
                continue;
            }
            let mut node_idx = root_idx;
            let mut path = Vec::with_capacity(p.len());
            for (j, &tok) in p.iter().enumerate() {
                queries[node_idx].push((ci, tok));
                if j + 1 < p.len() {
                    path.push(tok);
                    let Some(&next_idx) = at.get(&path) else {
                        out[ci] = f32::NEG_INFINITY;
                        break;
                    };
                    node_idx = next_idx;
                }
            }
        }

        let mut keep = 0usize;
        while keep < self.cached.len() && keep < prefix.len() && self.cached[keep] == prefix[keep] {
            keep += 1;
        }
        keep = keep.min(prefix.len() - 1);
        let aside = keep + 1 == prefix.len() && self.cached.len() > prefix.len();

        self.clear_branches();
        if !aside {
            for &c in &self.cached_cells[keep..] {
                self.session.free_cell(c);
            }
            self.cached.truncate(keep);
            self.cached_cells.truncate(keep);
        }

        let mut batch = Vec::with_capacity((prefix.len() - keep) + paths.len());
        let mut logit_node_order = Vec::with_capacity(1 + paths.len());

        let mut root_cell = if keep > 0 {
            self.cached_cells[keep - 1]
        } else {
            -1
        };
        for i in keep..prefix.len() {
            let c = self.session.alloc_cell(prefix[i], root_cell);
            if c < 0 {
                self.reset_state();
                return Err("sblm-ja-lm: arena full in plain() prefix".to_string());
            }
            if aside {
                self.branch_cells.push(c);
            } else {
                self.cached.push(prefix[i]);
                self.cached_cells.push(c);
            }
            let need = (i + 1 == prefix.len()) && !queries[root_idx].is_empty();
            batch.push(BatchItem {
                cell: c,
                need_logits: need,
            });
            if need {
                logit_node_order.push(root_idx);
            }
            root_cell = c;
        }

        let mut tree_cells = vec![-1i32; paths.len()];
        for i in 0..paths.len() {
            let parent = if parent_idx[i] < 0 {
                root_cell
            } else {
                tree_cells[parent_idx[i] as usize]
            };
            let c = self.session.alloc_cell(*paths[i].last().unwrap(), parent);
            if c < 0 {
                self.reset_state();
                return Err("sblm-ja-lm: arena full in plain() tree".to_string());
            }
            self.branch_cells.push(c);
            tree_cells[i] = c;
            let need = !queries[i].is_empty();
            batch.push(BatchItem {
                cell: c,
                need_logits: need,
            });
            if need {
                logit_node_order.push(i);
            }
        }
        self.profile.us[ProfileStep::BranchCache as usize] += t_cache.elapsed().as_secs_f64() * 1e6;

        let t_dec = Instant::now();
        let mut logits = Vec::new();
        self.profile.decodes += 1;
        self.profile.tokens += batch.len() as i32;
        let n_logits = self.eval_batch_cancel(&batch, &mut logits);
        if n_logits == EVAL_CANCELLED {
            self.clear_branches();
            if !aside {
                self.rollback_cached(keep);
            }
            return Ok(vec![f32::NEG_INFINITY; texts.len()]);
        }
        if n_logits != logit_node_order.len() as i32 {
            self.reset_state();
            return Err("sblm-ja-lm: eval_batch failed in plain()".to_string());
        }
        self.profile.us[ProfileStep::BranchDecode as usize] += t_dec.elapsed().as_secs_f64() * 1e6;

        let t_norm = Instant::now();
        let v = self.vocab_size;
        for (li, &u) in logit_node_order.iter().enumerate() {
            let l = &logits[li * v..(li + 1) * v];
            let norm = self.log_norm(l);
            for &(ci, tok) in &queries[u] {
                if !out[ci].is_finite() {
                    continue;
                }
                out[ci] += l[tok as usize] - norm;
                if tok == self.tok_e {
                    out[ci] += self.log_end(l);
                }
            }
        }
        self.profile.us[ProfileStep::ScoreNorm as usize] += t_norm.elapsed().as_secs_f64() * 1e6;
        self.clear_branches();
        Ok(out)
    }

    pub fn generate(
        &mut self,
        context: &str,
        typed: &str,
        width: usize,
        max_chars: usize,
    ) -> Result<Vec<Text>, String> {
        if width == 0 || max_chars == 0 {
            return Ok(Vec::new());
        }
        if self.is_stale() {
            self.guesses.clear();
            return Ok(Vec::new());
        }
        let t0 = Instant::now();
        let prefix = self.example_prefix(context, typed);
        self.profile.us[ProfileStep::Prefix as usize] += t0.elapsed().as_secs_f64() * 1e6;

        if prefix != self.example && !self.decode_example(&prefix, &[])? {
            self.guesses.clear();
            return Ok(Vec::new());
        }

        #[derive(Clone)]
        enum LogitRef {
            Node(Vec<i32>),
            Step(usize, usize),
        }
        struct Beam {
            tokens: Vec<i32>,
            log_prob: f32,
            cell: i32,
            logit_ref: LogitRef,
            norm: f32,
        }
        struct Done {
            tokens: Vec<i32>,
            log_prob: f32,
        }
        struct OptionItem {
            beam: usize,
            token: i32,
            log_prob: f32,
        }

        let root_node = self.nodes.get(&Vec::new()).expect("root node");
        let mut beams = vec![Beam {
            tokens: Vec::new(),
            log_prob: 0.0,
            cell: root_node.cell,
            logit_ref: LogitRef::Node(Vec::new()),
            norm: root_node.norm,
        }];
        let mut done: Vec<Done> = Vec::new();
        let mut step_logits: Vec<Vec<f32>> = Vec::new();
        let mut temp_cells: Vec<i32> = Vec::new();

        let max_ctx = self.session.model().header().max_ctx as usize;
        let eff_max_chars = max_chars.min(max_ctx.saturating_sub(prefix.len()));
        let v = self.vocab_size;

        for step in 0..=eff_max_chars {
            if beams.is_empty() {
                break;
            }
            if self.is_stale() {
                self.session.free_cells(&temp_cells);
                self.guesses.clear();
                return Ok(Vec::new());
            }

            let t_norm = Instant::now();
            let mut options: Vec<OptionItem> = Vec::new();
            for (i, beam) in beams.iter().enumerate() {
                let l: &[f32] = match &beam.logit_ref {
                    LogitRef::Node(k) => {
                        self.node_logits_slice(self.nodes.get(k).unwrap().logit_slot)
                    }
                    LogitRef::Step(si, slot) => &step_logits[*si][slot * v..(slot + 1) * v],
                };
                let norm = if beam.norm.is_nan() {
                    self.log_norm(l)
                } else {
                    beam.norm
                };
                if !beam.tokens.is_empty() {
                    done.push(Done {
                        tokens: beam.tokens.clone(),
                        log_prob: beam.log_prob + l[self.tok_e as usize] - norm + self.log_end(l),
                    });
                }
                if step == eff_max_chars {
                    continue;
                }
                let k = width.min(self.ja_tokens.len());
                let mut stack_top = [0i32; 32];
                let mut heap_top = Vec::new();
                let top_buf: &mut [i32] = if k > 32 {
                    heap_top.resize(k, 0);
                    &mut heap_top
                } else {
                    &mut stack_top[..k]
                };
                let got = select_top_k(&self.ja_tokens, l, k, top_buf);
                for &tok in &top_buf[..got] {
                    options.push(OptionItem {
                        beam: i,
                        token: tok,
                        log_prob: beam.log_prob + l[tok as usize] - norm,
                    });
                }
            }
            options.sort_by(|a, b| desc_f32(a.log_prob, b.log_prob));
            if options.len() > width {
                options.truncate(width);
            }
            done.sort_by(|a, b| desc_f32(a.log_prob, b.log_prob));
            self.profile.us[ProfileStep::BeamNorm as usize] += t_norm.elapsed().as_secs_f64() * 1e6;

            if options.is_empty()
                || (done.len() >= width && done[width - 1].log_prob > options[0].log_prob)
            {
                break;
            }

            let t_cache = Instant::now();
            let mut next = Vec::with_capacity(options.len());
            let mut decoded = Vec::new();
            let mut batch = Vec::new();
            for opt in &options {
                let parent = &beams[opt.beam];
                let mut tokens = parent.tokens.clone();
                tokens.push(opt.token);
                if let Some(n) = self.nodes.get(&tokens) {
                    next.push(Beam {
                        logit_ref: LogitRef::Node(tokens.clone()),
                        tokens,
                        log_prob: opt.log_prob,
                        cell: n.cell,
                        norm: n.norm,
                    });
                    continue;
                }
                let c = self.session.alloc_cell(opt.token, parent.cell);
                if c < 0 {
                    self.session.free_cells(&temp_cells);
                    return Err("sblm-ja-lm: arena full in generate()".to_string());
                }
                temp_cells.push(c);
                let idx = next.len();
                next.push(Beam {
                    tokens,
                    log_prob: opt.log_prob,
                    cell: c,
                    logit_ref: LogitRef::Step(0, 0),
                    norm: f32::NAN,
                });
                decoded.push(idx);
                batch.push(BatchItem {
                    cell: c,
                    need_logits: true,
                });
            }
            self.profile.us[ProfileStep::BeamCache as usize] +=
                t_cache.elapsed().as_secs_f64() * 1e6;

            if !batch.is_empty() {
                let t_dec = Instant::now();
                self.profile.decodes += 1;
                self.profile.tokens += batch.len() as i32;
                let mut logits = Vec::new();
                let n_logits = self.eval_batch_cancel(&batch, &mut logits);
                if n_logits == EVAL_CANCELLED {
                    self.session.free_cells(&temp_cells);
                    self.guesses.clear();
                    return Ok(Vec::new());
                }
                if n_logits != batch.len() as i32 {
                    self.session.free_cells(&temp_cells);
                    return Err("sblm-ja-lm: eval_batch failed in generate()".to_string());
                }
                let step_idx = step_logits.len();
                step_logits.push(logits);
                for (slot, &beam_idx) in decoded.iter().enumerate() {
                    next[beam_idx].logit_ref = LogitRef::Step(step_idx, slot);
                }
                self.profile.us[ProfileStep::BeamDecode as usize] +=
                    t_dec.elapsed().as_secs_f64() * 1e6;
            }
            beams = next;
        }

        self.session.free_cells(&temp_cells);
        if done.len() > width {
            done.truncate(width);
        }
        let tok = self.session.model().tokenizer();
        let mut out = Vec::with_capacity(done.len());
        self.guesses.clear();
        for d in done {
            let mut text = String::new();
            for &t in &d.tokens {
                text.push_str(tok.piece_text(t as usize));
            }
            out.push(Text {
                text,
                log_prob: d.log_prob,
            });
            self.guesses.push(d.tokens);
        }
        Ok(out)
    }

    pub fn next_words(&mut self, context: &str, n: usize) -> Result<Vec<Text>, String> {
        if n == 0 {
            return Ok(Vec::new());
        }
        if self.is_stale() {
            return Ok(Vec::new());
        }
        struct PrefixItem {
            tokens: Vec<i32>,
            log_prob: f32,
            cell: i32,
        }
        struct OptionItem {
            prefix: usize,
            token: i32,
            log_prob: f32,
        }

        let ctx = self.context_tokens(context);
        let empty = ctx.len() == 1;
        if empty && self.empty_words.0 == n {
            return Ok(self.empty_words.1.clone());
        }

        let Some(mut cur_logits) = self.advance(&ctx)? else {
            return Ok(Vec::new());
        };
        let root_cell = *self.cached_cells.last().unwrap();
        let mut live = vec![PrefixItem {
            tokens: Vec::new(),
            log_prob: 0.0,
            cell: root_cell,
        }];
        let mut words: Vec<Text> = Vec::new();
        let mut temp_cells: Vec<i32> = Vec::new();
        let v = self.vocab_size;

        for _len in 1..=NEXT_MAX {
            if self.is_stale() {
                self.session.free_cells(&temp_cells);
                return Ok(Vec::new());
            }
            let mut options = Vec::new();
            for (i, item) in live.iter().enumerate() {
                let l = &cur_logits[i * v..(i + 1) * v];
                let go_on = if item.tokens.is_empty() {
                    0.0
                } else {
                    log_sigmoid(-l[self.tok_b as usize])
                };
                if !item.tokens.is_empty() {
                    let tok = self.session.model().tokenizer();
                    let mut text = String::new();
                    for &t in &item.tokens {
                        text.push_str(tok.piece_text(t as usize));
                    }
                    words.push(Text {
                        text,
                        log_prob: item.log_prob + self.log_end(l),
                    });
                }
                let norm = self.log_norm(l);
                let k = (if item.tokens.is_empty() {
                    NEXT_FIRST
                } else {
                    2
                })
                .min(self.ja_tokens.len());
                let mut top_buf = [0i32; NEXT_FIRST];
                let got = select_top_k(&self.ja_tokens, l, k, &mut top_buf[..k]);
                for &tok in &top_buf[..got] {
                    options.push(OptionItem {
                        prefix: i,
                        token: tok,
                        log_prob: item.log_prob + go_on + l[tok as usize] - norm,
                    });
                }
            }
            options.sort_by(|a, b| desc_f32(a.log_prob, b.log_prob));
            if options.len() > NEXT_BEAM {
                options.truncate(NEXT_BEAM);
            }
            words.sort_by(|a, b| desc_f32(a.log_prob, b.log_prob));
            if options.is_empty()
                || (words.len() >= n && words[n - 1].log_prob > options[0].log_prob)
            {
                break;
            }

            let mut next = Vec::with_capacity(options.len());
            let mut batch = Vec::with_capacity(options.len());
            for opt in &options {
                let parent = &live[opt.prefix];
                let c = self.session.alloc_cell(opt.token, parent.cell);
                if c < 0 {
                    self.session.free_cells(&temp_cells);
                    return Err("sblm-ja-lm: arena full in next_words()".to_string());
                }
                temp_cells.push(c);
                let mut tokens = parent.tokens.clone();
                tokens.push(opt.token);
                next.push(PrefixItem {
                    tokens,
                    log_prob: opt.log_prob,
                    cell: c,
                });
                batch.push(BatchItem {
                    cell: c,
                    need_logits: true,
                });
            }
            self.profile.decodes += 1;
            self.profile.tokens += batch.len() as i32;
            let n_logits = self.eval_batch_cancel(&batch, &mut cur_logits);
            if n_logits == EVAL_CANCELLED {
                self.session.free_cells(&temp_cells);
                return Ok(Vec::new());
            }
            if n_logits != batch.len() as i32 {
                self.session.free_cells(&temp_cells);
                return Err("sblm-ja-lm: eval_batch failed in next_words()".to_string());
            }
            live = next;
        }

        let tok = self.session.model().tokenizer();
        for (i, item) in live.iter().enumerate() {
            if item.tokens.len() == NEXT_MAX {
                let mut text = String::new();
                for &t in &item.tokens {
                    text.push_str(tok.piece_text(t as usize));
                }
                let l = &cur_logits[i * v..(i + 1) * v];
                words.push(Text {
                    text,
                    log_prob: item.log_prob + self.log_end(l),
                });
            }
        }
        self.session.free_cells(&temp_cells);
        words.sort_by(|a, b| desc_f32(a.log_prob, b.log_prob));
        if words.len() > n {
            words.truncate(n);
        }
        if empty {
            self.empty_words = (n, words.clone());
        }
        Ok(words)
    }

    pub fn next_words_fast(
        &mut self,
        context: &str,
        candidates: &[String],
        n: usize,
    ) -> Result<Vec<Text>, String> {
        if n == 0 {
            return Ok(Vec::new());
        }
        if self.is_stale() {
            return Ok(Vec::new());
        }
        let ctx = self.context_tokens(context);
        let Some(logits) = self.advance(&ctx)? else {
            return Ok(Vec::new());
        };

        let mut out: Vec<Text> = Vec::with_capacity(candidates.len() + n);
        for (i, cand) in candidates.iter().enumerate() {
            let toks = self.tokenize(cand);
            if toks.is_empty() {
                continue;
            }
            let lp = logits[toks[0] as usize] - 0.15 * (i as f32).ln_1p();
            if lp.is_finite() {
                out.push(Text {
                    text: cand.clone(),
                    log_prob: lp,
                });
            }
        }

        let k = n.min(self.standalone_ja.len());
        let mut top: Vec<i32> = Vec::with_capacity(k);
        for &t in &self.standalone_ja {
            let v = logits[t as usize];
            if top.len() < k {
                top.push(t);
                let mut j = top.len() - 1;
                while j > 0 && logits[top[j] as usize] > logits[top[j - 1] as usize] {
                    top.swap(j, j - 1);
                    j -= 1;
                }
            } else if k > 0 && v > logits[*top.last().unwrap() as usize] {
                *top.last_mut().unwrap() = t;
                let mut j = k - 1;
                while j > 0 && logits[top[j] as usize] > logits[top[j - 1] as usize] {
                    top.swap(j, j - 1);
                    j -= 1;
                }
            }
        }

        let tok = self.session.model().tokenizer();
        for t in top {
            let txt = tok.piece_text(t as usize);
            let lp = logits[t as usize] - 0.35;
            if lp.is_finite() && !out.iter().any(|w| w.text == txt) {
                out.push(Text {
                    text: txt.to_string(),
                    log_prob: lp,
                });
            }
        }

        out.sort_by(|a, b| desc_f32(a.log_prob, b.log_prob));
        if out.len() > n {
            out.truncate(n);
        }
        Ok(out)
    }
}
