// SebType core: SebType's Japanese language model (`sebtype_lm::JaLm`) around 日本語's
// `JapaneseEngine` (#565). Mirrors `core/src/japanese_model.cpp`: async worker, hold,
// learned-word precedence, bunsetsu diff-span rescoring, and stale-tap protection.
// Zero external dependencies. Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::io::Write;
use std::mem;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrd};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sebtype_core::{
    modifier, pager, trace::TraceSection, Candidate, Edit, Engine, Field, Key, Keys, Lang, Page,
    Preedit, RecentContext, Settings, LIST_WAIT,
};
use sebtype_lm::{JaLm, Text};

use crate::dict::{
    has_kana_text, hiragana_to_katakana, is_hiragana, is_katakana, is_katakana_text,
    utf8_char_count,
};
use crate::engine::{JapaneseEngine, ModelBridge, RankedConversion};
use crate::lattice::BunsetsuSegment;

// Default ranking parameters (tuned strictly on dev/ sets).
const DEFAULT_SCORED_PC: i32 = 4;
const DEFAULT_SCORED_PC_WIDE: i32 = 6;
const DEFAULT_SCORED_TOUCH: i32 = 4;
const DEFAULT_BEAM_PC: i32 = 0;
const DEFAULT_BEAM_TOUCH: i32 = 2;
const DEFAULT_RANK_WEIGHT: f32 = 0.35;
const DEFAULT_ALONE_RANK_WEIGHT: f32 = 0.9;
const DEFAULT_COST_SCALE: f32 = 1100.0;
const DEFAULT_ALONE_COST_SCALE: f32 = 600.0;
const DEFAULT_SCORE_COST_WINDOW_PC: i32 = 750;
const DEFAULT_SCORE_COST_WINDOW_TOUCH: i32 = 750;
const DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_PC: i32 = 2000;
const DEFAULT_CTX_SCORE_COST_WINDOW_LONG_PC: i32 = 1200;
const DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_TOUCH: i32 = 1600;
const DEFAULT_CTX_SCORE_COST_WINDOW_LONG_TOUCH: i32 = 1200;
const DEFAULT_OWN_PENALTY: f32 = 1.8;
const DEFAULT_ALONE_OWN_PENALTY: f32 = 3.2;
const DEFAULT_PLAIN_WEIGHT: f32 = 0.0;
const DEFAULT_OWN_PLAIN_WEIGHT: f32 = 0.0;
const DEFAULT_PLAIN_COUNT: i32 = 0;
const NEXT_WORDS: usize = 5;
const CONTEXT_BYTES: usize = 1200;
const LM_CONTEXT_CHARS: usize = 320;
const LM_CONTEXT_KEEP_CHARS: usize = 192;
const LM_CONTEXT_MAX_CHARS: usize = 320;
const SESSION_BOOST: f32 = 2.0;
const MAX_SCORE_KANA: usize = 60;
const RE_LOOKUP_CANDIDATES: i32 = 40;

mod ks {
    pub const SPACE: u32 = 0x0020;
    pub const BACK_SPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
    pub const KP_SPACE: u32 = 0xff80;
    pub const KP_TAB: u32 = 0xff89;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_HOME: u32 = 0xff95;
    pub const KP_LEFT: u32 = 0xff96;
    pub const KP_UP: u32 = 0xff97;
    pub const KP_RIGHT: u32 = 0xff98;
    pub const KP_DOWN: u32 = 0xff99;
    pub const KP_PAGE_UP: u32 = 0xff9a;
    pub const KP_PAGE_DOWN: u32 = 0xff9b;
    pub const KP_END: u32 = 0xff9c;
    pub const HENKAN: u32 = 0xff23;
    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;
    pub const KP_0: u32 = 0xffb0;
    pub const KP_9: u32 = 0xffb9;
}

pub type ReadyCallback = Arc<dyn Fn() + Send + Sync>;
pub type DumpActiveFn = Arc<dyn Fn() -> bool + Send + Sync>;
pub type OnDumpFn = Arc<dyn Fn(&JapaneseRankDump) + Send + Sync>;

#[derive(Clone, Debug, Default)]
pub struct JapaneseRankBaseCandidate {
    pub index: i32,
    pub text: String,
    pub lattice_cost: i32,
    pub learned: bool,
    pub my_word: bool,
    pub scored: bool,
    pub cond: f32,
    pub plain: f32,
}

#[derive(Clone, Debug, Default)]
pub struct JapaneseRankGenCandidate {
    pub index: i32,
    pub text: String,
    pub cond: f32,
    pub plain: f32,
    pub accepted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct JapaneseRankDump {
    pub ranked: bool,
    pub touch: bool,
    pub conversion: bool,
    pub alone: bool,
    pub kana_len: i32,
    pub reading: String,
    pub context: String,
    pub base: Vec<JapaneseRankBaseCandidate>,
    pub generated: Vec<JapaneseRankGenCandidate>,
}

#[derive(Clone)]
pub struct JapaneseModelPaths {
    pub model: String,
    pub threads: i32,
    pub rank_delay: Duration,
    pub synchronous: bool,
    pub require_model: bool,
    pub next_words: bool,
    pub field_text: bool,
    pub polling: bool,
    pub beam: i32,
    pub score_count: i32,
    pub rank_weight: f32,
    pub alone_rank_weight: f32,
    pub own_penalty: f32,
    pub alone_own_penalty: f32,
    pub plain_weight: f32,
    pub own_plain_weight: f32,
    pub plain_count: i32,
    pub confidence_margin: i32,
    pub dump_active: Option<DumpActiveFn>,
    pub on_dump: Option<OnDumpFn>,
    pub model_offset: i64,
    pub model_length: i64,
}

impl Default for JapaneseModelPaths {
    fn default() -> Self {
        Self {
            model: String::new(),
            threads: 1,
            rank_delay: Duration::ZERO,
            synchronous: false,
            require_model: false,
            next_words: true,
            field_text: true,
            polling: true,
            beam: 0,
            score_count: 0,
            rank_weight: -1.0,
            alone_rank_weight: -1.0,
            own_penalty: -1.0,
            alone_own_penalty: -1.0,
            plain_weight: -1.0,
            own_plain_weight: -1.0,
            plain_count: -1,
            confidence_margin: -1,
            dump_active: None,
            on_dump: None,
            model_offset: 0,
            model_length: 0,
        }
    }
}

/// Base engine passed into `with_japanese_model`: supports native `JapaneseEngine` (with full
/// `ModelBridge`), custom `ModelBridge` implementations, and generic mock `Engine`s.
pub enum JapaneseModelBase {
    Native(Box<JapaneseEngine>),
    Bridge(Box<dyn ModelBridge>),
    Engine(Box<dyn Engine>),
}

impl From<JapaneseEngine> for JapaneseModelBase {
    fn from(e: JapaneseEngine) -> Self {
        Self::Native(Box::new(e))
    }
}

impl From<Box<JapaneseEngine>> for JapaneseModelBase {
    fn from(e: Box<JapaneseEngine>) -> Self {
        Self::Native(e)
    }
}

impl From<Box<dyn ModelBridge>> for JapaneseModelBase {
    fn from(e: Box<dyn ModelBridge>) -> Self {
        Self::Bridge(e)
    }
}

impl From<Box<dyn Engine>> for JapaneseModelBase {
    fn from(e: Box<dyn Engine>) -> Self {
        Self::Engine(e)
    }
}

impl JapaneseModelBase {
    #[inline]
    fn as_engine(&self) -> &dyn Engine {
        match self {
            Self::Native(e) => e.as_ref(),
            Self::Bridge(e) => e.as_ref(),
            Self::Engine(e) => e.as_ref(),
        }
    }

    #[inline]
    fn as_engine_mut(&mut self) -> &mut dyn Engine {
        match self {
            Self::Native(e) => e.as_mut(),
            Self::Bridge(e) => e.as_mut(),
            Self::Engine(e) => e.as_mut(),
        }
    }

    #[inline]
    fn as_bridge(&self) -> Option<&dyn ModelBridge> {
        match self {
            Self::Native(e) => Some(e.as_ref()),
            Self::Bridge(e) => Some(e.as_ref()),
            Self::Engine(_) => None,
        }
    }

    #[inline]
    fn as_bridge_mut(&mut self) -> Option<&mut dyn ModelBridge> {
        match self {
            Self::Native(e) => Some(e.as_mut()),
            Self::Bridge(e) => Some(e.as_mut()),
            Self::Engine(_) => None,
        }
    }

    #[inline]
    fn has_bridge(&self) -> bool {
        !matches!(self, Self::Engine(_))
    }
}

// --- Character & Scoring Helpers ---

#[inline]
fn is_japanese_char(c: u32) -> bool {
    (0x3400..=0x4dbf).contains(&c)
        || (0x4e00..=0x9fff).contains(&c)
        || (0x3041..=0x3096).contains(&c)
        || (0x30a1..=0x30f6).contains(&c)
        || c == 0x30fc
        || c == 0x3005
}

fn has_japanese_text(s: &str) -> bool {
    s.chars().any(|c| is_japanese_char(c as u32))
}

fn all_japanese_text(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| is_japanese_char(c as u32))
}

fn kana_count(s: &str) -> usize {
    s.chars()
        .filter(|&c| {
            let cp = c as u32;
            is_hiragana(cp) || is_katakana(cp) || cp == 0x30fc
        })
        .count()
}

fn tail_utf8_chars(s: &str, max_chars: usize) -> String {
    let bytes = s.as_bytes();
    let mut i = bytes.len();
    let mut count = 0usize;
    while i > 0 && count < max_chars {
        i -= 1;
        if (bytes[i] & 0xc0) != 0x80 {
            count += 1;
        }
    }
    s[i..].to_owned()
}

fn has_kanji_text(s: &str) -> bool {
    s.chars().any(|c| {
        let cp = c as u32;
        (0x4e00..=0x9fff).contains(&cp) || (0x3400..=0x4dbf).contains(&cp)
    })
}

fn has_ascii_alpha(s: &str) -> bool {
    s.bytes().any(|b| b.is_ascii_alphabetic())
}

fn is_modifier_key(sym: u32) -> bool {
    (0xffe1..=0xffee).contains(&sym)
}

fn generated_length_plausible(cand: &str, reading_chars: usize, allow_prefix_completion: bool) -> bool {
    let c_len = utf8_char_count(cand);
    if c_len == 0 || reading_chars == 0 {
        return false;
    }
    if allow_prefix_completion {
        if reading_chars >= 6 && c_len * 4 < reading_chars {
            return false;
        }
        return c_len <= reading_chars + 10;
    }
    if reading_chars >= 8 && c_len * 3 + 2 < reading_chars {
        return false;
    }
    c_len <= reading_chars + 3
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

#[derive(Clone)]
struct Item {
    candidate: Candidate,
    base_idx: i32,
    reading: String,
    learnable: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Prime,
    Conversion,
    List,
    NextWords,
}

struct Job {
    kind: JobKind,
    rev: u64,
    context: String,
    typed: String,
    reading: String,
    kana_len: usize,
    touch: bool,
    pending_non_n: bool,
    katakana_mode: bool,
    dump: bool,
    conversions: Vec<RankedConversion>,
    base_texts: Vec<String>,
    base_indices: Vec<i32>,
    base_costs: Vec<i32>,
    base_learned: Vec<bool>,
    base_my_word: Vec<bool>,
    session_weights: HashMap<String, f32>,
    session_inject: Vec<(String, f32)>,
}

#[derive(Clone)]
struct ConversionOutcome {
    win_index: i32,
    segments: Vec<BunsetsuSegment>,
    generated_surface: String,
    first_seg_boost: Vec<String>,
}

impl Default for ConversionOutcome {
    fn default() -> Self {
        Self {
            win_index: -1,
            segments: Vec::new(),
            generated_surface: String::new(),
            first_seg_boost: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct WorkerResult {
    kind: JobKind,
    items: Vec<Item>,
    conversion: Option<ConversionOutcome>,
}

impl Default for WorkerResult {
    fn default() -> Self {
        Self {
            kind: JobKind::List,
            items: Vec::new(),
            conversion: None,
        }
    }
}

struct SharedState {
    stop: bool,
    loading: bool,
    model: bool,
    trim_wanted: bool,
    wanted: Option<Job>,
    result: WorkerResult,
    result_rev: u64,
    asked_rev: u64,
    asked_kind: JobKind,
    wait_from: Option<Instant>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            stop: false,
            loading: true,
            model: false,
            trim_wanted: false,
            wanted: None,
            result: WorkerResult::default(),
            result_rev: u64::MAX,
            asked_rev: u64::MAX,
            asked_kind: JobKind::List,
            wait_from: None,
        }
    }
}

struct WorkerShared {
    mutex: Mutex<SharedState>,
    wake: Condvar,
    done: Condvar,
    results: AtomicU64,
    rev_now: AtomicU64,
    working: AtomicU64,
}

impl WorkerShared {
    fn new() -> Self {
        Self {
            mutex: Mutex::new(SharedState::default()),
            wake: Condvar::new(),
            done: Condvar::new(),
            results: AtomicU64::new(0),
            rev_now: AtomicU64::new(0),
            working: AtomicU64::new(u64::MAX),
        }
    }

    fn coming(st: &SharedState, rev: u64) -> bool {
        st.asked_rev == rev && st.result_rev != rev && (st.model || st.loading)
    }

    fn holding(st: &SharedState, rev: u64) -> bool {
        if !Self::coming(st, rev) {
            return false;
        }
        st.wait_from
            .is_some_and(|t| Instant::now().saturating_duration_since(t) < LIST_WAIT)
    }
}

fn rank_weight(paths: &JapaneseModelPaths, alone: bool) -> f32 {
    if alone {
        if paths.alone_rank_weight >= 0.0 {
            paths.alone_rank_weight
        } else {
            DEFAULT_ALONE_RANK_WEIGHT
        }
    } else if paths.rank_weight >= 0.0 {
        paths.rank_weight
    } else {
        DEFAULT_RANK_WEIGHT
    }
}

fn own_penalty(paths: &JapaneseModelPaths, alone: bool) -> f32 {
    if alone {
        if paths.alone_own_penalty >= 0.0 {
            paths.alone_own_penalty
        } else {
            DEFAULT_ALONE_OWN_PENALTY
        }
    } else if paths.own_penalty >= 0.0 {
        paths.own_penalty
    } else {
        DEFAULT_OWN_PENALTY
    }
}

fn plain_weight(paths: &JapaneseModelPaths, own: bool) -> f32 {
    if own {
        if paths.own_plain_weight >= 0.0 {
            paths.own_plain_weight
        } else {
            DEFAULT_OWN_PLAIN_WEIGHT
        }
    } else if paths.plain_weight >= 0.0 {
        paths.plain_weight
    } else {
        DEFAULT_PLAIN_WEIGHT
    }
}

fn plain_count(paths: &JapaneseModelPaths) -> i32 {
    if paths.plain_count >= 0 {
        paths.plain_count
    } else {
        DEFAULT_PLAIN_COUNT
    }
}

fn score_count(paths: &JapaneseModelPaths, touch: bool) -> i32 {
    if paths.score_count > 0 {
        return paths.score_count;
    }
    if !touch && !paths.next_words {
        return DEFAULT_SCORED_PC_WIDE;
    }
    if touch {
        DEFAULT_SCORED_TOUCH
    } else {
        DEFAULT_SCORED_PC
    }
}

fn beam_width(paths: &JapaneseModelPaths, touch: bool) -> i32 {
    if paths.beam < 0 {
        return 0;
    }
    if paths.beam > 0 {
        return paths.beam;
    }
    if touch {
        DEFAULT_BEAM_TOUCH
    } else {
        DEFAULT_BEAM_PC
    }
}

fn worker_loop(
    shared: Arc<WorkerShared>,
    paths: JapaneseModelPaths,
    ready: Option<ReadyCallback>,
) {
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn setpriority(which: i32, who: u32, prio: i32) -> i32;
        }
        unsafe {
            let _ = setpriority(0, 0, 5);
        }
    }

    let mut model: Option<JaLm> = {
        let _trace = TraceSection::new(c"SebType ja load");
        if !paths.model.is_empty() {
            let threads = paths.threads.max(1) as usize;
            match JaLm::open(
                &paths.model,
                threads,
                paths.polling,
                paths.model_offset,
                paths.model_length,
            ) {
                Ok(mut lm) => {
                    if paths.next_words {
                        lm.set_context_budget(128, 256);
                    } else {
                        lm.set_context_budget(192, 320);
                    }
                    Some(lm)
                }
                Err(e) => {
                    let _ = writeln!(std::io::stderr(), "sebtype: {e}");
                    None
                }
            }
        } else {
            None
        }
    };

    let mut guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    guard.loading = false;
    guard.model = model.is_some();
    shared.done.notify_all();
    let Some(ref mut lm) = model else {
        let held = guard.asked_rev == shared.rev_now.load(AtomicOrd::Relaxed);
        drop(guard);
        if held {
            if let Some(ref cb) = ready {
                cb();
            }
        }
        return;
    };

    {
        let s = Arc::clone(&shared);
        lm.set_stale_check(move || {
            s.rev_now.load(AtomicOrd::Relaxed) != s.working.load(AtomicOrd::Relaxed)
        });
    }

    loop {
        while !guard.stop && guard.wanted.is_none() && !guard.trim_wanted {
            guard = shared.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        if guard.stop {
            return;
        }
        if guard.wanted.is_none() && guard.trim_wanted {
            guard.trim_wanted = false;
            drop(guard);
            lm.trim();
            guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        guard.trim_wanted = false;
        let job = guard.wanted.take().unwrap();
        shared.working.store(job.rev, AtomicOrd::Relaxed);
        drop(guard);

        let mut res = WorkerResult {
            kind: job.kind,
            items: Vec::new(),
            conversion: None,
        };
        let mut dump = job.dump.then(JapaneseRankDump::default);

        let run_res: Result<(), String> = (|| match job.kind {
            JobKind::Prime => lm.prime(&job.context),
            JobKind::NextWords => {
                let _trace = TraceSection::new(c"SebType ja next");
                let words = if !job.base_texts.is_empty() {
                    lm.next_words_fast(&job.context, &job.base_texts, NEXT_WORDS)?
                } else {
                    lm.next_words(&job.context, NEXT_WORDS)?
                };
                for w in words {
                    res.items.push(Item {
                        candidate: Candidate::new(w.text),
                        base_idx: -1,
                        reading: String::new(),
                        learnable: false,
                    });
                }
                Ok(())
            }
            JobKind::Conversion => {
                let _trace = TraceSection::new(c"SebType ja convert");
                res.conversion = Some(rank_conversion(
                    lm,
                    &paths,
                    &shared.rev_now,
                    &job,
                    dump.as_mut(),
                )?);
                Ok(())
            }
            JobKind::List => {
                let _trace = TraceSection::new(c"SebType ja rank");
                res.items = rank_list(lm, &paths, &shared.rev_now, &job, dump.as_mut())?;
                Ok(())
            }
        })();

        if let Err(e) = run_res {
            let _ = writeln!(std::io::stderr(), "sebtype: {e}");
            res = WorkerResult {
                kind: job.kind,
                items: Vec::new(),
                conversion: None,
            };
            dump = None;
        }

        if let Some(ref d) = dump {
            if job.rev == shared.rev_now.load(AtomicOrd::Relaxed) {
                if let Some(ref on_dump) = paths.on_dump {
                    on_dump(d);
                }
            }
        }

        if !paths.rank_delay.is_zero() {
            thread::sleep(paths.rank_delay);
        }

        guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if job.rev != shared.rev_now.load(AtomicOrd::Relaxed) {
            continue;
        }
        guard.result = res;
        guard.result_rev = job.rev;
        if job.rev == guard.asked_rev {
            guard.wait_from = None;
        }
        shared.results.fetch_add(1, AtomicOrd::Relaxed);
        shared.done.notify_all();
        let notify_ready = job.kind != JobKind::Prime;
        drop(guard);
        if notify_ready {
            if let Some(ref cb) = ready {
                cb();
            }
        }
        guard = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
    }
}

fn diff_has_both_kanji(sa: &[BunsetsuSegment], sb: &[BunsetsuSegment]) -> bool {
    let mn = sa.len().min(sb.len());
    let mut ps = 0usize;
    while ps < mn && sa[ps].reading == sb[ps].reading && sa[ps].surface == sb[ps].surface {
        ps += 1;
    }
    let mut ss = 0usize;
    while ps + ss < mn
        && sa[sa.len() - 1 - ss].reading == sb[sb.len() - 1 - ss].reading
        && sa[sa.len() - 1 - ss].surface == sb[sb.len() - 1 - ss].surface
    {
        ss += 1;
    }
    let mut da = String::new();
    let mut db = String::new();
    for seg in &sa[ps..sa.len() - ss] {
        da.push_str(&seg.surface);
    }
    for seg in &sb[ps..sb.len() - ss] {
        db.push_str(&seg.surface);
    }
    let da_b = da.as_bytes();
    let db_b = db.as_bytes();
    let mut p = 0usize;
    while p < da_b.len() && p < db_b.len() && da_b[p] == db_b[p] {
        p += 1;
    }
    while p > 0 && (!da.is_char_boundary(p) || !db.is_char_boundary(p)) {
        p -= 1;
    }
    let mut s = 0usize;
    while s < da_b.len() - p
        && s < db_b.len() - p
        && da_b[da_b.len() - 1 - s] == db_b[db_b.len() - 1 - s]
    {
        s += 1;
    }
    while s > 0
        && (!da.is_char_boundary(da.len() - s) || !db.is_char_boundary(db.len() - s))
    {
        s -= 1;
    }
    let ta = &da[p..da.len() - s];
    let tb = &db[p..db.len() - s];
    has_kanji_text(ta) && has_kanji_text(tb)
}

fn rank_conversion(
    model: &mut JaLm,
    paths: &JapaneseModelPaths,
    rev_now: &AtomicU64,
    job: &Job,
    mut dump: Option<&mut JapaneseRankDump>,
) -> Result<ConversionOutcome, String> {
    let mut out = ConversionOutcome::default();
    if job.conversions.is_empty() {
        return Ok(out);
    }

    let alone = !has_japanese_text(&job.context);
    let r_w = rank_weight(paths, alone);
    let o_pen = own_penalty(paths, alone);
    let base_cost0 = job.conversions[0].total_cost;

    let mut score_ctx = job.context.clone();
    let mut score_typed = job.typed.clone();
    let mut active_idx: Vec<i32> = Vec::new();
    let mut score_cands: Vec<String> = Vec::new();
    let mut used_diff_span = false;

    if job.conversions.len() >= 2 && job.conversions[0].segments.len() >= 2 {
        let s0 = &job.conversions[0].segments;
        let mut rival_idx = 1usize;
        if job.conversions.len() >= 3 && !diff_has_both_kanji(s0, &job.conversions[1].segments) {
            for ri in 2..job.conversions.len() {
                if diff_has_both_kanji(s0, &job.conversions[ri].segments) {
                    rival_idx = ri;
                    break;
                }
            }
        }
        let s1 = &job.conversions[rival_idx].segments;
        let min01 = s0.len().min(s1.len());

        let mut pref_segs = 0usize;
        while pref_segs < min01
            && s0[pref_segs].reading == s1[pref_segs].reading
            && s0[pref_segs].surface == s1[pref_segs].surface
        {
            pref_segs += 1;
        }
        let mut suff_segs = 0usize;
        while pref_segs + suff_segs < min01
            && s0[s0.len() - 1 - suff_segs].reading == s1[s1.len() - 1 - suff_segs].reading
            && s0[s0.len() - 1 - suff_segs].surface == s1[s1.len() - 1 - suff_segs].surface
        {
            suff_segs += 1;
        }

        if pref_segs > 0 || suff_segs > 0 {
            let mut pref_surf = String::new();
            for p in 0..pref_segs {
                pref_surf.push_str(&s0[p].surface);
            }
            let mut diff_read = String::new();
            for seg in &s0[pref_segs..s0.len() - suff_segs] {
                diff_read.push_str(&seg.reading);
            }
            let mut include_suff = 0usize;
            if suff_segs > 0 && kana_count(&diff_read) <= 6 {
                let next_seg = &s0[s0.len() - suff_segs];
                if kana_count(&next_seg.reading) <= 4 {
                    diff_read.push_str(&next_seg.reading);
                    include_suff = 1;
                }
            }
            let diff_kana = kana_count(&diff_read);
            if !diff_read.is_empty() && diff_kana <= 9 {
                score_ctx = format!("{}{}", job.context, pref_surf);
                score_typed = diff_read;
                let max_cands = if diff_kana > 6 && job.kana_len >= 10 {
                    2
                } else if !alone && diff_kana <= 5 {
                    4
                } else {
                    3
                };
                for (i, conv) in job.conversions.iter().enumerate() {
                    if active_idx.len() >= max_cands {
                        break;
                    }
                    let cs = &conv.segments;
                    if cs.len() < pref_segs + suff_segs {
                        continue;
                    }
                    let match_pref = (0..pref_segs)
                        .all(|p| cs[p].reading == s0[p].reading && cs[p].surface == s0[p].surface);
                    let match_suff = match_pref
                        && (0..suff_segs).all(|sf| {
                            cs[cs.len() - 1 - sf].reading == s0[s0.len() - 1 - sf].reading
                                && cs[cs.len() - 1 - sf].surface == s0[s0.len() - 1 - sf].surface
                        });
                    if !match_suff {
                        continue;
                    }
                    let mut sub = String::new();
                    for seg in &cs[pref_segs..cs.len() - (suff_segs - include_suff)] {
                        sub.push_str(&seg.surface);
                    }
                    active_idx.push(i as i32);
                    score_cands.push(sub);
                }
                used_diff_span = active_idx.len() >= 2;
            } else if diff_kana > 9 {
                let (mut i0, mut i1) = (pref_segs, pref_segs);
                let (mut rb0, mut rb1) = (0usize, 0usize);
                let (end0, end1) = (s0.len() - suff_segs, s1.len() - suff_segs);
                let (mut sub0, mut sub1, mut sub_read) =
                    (String::new(), String::new(), String::new());
                while i0 < end0 && i1 < end1 {
                    if rb0 <= rb1 {
                        rb0 += s0[i0].reading.len();
                        sub_read.push_str(&s0[i0].reading);
                        sub0.push_str(&s0[i0].surface);
                        i0 += 1;
                    } else {
                        rb1 += s1[i1].reading.len();
                        sub1.push_str(&s1[i1].surface);
                        i1 += 1;
                    }
                    if rb0 == rb1 && rb0 > 0 {
                        if sub0 != sub1 {
                            break;
                        }
                        pref_surf.push_str(&sub0);
                        sub0.clear();
                        sub1.clear();
                        sub_read.clear();
                    }
                }
                let sub_kana = kana_count(&sub_read);
                if !sub_read.is_empty() && sub0 != sub1 && sub_kana <= 8 {
                    score_ctx = format!("{}{}", job.context, pref_surf);
                    score_typed = sub_read;
                    active_idx = vec![0, rival_idx as i32];
                    score_cands = vec![sub0, sub1];
                    used_diff_span = true;
                }
            }
        } else if job.kana_len > 8 {
            let (mut i0, mut i1) = (0usize, 0usize);
            let (mut rb0, mut rb1) = (0usize, 0usize);
            let (mut sub0, mut sub1, mut sub_read) = (String::new(), String::new(), String::new());
            while i0 < s0.len() && i1 < s1.len() {
                if rb0 <= rb1 {
                    rb0 += s0[i0].reading.len();
                    sub_read.push_str(&s0[i0].reading);
                    sub0.push_str(&s0[i0].surface);
                    i0 += 1;
                } else {
                    rb1 += s1[i1].reading.len();
                    sub1.push_str(&s1[i1].surface);
                    i1 += 1;
                }
                if rb0 == rb1 && rb0 > 0 {
                    if sub0 != sub1 {
                        break;
                    }
                    sub0.clear();
                    sub1.clear();
                    sub_read.clear();
                }
            }
            let sub_kana = kana_count(&sub_read);
            if !sub_read.is_empty() && sub0 != sub1 && sub_kana <= 8 {
                score_ctx = job.context.clone();
                score_typed = sub_read;
                active_idx = vec![0, rival_idx as i32];
                score_cands = vec![sub0, sub1];
                used_diff_span = true;
            }
        }
    }

    if !used_diff_span {
        active_idx.clear();
        score_cands.clear();
        if beam_width(paths, false) == 0 && job.conversions.len() >= 2 {
            if (job.conversions[0].has_fallback && job.kana_len > 8)
                || (job.kana_len > 16 && (job.conversions[1].total_cost - base_cost0) > 450)
            {
                out.win_index = 0;
                out.segments = job.conversions[0].segments.clone();
                return Ok(out);
            }
        }
        let short_single_seg = job.conversions[0].segments.len() == 1
            && (job.kana_len <= 5 || (!alone && job.kana_len <= 6));
        let pc_cap = 5usize.max(score_count(paths, false) as usize);
        let max_cands = if short_single_seg {
            job.conversions.len().min(pc_cap)
        } else if job.kana_len > 8 {
            2.min(job.conversions.len())
        } else {
            job.conversions.len().min(3)
        };
        for (i, conv) in job.conversions.iter().take(max_cands).enumerate() {
            active_idx.push(i as i32);
            score_cands.push(conv.text.clone());
        }
    }

    let score_kana = kana_count(&score_typed);
    let use_cond = score_kana > 0 && score_kana <= MAX_SCORE_KANA;
    let local_alone = !has_japanese_text(&score_ctx);
    let eff_r_w = if used_diff_span {
        rank_weight(paths, local_alone)
    } else {
        r_w
    };
    let eff_cost_scale = if local_alone {
        DEFAULT_ALONE_COST_SCALE
    } else {
        DEFAULT_COST_SCALE
    };

    let beam = beam_width(paths, false);
    let looks_typo_or_oov = job.conversions[0].has_fallback
        || job.conversions[0].total_cost > (job.kana_len as i32) * 2450 + 2000;
    let need_gen = !used_diff_span && use_cond && beam > 0 && looks_typo_or_oov && job.kana_len <= 20;

    let mut session_conv_scored: Vec<(usize, (String, f32))> = Vec::new();
    if !used_diff_span {
        for (text, w) in &job.session_inject {
            if score_cands.iter().any(|c| c == text) {
                continue;
            }
            let s_idx = score_cands.len();
            score_cands.push(text.clone());
            session_conv_scored.push((s_idx, (text.clone(), *w)));
        }
    }

    let raw_scores = if use_cond {
        if need_gen {
            model.score(&score_ctx, &score_typed, &score_cands)?
        } else {
            model.score_fast(&score_ctx, &score_typed, &score_cands)?
        }
    } else {
        model.plain(&score_ctx, &score_cands)?
    };

    let session_weight_of = |text: &str| -> f32 {
        job.session_weights.get(text).copied().unwrap_or(0.0)
    };

    struct Scored {
        conv_idx: i32,
        text: String,
        score: f32,
    }
    let mut pool: Vec<Scored> =
        Vec::with_capacity(active_idx.len() + session_conv_scored.len() + 4);
    for (k, &idx) in active_idx.iter().enumerate() {
        let lp = raw_scores
            .get(k)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        let cost_diff = (job.conversions[idx as usize].total_cost - base_cost0).max(0) as f32;
        let prior = eff_r_w * (idx as f32).ln_1p() + cost_diff / eff_cost_scale;
        let c_text = &job.conversions[idx as usize].text;
        let boost = SESSION_BOOST * session_weight_of(c_text);
        pool.push(Scored {
            conv_idx: idx,
            text: c_text.clone(),
            score: lp - prior + boost,
        });
    }
    for (s_idx, (text, w)) in session_conv_scored {
        let lp = raw_scores
            .get(s_idx)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        pool.push(Scored {
            conv_idx: -1,
            text,
            score: lp + SESSION_BOOST * w,
        });
    }

    let mut generated: Vec<Text> = Vec::new();
    if need_gen {
        let max_chars = (job.kana_len + 3).min(22);
        generated = model.generate(&score_ctx, &score_typed, beam as usize, max_chars)?;
        if rev_now.load(AtomicOrd::Relaxed) != job.rev {
            return Ok(out);
        }
        for g in &generated {
            let dup = pool.iter().any(|s| s.text == g.text);
            let ok_len = generated_length_plausible(&g.text, job.kana_len, false);
            let ok_kata = !job.katakana_mode || is_katakana_text(&g.text);
            if !dup && ok_len && ok_kata && g.log_prob.is_finite() {
                pool.push(Scored {
                    conv_idx: -1,
                    text: g.text.clone(),
                    score: g.log_prob - o_pen,
                });
            }
        }
    }

    let mut order: Vec<usize> = (0..pool.len()).collect();
    order.sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));

    let k_pl = plain_count(paths);
    let mut plain_scores: HashMap<String, f32> = HashMap::new();
    if use_cond
        && k_pl > 0
        && order.len() > 1
        && (plain_weight(paths, false) > 0.0 || plain_weight(paths, true) > 0.0)
    {
        let n_pl = order.len().min(k_pl as usize);
        let best: Vec<String> = order[..n_pl].iter().map(|&idx| pool[idx].text.clone()).collect();
        let pl = model.plain(&score_ctx, &best)?;
        for (j, &val) in pl.iter().enumerate() {
            if val.is_finite() {
                plain_scores.insert(best[j].clone(), val);
                let idx = order[j];
                pool[idx].score += plain_weight(paths, pool[idx].conv_idx < 0) * val;
            }
        }
        order[..n_pl].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    }

    if let Some(d) = dump.as_deref_mut() {
        d.ranked = true;
        d.touch = false;
        d.conversion = true;
        d.alone = alone;
        d.kana_len = job.kana_len as i32;
        d.reading = job.reading.clone();
        d.context = job.context.clone();
        for (i, conv) in job.conversions.iter().enumerate() {
            let act_pos = active_idx.iter().position(|&ai| ai == i as i32);
            let is_scored = act_pos.is_some();
            let cond_val = act_pos.and_then(|pos| raw_scores.get(pos).copied()).unwrap_or(0.0);
            d.base.push(JapaneseRankBaseCandidate {
                index: i as i32,
                text: conv.text.clone(),
                lattice_cost: conv.total_cost,
                learned: conv.learned,
                my_word: conv.my_word,
                scored: is_scored,
                cond: cond_val,
                plain: plain_scores.get(&conv.text).copied().unwrap_or(0.0),
            });
        }
        for (i, g) in generated.iter().enumerate() {
            let ok_len = generated_length_plausible(&g.text, job.kana_len, false)
                && (!job.katakana_mode || is_katakana_text(&g.text));
            d.generated.push(JapaneseRankGenCandidate {
                index: i as i32,
                text: g.text.clone(),
                cond: g.log_prob,
                plain: plain_scores.get(&g.text).copied().unwrap_or(0.0),
                accepted: ok_len,
            });
        }
    }

    if order.is_empty() {
        return Ok(out);
    }
    let win = &pool[order[0]];
    if win.conv_idx >= 0 {
        out.win_index = win.conv_idx;
        out.segments = job.conversions[win.conv_idx as usize].segments.clone();
        let mut win_tail = String::new();
        for seg in out.segments.iter().skip(1) {
            win_tail.push_str(&seg.surface);
        }
        let mut push_seg0 = |cand_text: &str| {
            let s0_alt = if out.segments.len() == 1 {
                cand_text.to_owned()
            } else if !win_tail.is_empty()
                && cand_text.len() > win_tail.len()
                && cand_text.ends_with(&win_tail)
            {
                cand_text[..cand_text.len() - win_tail.len()].to_owned()
            } else {
                String::new()
            };
            if !s0_alt.is_empty()
                && s0_alt != out.segments[0].surface
                && !out.first_seg_boost.contains(&s0_alt)
            {
                out.first_seg_boost.push(s0_alt);
            }
        };
        for &idx in order.iter().skip(1) {
            push_seg0(&pool[idx].text);
        }
        for c in &job.conversions {
            push_seg0(&c.text);
        }
    } else {
        out.win_index = -1;
        out.generated_surface = win.text.clone();
        for &idx in order.iter().skip(1) {
            out.first_seg_boost.push(pool[idx].text.clone());
        }
    }
    Ok(out)
}

fn rank_list(
    model: &mut JaLm,
    paths: &JapaneseModelPaths,
    rev_now: &AtomicU64,
    job: &Job,
    mut dump: Option<&mut JapaneseRankDump>,
) -> Result<Vec<Item>, String> {
    let mut score_ctx = job.context.clone();
    let mut score_typed = job.typed.clone();
    let alone = !has_japanese_text(&score_ctx);
    let r_w = rank_weight(paths, alone);
    let o_pen = own_penalty(paths, alone);
    let cost_scale = if alone {
        DEFAULT_ALONE_COST_SCALE
    } else {
        DEFAULT_COST_SCALE
    };

    let mut active_base_idx: Vec<usize> = Vec::new();
    let mut score_cands: Vec<String> = Vec::new();
    let mut used_diff_span = false;

    if job.conversions.len() >= 2
        && job.base_texts.len() >= 2
        && job.conversions[0].text == job.base_texts[0]
        && job.conversions[1].text == job.base_texts[1]
        && job.conversions[0].segments.len() >= 2
    {
        let s0 = &job.conversions[0].segments;
        let s1 = &job.conversions[1].segments;
        let min01 = s0.len().min(s1.len());
        let mut pref_segs = 0usize;
        while pref_segs < min01
            && s0[pref_segs].reading == s1[pref_segs].reading
            && s0[pref_segs].surface == s1[pref_segs].surface
        {
            pref_segs += 1;
        }
        let mut suff_segs = 0usize;
        while pref_segs + suff_segs < min01
            && s0[s0.len() - 1 - suff_segs].reading == s1[s1.len() - 1 - suff_segs].reading
            && s0[s0.len() - 1 - suff_segs].surface == s1[s1.len() - 1 - suff_segs].surface
        {
            suff_segs += 1;
        }
        if pref_segs > 0 || suff_segs > 0 {
            let mut pref_surf = String::new();
            for p in 0..pref_segs {
                pref_surf.push_str(&s0[p].surface);
            }
            let mut diff_read = String::new();
            for seg in &s0[pref_segs..s0.len() - suff_segs] {
                diff_read.push_str(&seg.reading);
            }
            let mut include_suff = 0usize;
            if suff_segs > 0 && kana_count(&diff_read) <= 8 {
                let next_seg = &s0[s0.len() - suff_segs];
                if kana_count(&next_seg.reading) <= 5 {
                    diff_read.push_str(&next_seg.reading);
                    include_suff = 1;
                }
            }
            let diff_kana = kana_count(&diff_read);
            if !diff_read.is_empty() && diff_kana <= MAX_SCORE_KANA {
                score_ctx = format!("{}{}", job.context, pref_surf);
                score_typed = diff_read;
                let max_cands = if diff_kana > 6 { 2 } else { 3 };
                for (i, bt) in job.base_texts.iter().enumerate() {
                    if active_base_idx.len() >= max_cands {
                        break;
                    }
                    let Some(conv) = job.conversions.iter().find(|c| &c.text == bt) else {
                        continue;
                    };
                    let cs = &conv.segments;
                    if cs.len() < pref_segs + suff_segs {
                        continue;
                    }
                    let ok = (0..pref_segs)
                        .all(|p| cs[p].reading == s0[p].reading && cs[p].surface == s0[p].surface)
                        && (0..suff_segs).all(|sf| {
                            cs[cs.len() - 1 - sf].reading == s0[s0.len() - 1 - sf].reading
                                && cs[cs.len() - 1 - sf].surface == s0[s0.len() - 1 - sf].surface
                        });
                    if !ok {
                        continue;
                    }
                    let mut sub = String::new();
                    for seg in &cs[pref_segs..cs.len() - (suff_segs - include_suff)] {
                        sub.push_str(&seg.surface);
                    }
                    active_base_idx.push(i);
                    score_cands.push(sub);
                }
                used_diff_span = active_base_idx.len() >= 2;
            }
        }
    }

    if !used_diff_span {
        active_base_idx.clear();
        score_cands.clear();
        let max_cands = if job.kana_len > 12 {
            job.base_texts.len().min(2)
        } else {
            job.base_texts.len()
        };
        for (i, bt) in job.base_texts.iter().take(max_cands).enumerate() {
            active_base_idx.push(i);
            score_cands.push(bt.clone());
        }
    }

    let score_kana = kana_count(&score_typed);
    let use_cond = score_kana > 0 && score_kana <= MAX_SCORE_KANA;
    let local_alone = !has_japanese_text(&score_ctx);
    let eff_r_w = if used_diff_span {
        rank_weight(paths, local_alone)
    } else {
        r_w
    };
    let eff_cost_scale = if local_alone {
        DEFAULT_ALONE_COST_SCALE
    } else {
        cost_scale
    };

    let beam = beam_width(paths, true);
    let allow_prefix = (2..=5).contains(&job.kana_len);
    let run_gen = !used_diff_span
        && use_cond
        && beam > 0
        && (allow_prefix || job.base_costs.is_empty())
        && (!job.pending_non_n || job.kana_len <= 5);

    let mut session_list_scored: Vec<(usize, (String, f32))> = Vec::new();
    if !used_diff_span {
        for (text, w) in &job.session_inject {
            if score_cands.iter().any(|c| c == text) {
                continue;
            }
            let s_idx = score_cands.len();
            score_cands.push(text.clone());
            session_list_scored.push((s_idx, (text.clone(), *w)));
        }
    }

    let raw_scores = if !score_cands.is_empty() {
        if use_cond {
            if run_gen {
                model.score(&score_ctx, &score_typed, &score_cands)?
            } else {
                model.score_fast(&score_ctx, &score_typed, &score_cands)?
            }
        } else {
            model.plain(&score_ctx, &score_cands)?
        }
    } else {
        Vec::new()
    };

    let session_weight_of = |text: &str| -> f32 {
        job.session_weights.get(text).copied().unwrap_or(0.0)
    };

    struct Scored {
        item: Item,
        score: f32,
    }
    let mut pool: Vec<Scored> =
        Vec::with_capacity(active_base_idx.len() + session_list_scored.len() + 6);
    let base_cost0 = job.base_costs.first().copied().unwrap_or(0);
    for (k, &i) in active_base_idx.iter().enumerate() {
        let lp = raw_scores
            .get(k)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        let learned = job.base_learned.get(i).copied().unwrap_or(false)
            || job.base_my_word.get(i).copied().unwrap_or(false);
        let text = job.base_texts[i].clone();
        let cost_diff = job
            .base_costs
            .get(i)
            .copied()
            .filter(|&c| c > base_cost0)
            .map_or(0.0, |c| (c - base_cost0) as f32);
        let prior = eff_r_w * (i as f32).ln_1p() + cost_diff / eff_cost_scale;
        let boost = SESSION_BOOST * session_weight_of(&text);
        pool.push(Scored {
            item: Item {
                candidate: Candidate {
                    text,
                    learned,
                    ..Default::default()
                },
                base_idx: job.base_indices[i],
                reading: job.reading.clone(),
                learnable: false,
            },
            score: lp - prior + boost,
        });
    }
    for (s_idx, (text, w)) in session_list_scored {
        let lp = raw_scores
            .get(s_idx)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(-1e6);
        pool.push(Scored {
            item: Item {
                candidate: Candidate::new(text),
                base_idx: -1,
                reading: job.reading.clone(),
                learnable: false,
            },
            score: lp + SESSION_BOOST * w,
        });
    }

    let mut generated: Vec<Text> = Vec::new();
    if run_gen {
        let max_chars = if allow_prefix {
            (job.kana_len + 6).min(11)
        } else {
            (job.kana_len + 3).min(16)
        };
        generated = model.generate(&score_ctx, &score_typed, beam as usize, max_chars)?;
        if rev_now.load(AtomicOrd::Relaxed) != job.rev {
            return Ok(Vec::new());
        }
        for (gi, g) in generated.iter().enumerate() {
            let dup = pool.iter().any(|s| s.item.candidate.text == g.text);
            let ok_len = generated_length_plausible(&g.text, job.kana_len, allow_prefix);
            let ok_kata = !job.katakana_mode || is_katakana_text(&g.text);
            if !dup && ok_len && ok_kata && g.log_prob.is_finite() {
                let mut pen = o_pen + if gi > 0 { 0.8 } else { 0.0 };
                let g_chars = utf8_char_count(&g.text);
                if job.kana_len >= 3 {
                    pen += 1.0;
                }
                if job.kana_len >= 4 && g_chars >= job.kana_len {
                    pen += 0.9;
                }
                let base_looks_clean = job
                    .base_costs
                    .first()
                    .is_some_and(|&c0| c0 < (job.kana_len as i32) * 2800 + 4500);
                if base_looks_clean && job.kana_len >= 3 && g_chars < job.kana_len {
                    pen += 2.2;
                }
                pool.push(Scored {
                    item: Item {
                        candidate: Candidate::new(g.text.clone()),
                        base_idx: -1,
                        reading: job.reading.clone(),
                        learnable: !job.pending_non_n && !allow_prefix && !job.reading.is_empty(),
                    },
                    score: g.log_prob - pen,
                });
            }
        }
    }

    let mut order: Vec<usize> = (0..pool.len()).collect();
    order.sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));

    let k_pl = plain_count(paths);
    let mut plain_scores: HashMap<String, f32> = HashMap::new();
    if use_cond
        && k_pl > 0
        && order.len() > 1
        && (plain_weight(paths, false) > 0.0 || plain_weight(paths, true) > 0.0)
    {
        let n_pl = order.len().min(k_pl as usize);
        let best: Vec<String> = order[..n_pl]
            .iter()
            .map(|&idx| pool[idx].item.candidate.text.clone())
            .collect();
        let pl = model.plain(&score_ctx, &best)?;
        for (j, &val) in pl.iter().enumerate() {
            if val.is_finite() {
                plain_scores.insert(best[j].clone(), val);
                let idx = order[j];
                pool[idx].score += plain_weight(paths, pool[idx].item.base_idx < 0) * val;
            }
        }
        order[..n_pl].sort_by(|&a, &b| desc_f32(pool[a].score, pool[b].score));
    }

    if let Some(d) = dump.as_deref_mut() {
        d.ranked = true;
        d.touch = job.touch;
        d.conversion = false;
        d.alone = alone;
        d.kana_len = job.kana_len as i32;
        d.reading = job.reading.clone();
        d.context = job.context.clone();
        for (i, text) in job.base_texts.iter().enumerate() {
            let act_pos = active_base_idx.iter().position(|&ai| ai == i);
            let is_scored = act_pos.is_some();
            let cond_val = act_pos.and_then(|pos| raw_scores.get(pos).copied()).unwrap_or(0.0);
            d.base.push(JapaneseRankBaseCandidate {
                index: job.base_indices[i],
                text: text.clone(),
                lattice_cost: job.base_costs.get(i).copied().unwrap_or(0),
                learned: job.base_learned.get(i).copied().unwrap_or(false),
                my_word: job.base_my_word.get(i).copied().unwrap_or(false),
                scored: is_scored,
                cond: cond_val,
                plain: plain_scores.get(text).copied().unwrap_or(0.0),
            });
        }
        for (i, g) in generated.iter().enumerate() {
            let ok_len = generated_length_plausible(&g.text, job.kana_len, allow_prefix)
                && (!job.katakana_mode || is_katakana_text(&g.text));
            d.generated.push(JapaneseRankGenCandidate {
                index: i as i32,
                text: g.text.clone(),
                cond: g.log_prob,
                plain: plain_scores.get(&g.text).copied().unwrap_or(0.0),
                accepted: ok_len,
            });
        }
    }

    let mut items_opt: Vec<Option<Item>> = pool.into_iter().map(|s| Some(s.item)).collect();
    let mut out = Vec::with_capacity(order.len());
    for idx in order {
        if let Some(it) = items_opt[idx].take() {
            out.push(it);
        }
    }
    Ok(out)
}

pub struct JapaneseModel {
    base: JapaneseModelBase,
    paths: JapaneseModelPaths,
    field: Field,
    keys: Keys,
    learning: bool,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,
    context: String,
    lm_context: String,
    commit: String,

    // Engine-thread state
    rev: u64,
    shown: Vec<Item>,
    shown_rev: u64,
    model_shown: bool,
    paging: bool,
    shown_composing: bool,
    shown_input: String,
    shown_preedit: String,
    shown_field: Field,
    shown_context: String,
    applied_conversion_rev: u64,
    highlight: i32,
    held_until: Option<Instant>,
    shown_result: u64,

    // Worker thread
    shared: Arc<WorkerShared>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for JapaneseModel {
    fn drop(&mut self) {
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
            self.shared.rev_now.store(u64::MAX, AtomicOrd::Relaxed);
        }
        self.shared.wake.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl JapaneseModel {
    pub fn new(
        base: JapaneseModelBase,
        paths: JapaneseModelPaths,
        ready: Option<ReadyCallback>,
    ) -> Self {
        let shared = Arc::new(WorkerShared::new());
        let worker_shared = Arc::clone(&shared);
        let worker_paths = paths.clone();
        let worker = match thread::Builder::new()
            .name("sebtype-ja-lm".to_owned())
            .spawn(move || worker_loop(worker_shared, worker_paths, ready))
        {
            Ok(handle) => Some(handle),
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "sebtype: worker spawn failed: {e}");
                let mut st = shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
                st.loading = false;
                st.model = false;
                shared.done.notify_all();
                None
            }
        };

        Self {
            base,
            paths,
            field: Field::Text,
            keys: Keys::Kana,
            learning: true,
            recent: None,
            recent_scope: String::new(),
            context: String::new(),
            lm_context: String::new(),
            commit: String::new(),
            rev: 0,
            shown: Vec::new(),
            shown_rev: u64::MAX,
            model_shown: false,
            paging: false,
            shown_composing: false,
            shown_input: String::new(),
            shown_preedit: String::new(),
            shown_field: Field::Text,
            shown_context: String::new(),
            applied_conversion_rev: u64::MAX,
            highlight: 0,
            held_until: None,
            shown_result: 0,
            shared,
            worker,
        }
    }

    fn effective_lm_context(&self) -> String {
        if self.field != Field::Text || self.recent_scope.is_empty() {
            return self.lm_context.clone();
        }
        let Some(ref recent) = self.recent else {
            return self.lm_context.clone();
        };
        if utf8_char_count(&self.lm_context) >= LM_CONTEXT_MAX_CHARS {
            return self.lm_context.clone();
        }
        let rec = recent.recent_text(&self.recent_scope, CONTEXT_BYTES);
        if rec.is_empty() {
            return self.lm_context.clone();
        }
        tail_utf8_chars(
            &RecentContext::compose_context(&rec, &self.lm_context, CONTEXT_BYTES),
            LM_CONTEXT_MAX_CHARS,
        )
    }

    fn conversion_pending(&self) -> bool {
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        st.asked_kind == JobKind::Conversion && WorkerShared::coming(&st, self.rev)
    }

    fn catch_up(&mut self, name: &CStr) {
        {
            let _trace = TraceSection::new(name);
            let outcome;
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            if st.result_rev == self.rev {
                outcome = c"ready";
            } else if !WorkerShared::holding(&st, self.rev) {
                outcome = c"skipped";
            } else {
                let deadline = st.wait_from.unwrap() + LIST_WAIT;
                let mut timed_out = false;
                while WorkerShared::holding(&st, self.rev) {
                    let now = Instant::now();
                    if now >= deadline {
                        timed_out = true;
                        break;
                    }
                    let (new_st, res) = self
                        .shared
                        .done
                        .wait_timeout(st, deadline - now)
                        .unwrap_or_else(|e| e.into_inner());
                    st = new_st;
                    if res.timed_out() {
                        timed_out = WorkerShared::holding(&st, self.rev);
                        break;
                    }
                }
                outcome = if timed_out { c"late" } else { c"waited" };
            }
            let _mark = TraceSection::new(outcome);
        }
        let needs_list = match self.base.as_bridge() {
            None => true,
            Some(b) => b.is_touch(),
        };
        if needs_list {
            let ps = self.base.as_engine_mut().page_size().max(1);
            self.list(ps + 1, true);
        }
    }

    fn sync_applied(&mut self) {
        let in_conv = self.base.as_bridge().is_some_and(|b| b.in_conversion());
        if !in_conv || self.applied_conversion_rev == self.rev {
            return;
        }
        let conv = {
            let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            if st.result_rev == self.rev && st.result.kind == JobKind::Conversion {
                st.result.conversion.clone()
            } else {
                None
            }
        };
        let Some(conv) = conv else {
            return;
        };
        self.applied_conversion_rev = self.rev;
        if let Some(bridge) = self.base.as_bridge_mut() {
            if conv.win_index >= 0 && !conv.segments.is_empty() {
                bridge.apply_conversion_result(conv.segments, conv.first_seg_boost);
            } else if !conv.generated_surface.is_empty() {
                bridge.apply_generated_conversion(conv.generated_surface, conv.first_seg_boost);
            }
        }
    }

    fn invalidate_shown(&mut self) {
        self.shown.clear();
        self.shown_rev = u64::MAX;
        self.model_shown = false;
        self.shown_composing = false;
        self.shown_input.clear();
        self.shown_preedit.clear();
        self.shown_field = self.field;
        self.shown_context.clear();
    }

    fn remember(&mut self, committed: &str) {
        if committed.is_empty() || self.field == Field::Password {
            return;
        }
        self.context.push_str(committed);
        self.trim_context();
        self.lm_context.push_str(committed);
        if utf8_char_count(&self.lm_context) > LM_CONTEXT_MAX_CHARS {
            self.lm_context = tail_utf8_chars(&self.lm_context, LM_CONTEXT_KEEP_CHARS);
        }
    }

    fn trim_context(&mut self) {
        if self.context.len() <= CONTEXT_BYTES {
            return;
        }
        let mut cut = self.context.len() - CONTEXT_BYTES;
        while cut < self.context.len() && !self.context.is_char_boundary(cut) {
            cut += 1;
        }
        self.context.drain(..cut);
    }

    fn collect(&mut self) {
        let base_commit = self.base.as_engine_mut().take_commit();
        self.commit.push_str(&base_commit);
        self.remember(&base_commit);
    }

    fn list(&mut self, max: i32, allow_hold: bool) {
        let mut model_items: Option<Vec<Item>> = None;
        let mut res_kind = JobKind::List;
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            self.shown_result = self.shared.results.load(AtomicOrd::Relaxed);
            if st.result_rev == self.rev
                && !matches!(st.result.kind, JobKind::Conversion | JobKind::Prime)
            {
                model_items = Some(st.result.items.clone());
                res_kind = st.result.kind;
            } else if allow_hold
                && WorkerShared::holding(&st, self.rev)
                && !matches!(st.asked_kind, JobKind::Conversion | JobKind::Prime)
            {
                self.held_until = st.wait_from.map(|t| t + LIST_WAIT);
                return;
            }
            self.held_until = None;
            if !WorkerShared::coming(&st, self.rev) {
                st.wait_from = None;
            }
        }

        let ps = self.base.as_engine_mut().page_size().max(6);
        let fetch = max.max(ps * 2);
        let base = self.base.as_engine_mut().candidates(fetch);
        let mut items: Vec<Item> =
            Vec::with_capacity(base.len() + model_items.as_ref().map_or(0, Vec::len));

        if let Some(m_items) = model_items.as_ref() {
            if res_kind == JobKind::NextWords {
                let mut seen: HashSet<String> = HashSet::new();
                for (i, bc) in base.iter().enumerate() {
                    if bc.learned && seen.insert(bc.text.clone()) {
                        items.push(Item {
                            candidate: bc.clone(),
                            base_idx: i as i32,
                            reading: String::new(),
                            learnable: false,
                        });
                    }
                }
                for mi in m_items {
                    if !seen.insert(mi.candidate.text.clone()) {
                        continue;
                    }
                    let mut mi = mi.clone();
                    for (i, bc) in base.iter().enumerate() {
                        if bc.text == mi.candidate.text {
                            mi.base_idx = i as i32;
                            mi.candidate.comment = bc.comment.clone();
                            break;
                        }
                    }
                    items.push(mi);
                }
                for (i, bc) in base.iter().enumerate() {
                    if seen.insert(bc.text.clone()) {
                        items.push(Item {
                            candidate: bc.clone(),
                            base_idx: i as i32,
                            reading: String::new(),
                            learnable: false,
                        });
                    }
                }
            } else {
                let mut seen: HashSet<String> = HashSet::new();
                for mi in m_items {
                    if mi.candidate.text.is_empty() || !seen.insert(mi.candidate.text.clone()) {
                        continue;
                    }
                    let mut mi = mi.clone();
                    if mi.base_idx < 0 {
                        for (i, bc) in base.iter().enumerate() {
                            if bc.text == mi.candidate.text {
                                mi.base_idx = i as i32;
                                mi.candidate.comment = bc.comment.clone();
                                mi.candidate.learned = bc.learned;
                                break;
                            }
                        }
                    } else if (mi.base_idx as usize) < base.len() {
                        let bc = &base[mi.base_idx as usize];
                        mi.candidate.comment = bc.comment.clone();
                        mi.candidate.learned = bc.learned;
                    }
                    items.push(mi);
                }
                for (i, bc) in base.iter().enumerate() {
                    if seen.insert(bc.text.clone()) {
                        items.push(Item {
                            candidate: bc.clone(),
                            base_idx: i as i32,
                            reading: String::new(),
                            learnable: false,
                        });
                    }
                }
                // Preserve ALL leading learned / My-words precedence from base ahead of unlearned LM suggestions
                let composing = self.base.as_engine_mut().composing();
                let cur_input = if composing {
                    self.base.as_engine_mut().input()
                } else {
                    String::new()
                };
                let alt = self.base.as_engine_mut().alternate();
                let kata_pin_only = alt && has_kana_text(&cur_input);
                let exact_kata = if kata_pin_only {
                    hiragana_to_katakana(&cur_input)
                } else {
                    String::new()
                };
                let mut dst = 0usize;
                for (bi, bc) in base.iter().enumerate() {
                    if !bc.learned {
                        break;
                    }
                    if kata_pin_only && bc.text != exact_kata && !is_katakana_text(&bc.text) {
                        break;
                    }
                    if let Some(rel) = items[dst..].iter().position(|it| it.base_idx == bi as i32) {
                        let pos = dst + rel;
                        items[dst..=pos].rotate_right(1);
                        dst += 1;
                    }
                }
            }
        } else {
            let mut seen: HashSet<String> = HashSet::new();
            for (i, bc) in base.iter().enumerate() {
                if seen.insert(bc.text.clone()) {
                    items.push(Item {
                        candidate: bc.clone(),
                        base_idx: i as i32,
                        reading: String::new(),
                        learnable: false,
                    });
                }
            }
        }

        self.shown = items;
        self.shown_rev = self.rev;
        self.shown_composing = self.base.as_engine_mut().composing();
        self.shown_input = self.base.as_engine_mut().input();
        self.shown_preedit = self.base.as_engine_mut().preedit().text();
        self.shown_field = self.field;
        self.shown_context = self.context.clone();
        self.model_shown = model_items.is_some();
    }

    fn pick(&mut self, index: i32) {
        if index < 0 || self.field == Field::Password {
            return;
        }
        let now_composing = self.base.as_engine_mut().composing();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());

        if (index as usize) >= self.shown.len() {
            if self.shown_rev != self.rev {
                return;
            }
            self.base.as_engine_mut().select_at(index);
            self.changed(false, is_touch, false);
            return;
        }
        let mut item = self.shown[index as usize].clone();
        if self.shown_rev != self.rev {
            if self.shown_field != self.field || self.shown_composing != now_composing {
                return;
            }
            if self.shown_composing
                && (self.shown_input != self.base.as_engine_mut().input()
                    || self.shown_preedit != self.base.as_engine_mut().preedit().text())
            {
                return;
            }
            if !self.shown_composing && self.shown_context != self.context {
                return;
            }
            let base = self.base.as_engine_mut().candidates(RE_LOOKUP_CANDIDATES);
            item.base_idx = base
                .iter()
                .position(|c| c.text == item.candidate.text)
                .map_or(-1, |i| i as i32);
        }

        let _trace = TraceSection::new(c"SebType ja pick");
        if item.base_idx >= 0 {
            self.base.as_engine_mut().select_at(item.base_idx);
        } else if now_composing {
            let read = if !item.reading.is_empty() {
                item.reading.clone()
            } else if let Some(b) = self.base.as_bridge() {
                b.full_reading()
            } else {
                self.base.as_engine_mut().input()
            };
            let has_pending_non_n = self
                .base
                .as_bridge()
                .is_some_and(|b| b.has_pending_romaji() && b.pending_romaji() != "n");
            let record_learn = self.learning && item.learnable && !has_pending_non_n;
            if let Some(b) = self.base.as_bridge_mut() {
                b.commit_lm_candidate(&read, &item.candidate.text, record_learn);
            } else {
                if record_learn && !read.is_empty() {
                    self.base
                        .as_engine_mut()
                        .learn(&read, &item.candidate.text);
                }
                self.base.as_engine_mut().clear();
                self.commit.push_str(&item.candidate.text);
                self.remember(&item.candidate.text);
            }
        } else if let Some(b) = self.base.as_bridge_mut() {
            b.commit_lm_candidate("", &item.candidate.text, false);
        } else {
            self.commit.push_str(&item.candidate.text);
            self.remember(&item.candidate.text);
        }
        self.changed(false, is_touch, false);
    }

    fn changed(&mut self, entered_conversion: bool, is_touch: bool, from_set_context: bool) {
        self.collect();
        self.rev += 1;
        self.model_shown = false;
        self.highlight = 0;

        let latin = self.base.as_engine_mut().latin();
        let allow_lm = self.field == Field::Text
            && !latin
            && (!self.base.as_bridge().is_some_and(|b| b.is_touch()) || self.keys == Keys::Kana);
        let want_dump = self.paths.on_dump.is_some()
            && self
                .paths
                .dump_active
                .as_ref()
                .map_or(true, |f| f());

        if !allow_lm {
            self.want(None);
            return;
        }

        // 1. PC Conversion mode
        if self.base.has_bridge() && !is_touch {
            let eff_ctx = self.effective_lm_context();
            if from_set_context && !self.base.as_engine_mut().composing() && !eff_ctx.is_empty() {
                self.want(Some(Job {
                    kind: JobKind::Prime,
                    rev: self.rev,
                    context: eff_ctx,
                    typed: String::new(),
                    reading: String::new(),
                    kana_len: 0,
                    touch: false,
                    pending_non_n: false,
                    katakana_mode: false,
                    dump: false,
                    conversions: Vec::new(),
                    base_texts: Vec::new(),
                    base_indices: Vec::new(),
                    base_costs: Vec::new(),
                    base_learned: Vec::new(),
                    base_my_word: Vec::new(),
                    session_weights: HashMap::new(),
                    session_inject: Vec::new(),
                }));
                return;
            }
            if !entered_conversion {
                self.want(None);
                return;
            }
            let reading = self.base.as_bridge().unwrap().full_reading();
            let k_len = kana_count(&reading);
            if reading.is_empty() || k_len == 0 {
                self.want(None);
                return;
            }
            let katakana_mode = self.base.as_engine_mut().alternate() && has_kana_text(&reading);
            let exact_kata = if katakana_mode {
                hiragana_to_katakana(&reading)
            } else {
                String::new()
            };
            let has_ja_ctx = has_japanese_text(&eff_ctx);
            let mut k = score_count(&self.paths, false);
            if self.paths.score_count <= 0 && (k_len <= 5 || (has_ja_ctx && k_len <= 6)) {
                k = k.max(5);
            }
            let mut convs = self.base.as_bridge().unwrap().n_best_conversions(k);
            if katakana_mode {
                convs.retain(|c| c.text == exact_kata || is_katakana_text(&c.text));
            }
            if convs.is_empty() {
                self.want(None);
                return;
            }
            if convs[0].learned || convs[0].my_word {
                self.want(None);
                return;
            }
            let broken_fallback = convs[0].has_fallback
                && k_len >= 6
                && convs[0].total_cost > (k_len as i32) * 2400 + 3000;
            if beam_width(&self.paths, false) == 0
                && ((k_len > 4 && has_ascii_alpha(&reading)) || broken_fallback)
            {
                self.want(None);
                return;
            }

            let mut session_weights: HashMap<String, f32> = HashMap::new();
            let mut session_inject: Vec<(String, f32)> = Vec::new();
            if self.learning && !self.recent_scope.is_empty() {
                if let Some(ref recent) = self.recent {
                    for c in &convs {
                        let w = recent.recency_weight(
                            &self.recent_scope,
                            &c.text,
                            Some(Lang::Japanese),
                        );
                        if w > 0.0 {
                            session_weights.insert(c.text.clone(), w);
                        }
                    }
                    for m in recent.matching_entries(
                        &self.recent_scope,
                        &reading,
                        4,
                        Some(Lang::Japanese),
                    ) {
                        if m.reading != reading || !all_japanese_text(&m.text) {
                            continue;
                        }
                        if katakana_mode && m.text != exact_kata && !is_katakana_text(&m.text) {
                            continue;
                        }
                        let cur = session_weights.entry(m.text.clone()).or_insert(0.0);
                        *cur = cur.max(m.weight);
                        let in_convs = convs.iter().any(|c| c.text == m.text);
                        let in_inj = session_inject.iter().any(|(t, _)| t == &m.text);
                        if !in_convs && !in_inj && session_inject.len() < 2 {
                            session_inject.push((m.text, m.weight));
                        }
                    }
                }
            }

            let default_pc_margin = if !has_ja_ctx {
                DEFAULT_SCORE_COST_WINDOW_PC
            } else if k_len <= 6 {
                DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_PC
            } else {
                DEFAULT_CTX_SCORE_COST_WINDOW_LONG_PC
            };
            let win_margin = if self.paths.confidence_margin > 0 {
                self.paths.confidence_margin
            } else {
                default_pc_margin
            };
            let mut competitive = Vec::with_capacity(convs.len());
            let mut it = convs.into_iter();
            let first = it.next().unwrap();
            let cost0 = first.total_cost;
            competitive.push(first);
            for c in it {
                if c.total_cost - cost0 <= win_margin || session_weights.contains_key(&c.text) {
                    competitive.push(c);
                }
            }
            if beam_width(&self.paths, false) == 0
                && competitive.len() < 2
                && session_inject.is_empty()
            {
                self.want(None);
                return;
            }
            self.want(Some(Job {
                kind: JobKind::Conversion,
                rev: self.rev,
                context: eff_ctx,
                typed: reading.clone(),
                reading,
                kana_len: k_len,
                touch: false,
                pending_non_n: false,
                katakana_mode,
                dump: want_dump,
                conversions: competitive,
                base_texts: Vec::new(),
                base_indices: Vec::new(),
                base_costs: Vec::new(),
                base_learned: Vec::new(),
                base_my_word: Vec::new(),
                session_weights,
                session_inject,
            }));
            return;
        }

        // 2. Touch mode (or mock Engine fallback)
        if self.base.as_engine_mut().composing() {
            if self.base.as_bridge().is_some_and(|b| b.in_conversion()) {
                self.want(None);
                return;
            }
            let (typed, reading, pend) = if let Some(b) = self.base.as_bridge() {
                (b.lm_typed_input(), b.full_reading(), b.pending_romaji())
            } else {
                let inp = self.base.as_engine_mut().input();
                (inp.clone(), inp, String::new())
            };
            let k_len = kana_count(&reading);
            let pending_non_n = !pend.is_empty() && pend != "n";
            if typed.is_empty() || k_len == 0 {
                self.want(None);
                return;
            }
            if pending_non_n && (pend.len() > 1 || k_len > 6) {
                self.want(None);
                return;
            }

            let katakana_mode = self.base.as_engine_mut().alternate() && has_kana_text(&reading);
            let exact_kata = if katakana_mode {
                hiragana_to_katakana(&reading)
            } else {
                String::new()
            };
            let eligible_text = |text: &str| -> bool {
                if !all_japanese_text(text) {
                    return false;
                }
                if !katakana_mode {
                    return true;
                }
                text == exact_kata || is_katakana_text(text)
            };

            let mut k = score_count(&self.paths, true);
            if self.paths.score_count <= 0 && k_len <= 5 {
                k = k.max(6);
            }

            let mut job = Job {
                kind: JobKind::List,
                rev: self.rev,
                context: self.effective_lm_context(),
                typed,
                reading: reading.clone(),
                kana_len: k_len,
                touch: is_touch,
                pending_non_n,
                katakana_mode,
                dump: want_dump,
                conversions: Vec::new(),
                base_texts: Vec::new(),
                base_indices: Vec::new(),
                base_costs: Vec::new(),
                base_learned: Vec::new(),
                base_my_word: Vec::new(),
                session_weights: HashMap::new(),
                session_inject: Vec::new(),
            };

            if let Some(b) = self.base.as_bridge() {
                let base_list = b.current_base_list((k + 4).max(12));
                for (i, c) in base_list.into_iter().enumerate() {
                    if job.base_texts.len() as i32 >= k {
                        break;
                    }
                    if eligible_text(&c.text) {
                        job.base_texts.push(c.text);
                        job.base_indices.push(i as i32);
                        job.base_costs.push(c.cost);
                        job.base_learned.push(c.learned);
                        job.base_my_word.push(c.my_word);
                    }
                }
                if katakana_mode
                    && job.base_texts.len() < 2
                    && (beam_width(&self.paths, true) == 0 || !(2..=5).contains(&k_len))
                {
                    self.want(None);
                    return;
                }
            } else {
                let base_list = self.base.as_engine_mut().candidates((k + 4).max(12));
                for (i, c) in base_list.into_iter().enumerate() {
                    if job.base_texts.len() as i32 >= k {
                        break;
                    }
                    if eligible_text(&c.text) {
                        job.base_texts.push(c.text);
                        job.base_indices.push(i as i32);
                        job.base_costs.push(0);
                        job.base_learned.push(c.learned);
                        job.base_my_word.push(false);
                    }
                }
            }

            if self.learning && !self.recent_scope.is_empty() {
                if let Some(ref recent) = self.recent {
                    for t in &job.base_texts {
                        let w = recent.recency_weight(&self.recent_scope, t, Some(Lang::Japanese));
                        if w > 0.0 {
                            job.session_weights.insert(t.clone(), w);
                        }
                    }
                    for m in recent.matching_entries(
                        &self.recent_scope,
                        &reading,
                        4,
                        Some(Lang::Japanese),
                    ) {
                        if !eligible_text(&m.text) {
                            continue;
                        }
                        let cur = job.session_weights.entry(m.text.clone()).or_insert(0.0);
                        *cur = cur.max(m.weight);
                        let in_base = job.base_texts.iter().any(|t| t == &m.text);
                        let in_inj = job.session_inject.iter().any(|(t, _)| t == &m.text);
                        if !in_base && !in_inj && job.session_inject.len() < 3 {
                            job.session_inject.push((m.text, m.weight));
                        }
                    }
                }
            }

            let has_touch_ja_ctx = has_japanese_text(&job.context);
            let default_touch_margin = if !has_touch_ja_ctx {
                DEFAULT_SCORE_COST_WINDOW_TOUCH
            } else if k_len <= 6 {
                DEFAULT_CTX_SCORE_COST_WINDOW_SHORT_TOUCH
            } else {
                DEFAULT_CTX_SCORE_COST_WINDOW_LONG_TOUCH
            };
            let touch_win_margin = if self.paths.confidence_margin > 0 {
                self.paths.confidence_margin
            } else {
                default_touch_margin
            };
            if self.base.has_bridge() && k_len >= 6 && job.base_costs.len() >= 2 {
                let mut ct = vec![job.base_texts[0].clone()];
                let mut ci = vec![job.base_indices[0]];
                let mut cc = vec![job.base_costs[0]];
                let mut cl = vec![job.base_learned[0]];
                let mut cm = vec![job.base_my_word[0]];
                for i in 1..job.base_texts.len() {
                    if job.base_costs[i] - job.base_costs[0] <= touch_win_margin
                        || job.session_weights.contains_key(&job.base_texts[i])
                    {
                        ct.push(job.base_texts[i].clone());
                        ci.push(job.base_indices[i]);
                        cc.push(job.base_costs[i]);
                        cl.push(job.base_learned[i]);
                        cm.push(job.base_my_word[i]);
                    }
                }
                job.base_texts = ct;
                job.base_indices = ci;
                job.base_costs = cc;
                job.base_learned = cl;
                job.base_my_word = cm;
                if job.base_texts.len() < 2 && job.session_inject.is_empty() {
                    self.want(None);
                    return;
                }
                if k_len >= 10 && !pending_non_n && job.session_inject.is_empty() {
                    job.conversions = self
                        .base
                        .as_bridge()
                        .unwrap()
                        .n_best_conversions(job.base_texts.len() as i32);
                }
            }

            self.want(Some(job));
            return;
        }

        // 3. Empty composition: zero-query next words or KV-cache prime
        if self.paths.next_words
            && !self.lm_context.is_empty()
            && !self.lm_context.ends_with('\n')
        {
            let base_list = self.base.as_engine_mut().candidates(12);
            let base_texts: Vec<String> = base_list
                .into_iter()
                .filter(|c| all_japanese_text(&c.text))
                .map(|c| c.text)
                .collect();
            self.want(Some(Job {
                kind: JobKind::NextWords,
                rev: self.rev,
                context: self.effective_lm_context(),
                typed: String::new(),
                reading: String::new(),
                kana_len: 0,
                touch: is_touch,
                pending_non_n: false,
                katakana_mode: false,
                dump: false,
                conversions: Vec::new(),
                base_texts,
                base_indices: Vec::new(),
                base_costs: Vec::new(),
                base_learned: Vec::new(),
                base_my_word: Vec::new(),
                session_weights: HashMap::new(),
                session_inject: Vec::new(),
            }));
            return;
        }
        if from_set_context {
            let eff_ctx = self.effective_lm_context();
            if !eff_ctx.is_empty() {
                self.want(Some(Job {
                    kind: JobKind::Prime,
                    rev: self.rev,
                    context: eff_ctx,
                    typed: String::new(),
                    reading: String::new(),
                    kana_len: 0,
                    touch: false,
                    pending_non_n: false,
                    katakana_mode: false,
                    dump: false,
                    conversions: Vec::new(),
                    base_texts: Vec::new(),
                    base_indices: Vec::new(),
                    base_costs: Vec::new(),
                    base_learned: Vec::new(),
                    base_my_word: Vec::new(),
                    session_weights: HashMap::new(),
                    session_inject: Vec::new(),
                }));
                return;
            }
        }

        self.want(None);
    }

    fn want(&mut self, job: Option<Job>) {
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        let asked = job.is_some();
        let kind = job.as_ref().map_or(JobKind::List, |j| j.kind);
        st.wanted = job;
        self.shared.rev_now.store(self.rev, AtomicOrd::Relaxed);
        if !asked {
            st.wait_from = None;
            return;
        }
        st.asked_rev = self.rev;
        st.asked_kind = kind;
        if st.wait_from.is_none() {
            st.wait_from = Some(Instant::now());
        }
        let before = self.shared.results.load(AtomicOrd::Relaxed);
        self.shared.wake.notify_all();
        if self.paths.synchronous {
            while !((st.result_rev == self.rev
                && self.shared.results.load(AtomicOrd::Relaxed) != before)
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

impl Engine for JapaneseModel {
    fn key(&mut self, k: &Key) -> bool {
        self.sync_applied();
        let plain = !k.release && (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        let was_conversion = self.base.as_bridge().is_some_and(|b| b.in_conversion());
        let was_alternate = self.base.as_engine_mut().alternate();

        if !k.release && was_conversion && self.conversion_pending() {
            let acts_on_conversion = matches!(
                k.sym,
                ks::RETURN
                    | ks::KP_ENTER
                    | ks::SPACE
                    | ks::KP_SPACE
                    | ks::HENKAN
                    | ks::HOME
                    | ks::END
                    | ks::KP_HOME
                    | ks::KP_END
                    | ks::LEFT
                    | ks::RIGHT
                    | ks::UP
                    | ks::DOWN
                    | ks::KP_LEFT
                    | ks::KP_RIGHT
                    | ks::KP_UP
                    | ks::KP_DOWN
                    | ks::TAB
                    | ks::KP_TAB
                    | ks::ISO_LEFT_TAB
                    | ks::PAGE_UP
                    | ks::PAGE_DOWN
                    | ks::KP_PAGE_UP
                    | ks::KP_PAGE_DOWN
            ) || (plain
                && ((k.sym > 0x20 && k.sym <= 0x7e)
                    || (ks::KP_0..=ks::KP_9).contains(&k.sym)));
            if acts_on_conversion {
                self.catch_up(c"SebType ja convert");
                self.sync_applied();
            }
        }

        if !self.base.has_bridge()
            && plain
            && self.base.as_engine_mut().composing()
            && (self.shown_rev != self.rev || !self.model_shown)
            && (k.sym == ks::SPACE || k.sym == ks::RETURN)
        {
            self.catch_up(c"SebType ja space");
        }

        let was_composing = self.base.as_engine_mut().composing();
        let taken = self.base.as_engine_mut().key(k);

        if !k.release && !taken && !was_composing && !self.paths.field_text && !is_modifier_key(k.sym)
        {
            let no_mod = (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
            if no_mod && k.sym == ks::BACK_SPACE {
                RecentContext::pop_last_utf8_char(&mut self.context);
                RecentContext::pop_last_utf8_char(&mut self.lm_context);
            } else if no_mod && (k.sym == ks::RETURN || k.sym == ks::KP_ENTER) {
                self.context.clear();
                self.lm_context.clear();
            } else if no_mod && (0x20..0x7f).contains(&k.sym) {
                let s = (k.sym as u8 as char).to_string();
                self.remember(&s);
            } else {
                self.context.clear();
                self.lm_context.clear();
            }
            let ctx = self.context.clone();
            self.base.as_engine_mut().set_context(&ctx, "", false);
        }

        if !k.release {
            let now_conversion = self.base.as_bridge().is_some_and(|b| b.in_conversion());
            let now_alternate = self.base.as_engine_mut().alternate();
            let forced_or_no_hist = self
                .base
                .as_bridge()
                .is_some_and(|b| b.is_forced_mode_transform() || b.is_no_history());
            let entered_conversion = !was_conversion && now_conversion && !forced_or_no_hist;
            let mode_changed_in_conversion =
                was_conversion && now_conversion && (was_alternate != now_alternate) && !forced_or_no_hist;
            self.changed(entered_conversion || mode_changed_in_conversion, is_touch, false);
            self.sync_applied();
            let refresh_list = match self.base.as_bridge() {
                None => true,
                Some(b) => b.is_touch() && !b.in_conversion(),
            };
            if was_alternate != now_alternate && refresh_list {
                let need = (self.base.as_engine_mut().page_size() * 2).max(30);
                self.list(need, false);
            }
        }
        taken
    }

    fn take_commit(&mut self) -> String {
        self.collect();
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        self.sync_applied();
        self.base.as_engine_mut().preedit()
    }

    fn aux(&mut self) -> String {
        self.sync_applied();
        self.base.as_engine_mut().aux()
    }

    fn composing(&mut self) -> bool {
        self.base.as_engine_mut().composing()
    }

    fn input(&mut self) -> String {
        self.base.as_engine_mut().input()
    }

    fn unfinished(&mut self) -> String {
        self.sync_applied();
        self.base.as_engine_mut().unfinished()
    }

    fn flush(&mut self) {
        self.sync_applied();
        if self.base.as_bridge().is_some_and(|b| b.in_conversion()) && self.conversion_pending() {
            self.catch_up(c"SebType ja flush");
            self.sync_applied();
        } else if !self.base.has_bridge()
            && self.base.as_engine_mut().composing()
            && (self.shown_rev != self.rev || !self.model_shown)
        {
            self.catch_up(c"SebType ja flush");
        }
        self.base.as_engine_mut().flush();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn flush_input(&mut self) {
        self.base.as_engine_mut().flush_input();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn clear(&mut self) {
        self.base.as_engine_mut().clear();
        if !self.paths.field_text {
            self.context.clear();
            self.lm_context.clear();
        }
        self.invalidate_shown();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn page_size(&mut self) -> i32 {
        self.base.as_engine_mut().page_size()
    }

    fn page(&mut self) -> Page {
        self.sync_applied();
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            return self.base.as_engine_mut().page();
        }
        let _ = self.candidate_at(0);
        let size = self.base.as_engine_mut().page_size().max(1);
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
        self.sync_applied();
        if index < 0 {
            return None;
        }
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            return self.base.as_engine_mut().candidate_at(index);
        }
        let cur_results = self.shared.results.load(AtomicOrd::Relaxed);
        if !self.paging
            && ((self.shown.len() as i32) <= index
                || self.shown_rev != self.rev
                || self.shown_result != cur_results)
        {
            let ps = self.base.as_engine_mut().page_size().max(1);
            self.list(index + 1 + ps, true);
        }
        self.shown.get(index as usize).map(|it| it.candidate.clone())
    }

    fn highlighted(&mut self) -> i32 {
        self.sync_applied();
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            return self.base.as_engine_mut().highlighted();
        }
        if self.model_shown && self.base.as_engine_mut().composing() {
            return self.highlight;
        }
        let h = self.base.as_engine_mut().highlighted();
        for (i, it) in self.shown.iter().enumerate() {
            if it.base_idx == h {
                return i as i32;
            }
        }
        h
    }

    fn select(&mut self, index_on_page: i32) {
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            self.changed(false, false, false);
            self.base.as_engine_mut().select(index_on_page);
            self.changed(false, false, false);
            return;
        }
        self.sync_applied();
        let size = self.base.as_engine_mut().page_size().max(1);
        let start = self.highlighted().max(0) / size * size;
        self.pick(start + index_on_page);
    }

    fn change_page(&mut self, next: bool) {
        self.sync_applied();
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            if self.base.as_bridge().unwrap().in_conversion() && self.conversion_pending() {
                self.catch_up(c"SebType ja convert");
                self.sync_applied();
            }
            self.base.as_engine_mut().change_page(next);
            self.changed(false, false, false);
            return;
        }
        pager::default_change_page(self, next);
    }

    fn select_at(&mut self, index: i32) {
        self.sync_applied();
        if let Some(b) = self.base.as_bridge() {
            let is_touch = b.is_touch();
            if !is_touch || b.in_conversion() {
                self.base.as_engine_mut().select_at(index);
                self.changed(false, is_touch, false);
                self.sync_applied();
                return;
            }
        }
        self.pick(index);
    }

    fn select_expanded(&mut self, index: i32) {
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            self.changed(false, false, false);
            self.base.as_engine_mut().select_expanded(index);
            self.changed(false, false, false);
            return;
        }
        self.select_at(index);
    }

    fn highlight_at(&mut self, index: i32) {
        if self.base.as_bridge().is_some_and(|b| !b.is_touch()) {
            self.changed(false, false, false);
            self.base.as_engine_mut().highlight_at(index);
            self.changed(false, false, false);
            return;
        }
        self.sync_applied();
        if self.model_shown && self.base.as_engine_mut().composing() {
            if self.candidate_at(index).is_some() {
                self.highlight = index;
            }
            return;
        }
        self.base.as_engine_mut().highlight_at(index);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn label(&mut self, index_on_page: i32) -> String {
        self.base.as_engine_mut().label(index_on_page)
    }

    fn latin(&mut self) -> bool {
        self.base.as_engine_mut().latin()
    }

    fn set_latin(&mut self, on: bool) {
        self.base.as_engine_mut().set_latin(on);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn shift_tap_switches(&mut self, sym: u32) -> bool {
        self.base.as_engine_mut().shift_tap_switches(sym)
    }

    fn alternate(&mut self) -> bool {
        self.base.as_engine_mut().alternate()
    }

    fn set_alternate(&mut self, on: bool) {
        let prev_alt = self.base.as_engine_mut().alternate();
        let prev_latin = self.base.as_engine_mut().latin();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.base.as_engine_mut().set_alternate(on);
        if prev_alt == self.base.as_engine_mut().alternate()
            && prev_latin == self.base.as_engine_mut().latin()
        {
            return;
        }
        let in_conv = self.base.as_bridge().is_some_and(|b| {
            b.in_conversion() && !b.is_forced_mode_transform() && !b.is_no_history()
        });
        self.changed(!is_touch && in_conv, is_touch, false);
        self.sync_applied();
        let refresh_list = match self.base.as_bridge() {
            None => true,
            Some(b) => b.is_touch() && !b.in_conversion(),
        };
        if refresh_list {
            let need = (self.base.as_engine_mut().page_size() * 2).max(30);
            self.list(need, false);
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        self.sync_applied();
        if self
            .base
            .as_bridge()
            .is_some_and(|b| !b.is_touch() || b.in_conversion())
        {
            return self.base.as_engine_mut().candidates(max);
        }
        self.list(max, true);
        let n = self.shown.len().min(max.max(0) as usize);
        self.shown[..n]
            .iter()
            .map(|it| it.candidate.clone())
            .collect()
    }

    fn try_typing(&mut self, text: &str, max: i32, field: Field) -> Vec<Candidate> {
        let res = self.base.as_engine_mut().try_typing(text, max, field);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
        res
    }

    fn set_field(&mut self, field: Field) {
        let prev_field = self.field;
        self.base.as_engine_mut().set_field(field);
        self.field = field;
        if field == Field::Password {
            self.context.clear();
            self.lm_context.clear();
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.result = WorkerResult::default();
            st.result_rev = u64::MAX;
        }
        if field != prev_field || field == Field::Password {
            self.invalidate_shown();
        }
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn set_keys(&mut self, keys: Keys, landscape: bool) {
        self.base.as_engine_mut().set_keys(keys, landscape);
        if self.keys != keys {
            self.keys = keys;
            let is_touch = self
                .base
                .as_bridge()
                .map_or(self.paths.field_text, |b| b.is_touch());
            self.changed(false, is_touch, false);
        }
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        let prev_context = self.context.clone();
        self.base
            .as_engine_mut()
            .set_context(before, after, selection);
        self.context = if self.field == Field::Password {
            String::new()
        } else {
            before.to_owned()
        };
        self.trim_context();
        self.lm_context = tail_utf8_chars(&self.context, LM_CONTEXT_CHARS);
        if self.field == Field::Password || self.context != prev_context {
            self.invalidate_shown();
        }
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, true);
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        self.base
            .as_engine_mut()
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
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.result = WorkerResult::default();
            st.result_rev = u64::MAX;
        }
        self.invalidate_shown();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn move_cursor(&mut self, chars: i32) {
        self.base.as_engine_mut().move_cursor(chars);
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn undo(&mut self) -> bool {
        self.sync_applied();
        let ok = self.base.as_engine_mut().undo();
        if ok {
            let is_touch = self
                .base
                .as_bridge()
                .map_or(self.paths.field_text, |b| b.is_touch());
            self.changed(false, is_touch, false);
        }
        ok
    }

    fn take_edit(&mut self) -> Edit {
        self.base.as_engine_mut().take_edit()
    }

    fn apply_settings(&mut self, settings: &Settings, learning: bool) {
        self.base.as_engine_mut().apply_settings(settings, learning);
        self.learning = learning;
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn forget(&mut self) {
        self.base.as_engine_mut().forget();
        self.context.clear();
        self.lm_context.clear();
        {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            st.result = WorkerResult::default();
            st.result_rev = u64::MAX;
        }
        self.invalidate_shown();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn forget_error(&self) -> String {
        self.base.as_engine().forget_error()
    }

    fn reload(&mut self) {
        self.base.as_engine_mut().reload();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn deploy(&mut self) {
        self.base.as_engine_mut().deploy();
        let is_touch = self
            .base
            .as_bridge()
            .map_or(self.paths.field_text, |b| b.is_touch());
        self.changed(false, is_touch, false);
    }

    fn save(&mut self) {
        self.base.as_engine_mut().save();
    }

    fn trim(&mut self) {
        self.base.as_engine_mut().trim();
        let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        if st.model && st.wanted.is_none() {
            st.trim_wanted = true;
            self.shared.wake.notify_one();
        }
    }

    fn warm(&mut self) {
        self.base.as_engine_mut().warm();
    }

    fn busy(&mut self) -> bool {
        self.base.as_engine_mut().busy()
    }

    fn available(&mut self) -> bool {
        if self.paths.require_model {
            let mut st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
            while st.loading {
                st = self
                    .shared
                    .done
                    .wait(st)
                    .unwrap_or_else(|e| e.into_inner());
            }
            if !st.model {
                return false;
            }
        }
        self.base.as_engine_mut().available()
    }

    fn updating(&mut self) -> bool {
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        WorkerShared::coming(&st, self.rev)
    }

    fn list_coming(&mut self) -> bool {
        let st = self.shared.mutex.lock().unwrap_or_else(|e| e.into_inner());
        WorkerShared::coming(&st, self.rev)
    }

    fn list_held(&mut self) -> Duration {
        let Some(until) = self.held_until else {
            return Duration::ZERO;
        };
        let now = Instant::now();
        if until <= now {
            return Duration::from_millis(1);
        }
        let rem = until - now;
        let ms = rem.as_millis() as u64 + u64::from(rem.subsec_nanos() % 1_000_000 != 0);
        Duration::from_millis(ms.max(1))
    }
}

/// Wraps a Japanese base engine with SebType's async/sync Japanese language model (`sebtype-lm`).
pub fn with_japanese_model<B: Into<JapaneseModelBase>>(
    base: B,
    paths: JapaneseModelPaths,
    ready: Option<ReadyCallback>,
) -> Box<JapaneseModel> {
    Box::new(JapaneseModel::new(base.into(), paths, ready))
}
