//! The Chinese harness (#259, #564, #870): types each item of a set into SebType's 中文
//! (`PinyinEngine` on `zh.dict`), one key at a time as a keyboard does, reading the candidates
//! after every key, and with a model (`ZhLm` or `with_chinese_model`) re-ranks them and predicts
//! next words. Apache-2.0, SebType.
//!
//!   zhbench DICT USER SET OUT [MODEL.sblm] [NAME=VALUE...]

use std::cmp::Ordering;
use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::process;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering as AtomicOrd};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sebtype_bench::{
    json_escape, json_float, peak_rss_kb, pop_utf8_chars, split_fields, unescape_newlines,
};
use sebtype_core::{
    keysym, Candidate, Core, Engine, Field, Key, KeyRect, Keys, Lang, Layout, Settings,
};
use sebtype_lm::zh_lm::{Profile, Text, ZhLm, PROFILE_NAMES};
use sebtype_pinyin::{
    make_pinyin, with_chinese_model, ChineseModelPaths, ChineseRankDump, PinyinPaths,
};

/// Standard Android portrait 1080×720 QWERTY layout matching `android/app/src/main/assets/layouts/letters.json`.
fn standard_portrait_layout() -> Layout {
    let mut keys = Vec::with_capacity(29);
    for (i, ch) in "qwertyuiop".bytes().enumerate() {
        keys.push(KeyRect {
            code: ch as u32,
            x: (i as i32) * 108,
            y: 0,
            width: 108,
            height: 180,
        });
    }
    for (i, ch) in "asdfghjkl".bytes().enumerate() {
        keys.push(KeyRect {
            code: ch as u32,
            x: 54 + (i as i32) * 108,
            y: 180,
            width: 108,
            height: 180,
        });
    }
    for (i, ch) in "zxcvbnm".bytes().enumerate() {
        keys.push(KeyRect {
            code: ch as u32,
            x: 162 + (i as i32) * 108,
            y: 360,
            width: 108,
            height: 180,
        });
    }
    keys.push(KeyRect {
        code: b',' as u32,
        x: 162,
        y: 540,
        width: 108,
        height: 180,
    });
    keys.push(KeyRect {
        code: b' ' as u32,
        x: 378,
        y: 540,
        width: 432,
        height: 180,
    });
    keys.push(KeyRect {
        code: b'.' as u32,
        x: 810,
        y: 540,
        width: 108,
        height: 180,
    });
    Layout {
        width: 1080,
        height: 720,
        keys,
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn uniform_01(state: &mut u64) -> f64 {
    let bits = splitmix64(state) >> 11;
    ((bits as f64) + 0.5) / ((1u64 << 53) as f64)
}

/// Deterministic seeded Gaussian tap `(x, y)` centered on `sym` with `sigma = 0.15` key widths.
fn synth_gaussian_tap(layout: &Layout, sym: u32, item: i32, key_idx: usize) -> (i32, i32) {
    let Some(rect) = layout.keys.iter().find(|k| k.code == sym) else {
        return (-1, -1);
    };
    let mut seed = ((item as u64).wrapping_mul(0x517c_c1b7_2722_0a95))
        ^ ((key_idx as u64).wrapping_mul(0x94d0_49bb_1331_11eb))
        ^ (sym as u64);
    let u1 = uniform_01(&mut seed).clamp(1e-12, 1.0 - 1e-12);
    let u2 = uniform_01(&mut seed);
    let mag = (-2.0 * u1.ln()).sqrt();
    let z0 = mag * (std::f64::consts::TAU * u2).cos();
    let z1 = mag * (std::f64::consts::TAU * u2).sin();
    let cx = rect.x as f64 + rect.width as f64 * 0.5;
    let cy = rect.y as f64 + rect.height as f64 * 0.5;
    let px = (cx + z0 * 0.15 * rect.width as f64)
        .clamp(rect.x as f64 + 4.0, (rect.x + rect.width) as f64 - 4.0);
    let py = (cy + z1 * 0.15 * rect.height as f64)
        .clamp(rect.y as f64 + 4.0, (rect.y + rect.height) as f64 - 4.0);
    (px.round() as i32, py.round() as i32)
}

fn parse_explicit_taps(note: &str) -> Option<Vec<(i32, i32)>> {
    let (_, rest) = note.split_once("taps=")?;
    let mut out = Vec::new();
    for tok in rest.split(';') {
        if tok.is_empty() {
            continue;
        }
        let Some((xs, ys)) = tok.split_once(',') else {
            break;
        };
        let (Ok(x), Ok(y)) = (xs.parse::<i32>(), ys.parse::<i32>()) else {
            break;
        };
        out.push((x, y));
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn preedit_syllables(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_ascii_alphabetic())
        .filter(|tok| !tok.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Teaches `(code, target)` into `Core`'s Chinese engine: calls `Engine::learn` AND performs a
/// real user commit of `code` -> `target` so UserStore learns the phrase even when the LM wrapper
/// does not forward `Engine::learn` directly.
fn teach_phrase_core(cs: &mut Core, code: &str, target: &str) {
    if cs.engine(Lang::Chinese).is_some_and(|e| e.composing()) {
        cs.clear();
    }
    let _ = cs.take_commit();
    if let Some(e) = cs.engine(Lang::Chinese) {
        e.learn(code, target);
    }
    if code.is_empty() || target.is_empty() {
        return;
    }
    cs.set_context("", "", false);
    for &b in code.as_bytes() {
        cs.key(&Key::press(b as u32, 0));
    }
    let _ = commit_target_core(cs, target);
    let _ = cs.take_commit();
    if cs.engine(Lang::Chinese).is_some_and(|e| e.composing()) {
        cs.clear();
    }
}

fn to_nine_key_digits(s: &str) -> String {
    const MAP: &[u8; 26] = b"22233344455566677778889999";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_lowercase() {
            out.push(MAP[(b - b'a') as usize] as char);
        } else if b.is_ascii_uppercase() {
            out.push(MAP[(b - b'A') as usize] as char);
        } else {
            out.push(b as char);
        }
    }
    out
}

struct Options {
    rerank: usize,
    rank_weight: f32,
    generate: usize,
    generated_rank: f32,
    plain: f32,
    own_plain: f32,
    plain_top: usize,
    page_size: i32,
    dump: i32,
    profile: i32,
    threads: i32,
    polling: i32,
    core: i32,
    fix: i32,
    score_count: i32,
    max_gen_syllables: i32,
    core_dump: i32,
    dump_rerank: i32,
    engine: String,
    dict: String,
    touch: i32,
    engine_page_size: i32,
    cand_limit: i32,
    fuzzy_mask: i32,
    nine_key: i32,
    session: i32,
    pc_mode: i32,
    phone_touch: i32,
    interactive: i32,
    traditional: i32,
    async_burst_ms: u64,
    generate_set: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            rerank: 4,
            rank_weight: 1.0,
            generate: 0,
            generated_rank: 8.0,
            plain: 0.0,
            own_plain: 0.0,
            plain_top: 3,
            page_size: 6,
            dump: 0,
            profile: 0,
            threads: 1,
            polling: 1,
            core: 0,
            fix: 0,
            score_count: 0,
            max_gen_syllables: 0,
            core_dump: 0,
            dump_rerank: 10,
            engine: "pinyin".to_owned(),
            dict: String::new(),
            touch: 1,
            engine_page_size: 6,
            cand_limit: 33,
            fuzzy_mask: 0,
            nine_key: 0,
            session: 0,
            pc_mode: 0,
            phone_touch: 0,
            interactive: 0,
            traditional: 0,
            async_burst_ms: 0,
            generate_set: false,
        }
    }
}

struct Scored {
    rime: Vec<String>,
    log_prob: Vec<f32>,
    generated: Vec<Text>,
}

struct SessionNote {
    session_id: String,
    action: String,
    learn_code: String,
    send: bool,
}

impl Default for SessionNote {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            action: "verify".to_owned(),
            learn_code: String::new(),
            send: true,
        }
    }
}

fn parse_session_note(note: &str) -> SessionNote {
    let mut sn = SessionNote::default();
    if note.is_empty() {
        return sn;
    }
    for tok in note.split(';') {
        if let Some(rest) = tok.strip_prefix("s=") {
            sn.session_id = rest.to_owned();
        } else if let Some(rest) = tok.strip_prefix("send=") {
            sn.send = rest != "0";
        } else if let Some(act) = tok.strip_prefix("action=") {
            if let Some(code) = act.strip_prefix("learn:") {
                sn.action = "learn".to_owned();
                sn.learn_code = code.to_owned();
            } else {
                sn.action = act.to_owned();
            }
        }
    }
    sn
}

fn cand_tag(c: &Candidate) -> String {
    let mut t = String::new();
    if c.learned {
        t.push('L');
    }
    if c.sentence {
        t.push('S');
    }
    if c.partial {
        t.push('P');
    }
    if t.is_empty() {
        "W".to_owned()
    } else {
        t
    }
}

fn write_core_dump(out: &mut dyn Write, item: i32, d: &ChineseRankDump) {
    let _ = write!(
        out,
        "{{\"item\":{},\"ranked\":{},\"alone\":{},\"word\":{},\"syllables\":{},\"letters\":{},\"page_size\":{},\"score_count\":{},\"beam\":{},\"max_gen_syllables\":{},\"traditional\":{},\"rime\":[",
        item,
        d.ranked,
        d.alone,
        d.word,
        d.syllables,
        d.letters,
        d.page_size,
        d.score_count,
        d.beam,
        d.max_gen_syllables,
        d.traditional,
    );
    for (i, r) in d.rime.iter().enumerate() {
        if i > 0 {
            let _ = write!(out, ",");
        }
        let _ = write!(
            out,
            "{{\"index\":{},\"text\":{}",
            r.index,
            json_escape(&r.text)
        );
        if r.simplified != r.text {
            let _ = write!(out, ",\"simplified\":{}", json_escape(&r.simplified));
        }
        let _ = write!(
            out,
            ",\"whole\":{},\"learned\":{},\"sentence\":{},\"scored\":{}",
            r.whole, r.learned, r.sentence, r.scored
        );
        if r.scored {
            let _ = write!(
                out,
                ",\"cond\":{},\"plain\":{}",
                json_float(r.cond),
                json_float(r.plain)
            );
        }
        let _ = write!(out, "}}");
    }
    let _ = write!(out, "],\"generated\":[");
    for (i, g) in d.generated.iter().enumerate() {
        if i > 0 {
            let _ = write!(out, ",");
        }
        let _ = write!(
            out,
            "{{\"index\":{},\"text\":{}",
            g.index,
            json_escape(&g.text)
        );
        if g.simplified != g.text {
            let _ = write!(out, ",\"simplified\":{}", json_escape(&g.simplified));
        }
        let _ = write!(
            out,
            ",\"cond\":{},\"plain\":{},\"edits\":{},\"leaves_out\":{},\"misread\":{}}}",
            json_float(g.cond),
            json_float(g.plain),
            g.edits,
            g.leaves_out,
            g.misread
        );
    }
    let _ = write!(out, "],\"fix\":");
    match &d.fix {
        None => {
            let _ = writeln!(out, "null}}");
        }
        Some(f) => {
            let _ = write!(out, "{{\"text\":{}", json_escape(&f.text));
            if f.simplified != f.text {
                let _ = write!(out, ",\"simplified\":{}", json_escape(&f.simplified));
            }
            let _ = write!(
                out,
                ",\"edits\":{},\"leaves_out\":{},\"scored\":{}",
                f.edits, f.leaves_out, f.scored
            );
            if f.scored {
                let _ = write!(
                    out,
                    ",\"cond\":{},\"plain\":{}",
                    json_float(f.cond),
                    json_float(f.plain)
                );
            }
            let _ = writeln!(out, "}}}}");
        }
    }
}

fn commit_target_core(core_session: &mut Core, target: &str) -> String {
    let composing = core_session
        .engine(Lang::Chinese)
        .is_some_and(|e| e.composing());
    if !composing || target.is_empty() {
        if let Some(e) = core_session.engine(Lang::Chinese) {
            if e.composing() {
                e.clear();
            }
        }
        return String::new();
    }
    let mut committed = String::new();
    let cands = core_session.candidates(120);
    for (i, c) in cands.iter().enumerate() {
        if c.text == target {
            core_session.select_candidate(i as i32);
            committed.push_str(&core_session.take_commit());
            if let Some(e) = core_session.engine(Lang::Chinese) {
                if e.composing() {
                    e.clear();
                }
            }
            return committed;
        }
    }
    let mut rem = target.to_owned();
    for _ in 0..32 {
        let composing = core_session
            .engine(Lang::Chinese)
            .is_some_and(|e| e.composing());
        if !composing || rem.is_empty() {
            break;
        }
        let cands = core_session.candidates(200);
        let mut best_idx: i32 = -1;
        let mut best_len: usize = 0;
        for (i, c) in cands.iter().enumerate() {
            if !c.text.is_empty() && c.text.len() > best_len && rem.starts_with(&c.text) {
                best_idx = i as i32;
                best_len = c.text.len();
            }
        }
        if best_idx < 0 {
            break;
        }
        core_session.select_candidate(best_idx);
        committed.push_str(&core_session.take_commit());
        rem.drain(..best_len);
    }
    committed.push_str(&core_session.take_commit());
    if let Some(e) = core_session.engine(Lang::Chinese) {
        if e.composing() {
            e.clear();
        }
    }
    committed
}

fn rerank(
    model: &mut ZhLm,
    opt: &Options,
    context: &str,
    typed: &str,
    list: Vec<String>,
    capture_scored: bool,
) -> Result<(Vec<String>, Option<Scored>), String> {
    let k = opt.rerank.min(list.len());
    let mut pool: Vec<String> = list[..k].to_vec();
    let mut prior: Vec<f32> = (0..k)
        .map(|i| -opt.rank_weight * (i as f32).ln_1p())
        .collect();
    if pool.is_empty() && opt.generate == 0 {
        return Ok((list, None));
    }
    let mut lp = model.score(context, typed, &pool)?;
    let generated = if opt.generate > 0 {
        model.generate(context, typed, opt.generate, typed.len())?
    } else {
        Vec::new()
    };
    let scored = if capture_scored {
        Some(Scored {
            rime: pool.clone(),
            log_prob: lp.clone(),
            generated: generated.clone(),
        })
    } else {
        None
    };
    for g in &generated {
        if !pool.iter().any(|p| p == &g.text) {
            pool.push(g.text.clone());
            prior.push(-opt.rank_weight * opt.generated_rank.ln_1p());
            lp.push(g.log_prob);
        }
    }
    if pool.is_empty() {
        return Ok((list, scored));
    }
    let mut order: Vec<usize> = (0..pool.len()).collect();
    order.sort_by(|&a, &b| {
        let sa = lp[a] + prior[a];
        let sb = lp[b] + prior[b];
        if sa > sb {
            Ordering::Less
        } else if sb > sa {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    });
    if opt.plain != 0.0 || opt.own_plain != 0.0 {
        let head = order.len().min(opt.plain_top);
        let best: Vec<String> = order[..head].iter().map(|&i| pool[i].clone()).collect();
        let p = model.plain(context, &best)?;
        for (j, &plp) in p.iter().enumerate() {
            let idx = order[j];
            lp[idx] += if idx < k { opt.plain } else { opt.own_plain } * plp;
        }
        order[..head].sort_by(|&a, &b| {
            let sa = lp[a] + prior[a];
            let sb = lp[b] + prior[b];
            if sa > sb {
                Ordering::Less
            } else if sb > sa {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        });
    }
    let mut out = Vec::with_capacity(list.len() + generated.len());
    for i in order {
        out.push(pool[i].clone());
    }
    for text in list.into_iter().skip(k) {
        if !out.iter().any(|x| x == &text) {
            out.push(text);
        }
    }
    Ok((out, scored))
}

enum Runner {
    Direct(Box<dyn Engine>),
    Session(Box<Core>),
}

impl Runner {
    fn composing(&mut self) -> bool {
        match self {
            Runner::Direct(e) => e.composing(),
            Runner::Session(c) => c.engine(Lang::Chinese).is_some_and(|e| e.composing()),
        }
    }
    fn clear(&mut self) {
        match self {
            Runner::Direct(e) => e.clear(),
            Runner::Session(c) => {
                if let Some(e) = c.engine(Lang::Chinese) {
                    e.clear();
                }
            }
        }
    }
    fn set_context(&mut self, before: &str) {
        match self {
            Runner::Direct(e) => e.set_context(before, "", false),
            Runner::Session(c) => c.set_context(before, "", false),
        }
    }
    fn key(&mut self, k: &Key) {
        match self {
            Runner::Direct(e) => {
                e.key(k);
            }
            Runner::Session(c) => {
                c.key(k);
            }
        }
    }
    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        match self {
            Runner::Direct(e) => e.candidates(max),
            Runner::Session(c) => c.candidates(max),
        }
    }
    fn corrections(&mut self, letters: &str, max: i32) -> Vec<Candidate> {
        match self {
            Runner::Direct(e) => e.corrections(letters, max),
            Runner::Session(c) => c
                .engine(Lang::Chinese)
                .map_or_else(Vec::new, |e| e.corrections(letters, max)),
        }
    }
    fn take_commit(&mut self) -> String {
        match self {
            Runner::Direct(e) => e.take_commit(),
            Runner::Session(c) => c.take_commit(),
        }
    }
    fn list_coming(&mut self) -> bool {
        match self {
            Runner::Direct(e) => e.list_coming(),
            Runner::Session(c) => c.engine(Lang::Chinese).is_some_and(|e| e.list_coming()),
        }
    }
    fn list_held(&mut self) -> Duration {
        match self {
            Runner::Direct(e) => e.list_held(),
            Runner::Session(c) => c
                .engine(Lang::Chinese)
                .map_or(Duration::ZERO, |e| e.list_held()),
        }
    }
    fn update(&mut self) {
        match self {
            Runner::Direct(e) => e.update(),
            Runner::Session(c) => {
                if let Some(e) = c.engine(Lang::Chinese) {
                    e.update();
                }
            }
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 5 {
        eprintln!("usage: zhbench DICT USER SET OUT [MODEL.sblm] [NAME=VALUE...]");
        process::exit(2);
    }
    let mut opt = Options::default();
    let mut model_path = String::new();
    let mut opt_start = 5usize;
    if args.len() > 5 {
        let a5 = &args[5];
        if a5.ends_with(".sblm") || !a5.contains('=') {
            if !a5.is_empty() && a5 != "-" {
                model_path = a5.clone();
            }
            opt_start = 6;
        }
    }
    for arg in &args[opt_start..] {
        let Some((key, val)) = arg.split_once('=') else {
            eprintln!("bad option {arg}");
            process::exit(2);
        };
        if key.is_empty() {
            eprintln!("bad option {arg}");
            process::exit(2);
        }
        let parse_f32 = |v: &str| -> f32 {
            v.parse().unwrap_or_else(|_| {
                eprintln!("bad option {arg}");
                process::exit(2);
            })
        };
        let parse_i32 = |v: &str| -> i32 {
            v.parse().unwrap_or_else(|_| {
                eprintln!("bad option {arg}");
                process::exit(2);
            })
        };
        match key {
            "engine" => opt.engine = val.to_owned(),
            "dict" => opt.dict = val.to_owned(),
            "rankWeight" => opt.rank_weight = parse_f32(val),
            "generatedRank" => opt.generated_rank = parse_f32(val),
            "plain" => opt.plain = parse_f32(val),
            "ownPlain" => opt.own_plain = parse_f32(val),
            "rerank" => opt.rerank = parse_i32(val).max(0) as usize,
            "generate" => {
                opt.generate = parse_i32(val).max(0) as usize;
                opt.generate_set = true;
            }
            "dump" => opt.dump = parse_i32(val),
            "profile" => opt.profile = parse_i32(val),
            "threads" => opt.threads = parse_i32(val),
            "polling" => opt.polling = parse_i32(val),
            "core" => opt.core = parse_i32(val),
            "fix" => opt.fix = parse_i32(val),
            "plainTop" => opt.plain_top = parse_i32(val).max(0) as usize,
            "scoreCount" => opt.score_count = parse_i32(val),
            "maxGenSyllables" => opt.max_gen_syllables = parse_i32(val),
            "coreDump" => opt.core_dump = parse_i32(val),
            "dumpRerank" => opt.dump_rerank = parse_i32(val),
            "touch" => opt.touch = parse_i32(val),
            "enginePageSize" => opt.engine_page_size = parse_i32(val),
            "candLimit" => opt.cand_limit = parse_i32(val).max(6),
            "fuzzyMask" => opt.fuzzy_mask = parse_i32(val),
            "nineKey" => opt.nine_key = parse_i32(val),
            "session" => opt.session = parse_i32(val),
            "pcMode" => opt.pc_mode = parse_i32(val),
            "phoneTouch" => opt.phone_touch = parse_i32(val),
            "interactive" => opt.interactive = parse_i32(val),
            "traditional" => opt.traditional = parse_i32(val),
            "asyncBurstMs" => opt.async_burst_ms = parse_i32(val).max(0) as u64,
            _ => {
                eprintln!("unknown option {key}");
                process::exit(2);
            }
        }
    }
    if opt.pc_mode != 0 {
        opt.touch = 0;
        opt.engine_page_size = 6;
        opt.page_size = 6;
    }
    if opt.engine != "pinyin" {
        eprintln!("unknown engine {} (only pinyin is supported)", opt.engine);
        process::exit(2);
    }

    let dict_path = if opt.dict.is_empty() {
        args[1].clone()
    } else {
        opt.dict.clone()
    };
    if dict_path.is_empty() {
        eprintln!("zhbench requires a zh.dict path");
        process::exit(2);
    }

    // Pin clock to UTC epoch 1735689600 (2025-01-01T00:00:00Z) before spawning any threads (incl.
    // ZhLm worker pool) so run1 vs run2 is strictly 0-diff reproducible and date shortcuts agree
    // with UserStore timestamps when a caller overrides SEBTYPE_FIXED_NOW or SEBTYPE_PINYIN_FIXED_TIME.
    if env::var_os("TZ").is_none() {
        env::set_var("TZ", "UTC");
    }
    let fixed_now = env::var_os("SEBTYPE_FIXED_NOW");
    let fixed_pinyin = env::var_os("SEBTYPE_PINYIN_FIXED_TIME");
    match (fixed_now, fixed_pinyin) {
        (Some(now), None) => env::set_var("SEBTYPE_PINYIN_FIXED_TIME", now),
        (None, Some(py)) => env::set_var("SEBTYPE_FIXED_NOW", py),
        (None, None) => {
            env::set_var("SEBTYPE_PINYIN_FIXED_TIME", "1735689600");
            env::set_var("SEBTYPE_FIXED_NOW", "1735689600");
        }
        (Some(_), Some(_)) => {}
    }

    let core = !model_path.is_empty() && opt.core != 0;
    let mut model = if !model_path.is_empty() && !core {
        match ZhLm::open(&model_path, opt.threads.max(1) as usize, true, 0, 0) {
            Ok(m) => Some(m),
            Err(e) => {
                eprintln!("{e}");
                process::exit(1);
            }
        }
    } else {
        None
    };

    let dump_file: Option<Arc<Mutex<BufWriter<File>>>> =
        if (core && opt.core_dump != 0) || (!core && opt.dump != 0) {
            let p = format!("{}.dump", args[4]);
            match File::create(&p) {
                Ok(f) => Some(Arc::new(Mutex::new(BufWriter::new(f)))),
                Err(e) => {
                    eprintln!("failed to open dump {p}: {e}");
                    process::exit(1);
                }
            }
        } else {
            None
        };
    let dump_now = Arc::new(AtomicBool::new(false));
    let current_item = Arc::new(AtomicI32::new(-1));

    let pp = PinyinPaths {
        dict_file: dict_path.clone(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: args[2].clone(),
        touch: opt.touch != 0,
    };
    let mut engine = make_pinyin(&pp);
    if !engine.available() {
        eprintln!("failed to open pinyin dict {dict_path}");
        process::exit(1);
    }
    let s = Settings {
        page_size: opt.engine_page_size,
        fuzzy_pinyin: opt.fuzzy_mask as u16,
        traditional: if opt.traditional != 0 {
            Some(true)
        } else {
            None
        },
        ..Settings::default()
    };
    engine.apply_settings(&s, true);

    let portrait_layout = standard_portrait_layout();
    if opt.phone_touch != 0 {
        engine.set_layout(&portrait_layout);
    }

    if core {
        let mut zh = ChineseModelPaths {
            model: model_path.clone(),
            threads: opt.threads.max(1) as usize,
            synchronous: opt.async_burst_ms == 0,
            next_words: opt.pc_mode == 0,
            field_text: opt.pc_mode == 0,
            polling: opt.polling != 0,
            ..ChineseModelPaths::default()
        };
        if opt.generate_set {
            zh.beam = if opt.generate > 0 {
                opt.generate as i32
            } else {
                -1
            };
        }
        if opt.score_count > 0 {
            zh.score_count = opt.score_count;
        }
        if opt.max_gen_syllables > 0 {
            zh.max_gen_syllables = opt.max_gen_syllables;
        }
        if opt.core_dump != 0 {
            zh.dump_score_count = opt.dump_rerank.max(opt.rerank as i32).max(opt.score_count);
            let dn = Arc::clone(&dump_now);
            zh.dump_active = Some(Box::new(move || dn.load(AtomicOrd::Relaxed)));
            if let Some(df) = dump_file.clone() {
                let ci = Arc::clone(&current_item);
                zh.on_dump = Some(Arc::new(move |d: &ChineseRankDump| {
                    if let Ok(mut w) = df.lock() {
                        write_core_dump(&mut *w, ci.load(AtomicOrd::Relaxed), d);
                    }
                }));
            }
        }
        engine = with_chinese_model(engine, zh, None);
    }
    if opt.nine_key != 0 {
        engine.set_keys(Keys::NineKey, false);
    }

    let use_core_runner = opt.session != 0 || opt.phone_touch != 0 || opt.interactive != 0;
    let mut runner = if use_core_runner {
        let mut cs = s.clone();
        cs.languages = vec![Lang::Chinese];
        cs.learning = opt.session != 0 || opt.interactive != 0;
        let mut eng_slot = Some(engine);
        let mut core_session = Core::with_default_clock(
            Box::new(move |lang| {
                if lang == Lang::Chinese {
                    eng_slot.take()
                } else {
                    None
                }
            }),
            cs,
        );
        core_session.set_field(Field::Text, opt.session != 0 || opt.interactive != 0);
        core_session.set_scope("", false);
        if opt.phone_touch != 0 || opt.interactive != 0 {
            core_session.set_layout(portrait_layout.clone());
        }
        if opt.nine_key != 0 {
            core_session.set_keys(Keys::NineKey, false);
        }
        if !core_session
            .engine(Lang::Chinese)
            .is_some_and(|e| e.available())
        {
            eprintln!("failed to initialize Core Chinese session");
            process::exit(1);
        }
        Runner::Session(Box::new(core_session))
    } else {
        Runner::Direct(engine)
    };

    let in_file = match File::open(&args[3]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("failed to open set {}: {e}", args[3]);
            process::exit(1);
        }
    };
    let mut out = BufWriter::new(File::create(&args[4]).unwrap_or_else(|e| {
        eprintln!("failed to open out {}: {e}", args[4]);
        process::exit(1);
    }));
    let mut keys_out = BufWriter::new(File::create(format!("{}.keys", args[4])).unwrap_or_else(
        |e| {
            eprintln!("failed to open {}.keys: {e}", args[4]);
            process::exit(1);
        },
    ));
    let mut prof: Option<BufWriter<File>> = if opt.profile != 0 && model.is_some() {
        let mut w = BufWriter::new(
            File::create(format!("{}.prof", args[4])).unwrap_or_else(|e| {
                eprintln!("failed to open {}.prof: {e}", args[4]);
                process::exit(1);
            }),
        );
        let _ = write!(w, "letters\trime");
        for name in PROFILE_NAMES {
            let _ = write!(w, "\t{name}");
        }
        let _ = writeln!(w, "\tdecodes\ttokens");
        Some(w)
    } else {
        None
    };

    let async_sidecar_path = format!("{}.async.json", args[4]);
    if opt.async_burst_ms == 0 {
        let _ = std::fs::remove_file(&async_sidecar_path);
    }

    let mut item: i32 = -1;
    let mut prev_session = String::new();
    let mut session_failed = false;
    let mut setup_failures = 0usize;
    let mut async_keys_total = 0usize;
    let mut async_keys_held = 0usize;
    let mut async_catchup_ms: Vec<f64> = Vec::new();
    let mut async_items_total = 0usize;
    let mut async_top1_ok = 0usize;

    for line_res in BufReader::new(in_file).lines() {
        let line = line_res.unwrap_or_else(|e| {
            eprintln!("read error: {e}");
            process::exit(1);
        });
        let f = split_fields(&line, '\t');
        if f.len() < 3 {
            continue;
        }
        let context = unescape_newlines(&f[0]);
        let keys = &f[1];
        let target = &f[2];
        let note = if f.len() > 3 { f[3].as_str() } else { "" };
        item += 1;

        if opt.interactive != 0 {
            if let Runner::Session(ref mut cs) = runner {
                let sn = parse_session_note(note);
                if !sn.session_id.is_empty() && sn.session_id != prev_session {
                    cs.forget();
                    cs.set_alternate(false);
                    prev_session = sn.session_id.clone();
                }
                if cs.engine(Lang::Chinese).is_some_and(|e| e.composing()) {
                    cs.clear();
                }
                let _ = cs.take_commit();
                cs.set_context(&context, "", false);
                current_item.store(item, AtomicOrd::Relaxed);

                let mut committed = String::new();
                // Measure real progressive typing instability:
                // - `top1_churn`: leading top-1 candidate chars `[..k-1]` change as letters are appended
                // - `seg_churn`: completed preedit pinyin syllables `[..m-1]` re-segment on the next key
                let mut top1_churn = 0usize;
                let mut seg_churn = 0usize;
                let mut prev_top1: Vec<char> = Vec::new();
                let mut prev_syls: Vec<String> = Vec::new();
                let mut had_commit_cmd = false;
                let mut pick_miss: Option<String> = None;

                for cmd in keys.split(';').filter(|s| !s.is_empty()) {
                    if let Some(word) = cmd.strip_prefix("type:") {
                        for &b in word.as_bytes() {
                            let k0 = Instant::now();
                            let k = Key::press(b as u32, 0);
                            cs.key(&k);
                            let cands = cs.candidates(opt.page_size);
                            let cur_top1: Vec<char> = cands
                                .first()
                                .map(|c| c.text.chars().collect())
                                .unwrap_or_default();
                            if prev_top1.len() >= 2 {
                                let stable = prev_top1.len() - 1;
                                if cur_top1.len() < stable
                                    || cur_top1[..stable] != prev_top1[..stable]
                                {
                                    top1_churn += 1;
                                }
                            }
                            prev_top1 = cur_top1;
                            let cur_syls = preedit_syllables(&cs.preedit().text());
                            if prev_syls.len() >= 2 {
                                let stable = prev_syls.len() - 1;
                                if cur_syls.len() < stable
                                    || cur_syls[..stable] != prev_syls[..stable]
                                {
                                    seg_churn += 1;
                                }
                            }
                            prev_syls = cur_syls;
                            let _ = writeln!(keys_out, "{}", k0.elapsed().as_secs_f64() * 1e6);
                        }
                    } else if let Some(idx_s) = cmd.strip_prefix("pick:") {
                        if let Ok(idx) = idx_s.parse::<i32>() {
                            cs.select_candidate(idx);
                            committed.push_str(&cs.take_commit());
                            prev_top1.clear();
                            prev_syls.clear();
                            had_commit_cmd = true;
                        }
                    } else if let Some(ptxt) = cmd.strip_prefix("pick_text:") {
                        let cands = cs.candidates(opt.cand_limit);
                        if let Some(pos) = cands.iter().position(|c| c.text == ptxt) {
                            cs.select_candidate(pos as i32);
                            committed.push_str(&cs.take_commit());
                            prev_top1.clear();
                            prev_syls.clear();
                            had_commit_cmd = true;
                        } else {
                            pick_miss = Some(ptxt.to_owned());
                            break;
                        }
                    } else if let Some(bs_s) = cmd.strip_prefix("bs:") {
                        let n_bs = bs_s.parse::<usize>().unwrap_or(1);
                        for _ in 0..n_bs {
                            cs.key(&Key::press(keysym::BACK_SPACE, 0));
                            let _ = cs.candidates(opt.page_size);
                        }
                        prev_top1.clear();
                        prev_syls.clear();
                    } else if cmd == "space" {
                        cs.key(&Key::press(keysym::SPACE, 0));
                        committed.push_str(&cs.take_commit());
                        prev_top1.clear();
                        prev_syls.clear();
                        had_commit_cmd = true;
                    } else if let Some(pair) = cmd.strip_prefix("learn:") {
                        if let Some((code, text)) = pair.split_once('=') {
                            teach_phrase_core(cs, code, text);
                            cs.set_context(&context, "", false);
                        }
                    } else if cmd == "trad:1" {
                        cs.set_alternate(true);
                    } else if cmd == "trad:0" {
                        cs.set_alternate(false);
                    } else if cmd == "forget" {
                        cs.forget();
                    }
                }

                let churn = top1_churn + seg_churn;
                let (out_rank, top) = if let Some(missed) = pick_miss {
                    (-2, format!("PICK_TEXT_MISS:{missed}"))
                } else if had_commit_cmd {
                    let r = if committed == *target { 0 } else { -1 };
                    (r, committed.clone())
                } else {
                    let cands = cs.candidates(opt.cand_limit);
                    let r = cands
                        .iter()
                        .position(|c| c.text == *target)
                        .map(|i| i as i32)
                        .unwrap_or(-1);
                    let top_s = cands
                        .iter()
                        .take(6)
                        .map(|c| c.text.as_str())
                        .collect::<Vec<_>>()
                        .join("|");
                    (r, top_s)
                };
                if cs.engine(Lang::Chinese).is_some_and(|e| e.composing()) {
                    cs.clear();
                }
                let _ = writeln!(
                    out,
                    "{out_rank}\t{keys}\t{target}\t{top}\tchurn={churn};top1_churn={top1_churn};seg_churn={seg_churn}"
                );
            }
            continue;
        }

        let mut sn = SessionNote::default();
        if opt.session != 0 {
            if let Runner::Session(ref mut cs) = runner {
                sn = parse_session_note(note);
                let is_multi_turn = matches!(
                    sn.action.as_str(),
                    "turn_commit" | "verify_turn" | "verify_entity"
                );
                if is_multi_turn && cs.active_scope().is_empty() {
                    cs.set_scope("test.app", true);
                }
                if !sn.session_id.is_empty() && sn.session_id != prev_session {
                    cs.forget();
                    prev_session = sn.session_id.clone();
                    session_failed = false;
                }
                if session_failed
                    && matches!(
                        sn.action.as_str(),
                        "verify_turn" | "verify_entity" | "forget" | "turn_commit"
                    )
                {
                    let _ = writeln!(out, "-2\t{keys}\t{target}\t\t");
                    continue;
                }
                if sn.action == "forget" {
                    cs.forget();
                    if keys.is_empty() {
                        let _ = writeln!(out, "-1\t{keys}\t{target}\t\t");
                        continue;
                    }
                } else if sn.action == "learn" {
                    if !sn.learn_code.is_empty() {
                        teach_phrase_core(cs, &sn.learn_code, target);
                    } else if cs.engine(Lang::Chinese).is_some_and(|e| e.composing()) {
                        cs.clear();
                    }
                    if keys.is_empty() {
                        let _ = writeln!(out, "-1\t{keys}\t{target}\t\t");
                        continue;
                    }
                }
            }
        }

        let typed_keys = if opt.nine_key != 0 && !keys.is_empty() {
            to_nine_key_digits(keys)
        } else {
            keys.clone()
        };
        let explicit_taps = if opt.phone_touch != 0 {
            parse_explicit_taps(note)
        } else {
            None
        };
        if opt.session != 0 {
            if runner.composing() {
                runner.clear();
            }
        } else {
            runner.clear();
        }

        let mut list: Vec<String> = Vec::new();
        let mut tag_list: Vec<String> = Vec::new();
        let mut async_override_rank: Option<i32> = None;

        if core {
            let before = if typed_keys.is_empty() {
                pop_utf8_chars(&context, 2)
            } else {
                context.clone()
            };
            runner.set_context(&before);
            let t0 = Instant::now();
            if typed_keys.is_empty() {
                runner.set_context(&context);
            }
            current_item.store(item, AtomicOrd::Relaxed);
            let bytes = typed_keys.as_bytes();
            let burst_start = Instant::now();
            for (i, &b) in bytes.iter().enumerate() {
                if opt.async_burst_ms > 0 && i > 0 {
                    let target_at =
                        burst_start + Duration::from_millis((i as u64) * opt.async_burst_ms);
                    while Instant::now() < target_at {
                        runner.update();
                        let rem = target_at.saturating_duration_since(Instant::now());
                        thread::sleep(rem.min(Duration::from_millis(2)));
                    }
                }
                let k0 = Instant::now();
                let mut k = Key::press(b as u32, 0);
                if opt.phone_touch != 0 {
                    let (tx, ty) = explicit_taps
                        .as_ref()
                        .and_then(|v| v.get(i).copied())
                        .unwrap_or_else(|| synth_gaussian_tap(&portrait_layout, b as u32, item, i));
                    k.x = tx;
                    k.y = ty;
                }
                dump_now.store(
                    opt.core_dump != 0 && i + 1 == bytes.len(),
                    AtomicOrd::Relaxed,
                );
                runner.key(&k);
                dump_now.store(false, AtomicOrd::Relaxed);
                let _ = runner.candidates(opt.page_size);
                // Log pure key-processing latency (separate from artificial async cadence sleep).
                let _ = writeln!(keys_out, "{}", k0.elapsed().as_secs_f64() * 1e6);
                if opt.async_burst_ms > 0 {
                    async_keys_total += 1;
                    let next_deadline =
                        burst_start + Duration::from_millis(((i + 1) as u64) * opt.async_burst_ms);
                    let visible_hold_at = Instant::now() + Duration::from_millis(16);
                    let mut visibly_held = false;
                    while Instant::now() < next_deadline {
                        runner.update();
                        if Instant::now() >= visible_hold_at
                            && (runner.list_held() > Duration::ZERO || runner.list_coming())
                        {
                            visibly_held = true;
                        }
                        let rem = next_deadline.saturating_duration_since(Instant::now());
                        thread::sleep(rem.min(Duration::from_millis(2)));
                    }
                    runner.update();
                    if visibly_held || runner.list_coming() {
                        async_keys_held += 1;
                    }
                }
            }
            if opt.async_burst_ms > 0 && !typed_keys.is_empty() {
                let sp0 = Instant::now();
                runner.key(&Key::press(keysym::SPACE, 0));
                let cu_ms = sp0.elapsed().as_secs_f64() * 1e3;
                async_catchup_ms.push(cu_ms);
                let committed = runner.take_commit();
                async_items_total += 1;
                if committed == *target {
                    async_top1_ok += 1;
                    async_override_rank = Some(0);
                } else {
                    async_override_rank = Some(-1);
                }
                list.push(committed);
                tag_list.push("A".to_owned());
            } else {
                let cand_objs = runner.candidates(opt.cand_limit);
                list = cand_objs.iter().map(|c| c.text.clone()).collect();
                tag_list = cand_objs.iter().map(cand_tag).collect();
            }
            if typed_keys.is_empty() {
                let _ = writeln!(keys_out, "{}", t0.elapsed().as_secs_f64() * 1e6);
            }
        } else {
            if let Some(ref mut m) = model {
                let before = if typed_keys.is_empty() {
                    pop_utf8_chars(&context, 2)
                } else {
                    context.clone()
                };
                if let Err(e) = m.prime(&before) {
                    eprintln!("zhbench prime failed: {e}");
                    process::exit(1);
                }
            }
            if typed_keys.is_empty() {
                let t0 = Instant::now();
                let cand_objs = runner.candidates(opt.cand_limit.min(10));
                list = cand_objs.iter().map(|c| c.text.clone()).collect();
                tag_list = cand_objs.iter().map(cand_tag).collect();
                if let Some(ref mut m) = model {
                    match m.next_words(&context, 3) {
                        Ok(ws) => {
                            for w in ws {
                                list.push(w.text);
                                tag_list.push("G".to_owned());
                            }
                        }
                        Err(e) => {
                            eprintln!("zhbench next_words failed: {e}");
                            process::exit(1);
                        }
                    }
                }
                let _ = writeln!(keys_out, "{}", t0.elapsed().as_secs_f64() * 1e6);
            } else {
                if opt.session != 0 {
                    runner.set_context(&context);
                }
                let bytes = typed_keys.as_bytes();
                for (i, &b) in bytes.iter().enumerate() {
                    let t0 = Instant::now();
                    let mut k = Key::press(b as u32, 0);
                    if opt.phone_touch != 0 {
                        let (tx, ty) = explicit_taps
                            .as_ref()
                            .and_then(|v| v.get(i).copied())
                            .unwrap_or_else(|| {
                                synth_gaussian_tap(&portrait_layout, b as u32, item, i)
                            });
                        k.x = tx;
                        k.y = ty;
                    }
                    runner.key(&k);
                    let last = i + 1 == bytes.len();
                    let want = if last {
                        opt.cand_limit
                    } else {
                        opt.page_size.max(if model.is_some() {
                            opt.rerank as i32
                        } else {
                            0
                        })
                    };
                    let cand_objs = runner.candidates(want);
                    list = cand_objs.iter().map(|c| c.text.clone()).collect();
                    let mut base_tag: HashMap<String, String> = HashMap::new();
                    if last {
                        for c in &cand_objs {
                            base_tag
                                .entry(c.text.clone())
                                .or_insert_with(|| cand_tag(c));
                        }
                    }
                    let base_us = t0.elapsed().as_secs_f64() * 1e6;
                    let mut scored_opt: Option<Scored> = None;
                    if let Some(ref mut m) = model {
                        m.profile = Profile::default();
                        match rerank(
                            m,
                            &opt,
                            &context,
                            &typed_keys[..=i],
                            list,
                            last && opt.dump != 0,
                        ) {
                            Ok((new_list, sc)) => {
                                list = new_list;
                                scored_opt = sc;
                            }
                            Err(e) => {
                                eprintln!("zhbench rerank failed: {e}");
                                process::exit(1);
                            }
                        }
                    }
                    if last {
                        tag_list.clear();
                        for txt in &list {
                            let tag = base_tag.get(txt).cloned().unwrap_or_else(|| "G".to_owned());
                            tag_list.push(tag);
                        }
                    }
                    if let (Some(ref df), Some(sc)) = (&dump_file, scored_opt) {
                        if let Ok(mut w) = df.lock() {
                            for (j, text) in sc.rime.iter().enumerate() {
                                let _ = writeln!(w, "{item}\t{j}\t{}\t{text}", sc.log_prob[j]);
                            }
                            for g in &sc.generated {
                                let _ = writeln!(w, "{item}\t-1\t{}\t{}", g.log_prob, g.text);
                            }
                        }
                    }
                    if let Some(ref mut m) = model {
                        if last && opt.dump != 0 && opt.fix != 0 {
                            let mut fixes = Vec::new();
                            for c in runner.corrections(&typed_keys, opt.fix) {
                                let bytes = c.text.as_bytes();
                                let mut han_only = !bytes.is_empty();
                                let mut pos = 0usize;
                                while pos < bytes.len() {
                                    let u = bytes[pos];
                                    han_only = han_only && (0xe3..=0xe9).contains(&u);
                                    pos += if u < 0x80 {
                                        1
                                    } else if (u >> 5) == 6 {
                                        2
                                    } else if (u >> 4) == 14 {
                                        3
                                    } else {
                                        4
                                    };
                                }
                                if han_only {
                                    fixes.push(c.text);
                                }
                            }
                            let lp = m.score(&context, &typed_keys, &fixes).unwrap_or_else(|e| {
                                eprintln!("zhbench fix score failed: {e}");
                                process::exit(1);
                            });
                            if let Some(ref df) = dump_file {
                                if let Ok(mut w) = df.lock() {
                                    for (j, text) in fixes.iter().enumerate() {
                                        let _ = writeln!(w, "{item}\t-2\t{}\t{text}", lp[j]);
                                    }
                                }
                            }
                        }
                    }
                    let _ = writeln!(keys_out, "{}", t0.elapsed().as_secs_f64() * 1e6);
                    if let (Some(ref mut pw), Some(ref m)) = (&mut prof, &model) {
                        let _ = write!(pw, "{}\t{}", i + 1, base_us);
                        for us in m.profile.us {
                            let _ = write!(pw, "\t{us}");
                        }
                        let _ = writeln!(pw, "\t{}\t{}", m.profile.decodes, m.profile.tokens);
                    }
                }
            }
        }

        let rank: i32 = if let Some(ar) = async_override_rank {
            ar
        } else {
            let mut found = -1;
            for (i, cand) in list.iter().take(opt.cand_limit as usize).enumerate() {
                if cand == target {
                    found = i as i32;
                    break;
                }
            }
            found
        };
        let emit_top = opt.engine_page_size.max(6) as usize;
        let mut top = String::new();
        let mut top_tags = String::new();
        for (i, cand) in list.iter().take(emit_top).enumerate() {
            if i > 0 {
                top.push('|');
                top_tags.push('|');
            }
            top.push_str(cand);
            top_tags.push_str(tag_list.get(i).map_or("W", String::as_str));
        }

        let mut out_rank = rank;
        if opt.session != 0 {
            if let Runner::Session(ref mut cs) = runner {
                if sn.action == "turn_commit" {
                    let committed = commit_target_core(cs, target);
                    if committed != *target {
                        eprintln!(
                            "zhbench: turn_commit mismatch in s={} wanted=\"{}\" got=\"{}\"",
                            sn.session_id, target, committed
                        );
                        session_failed = true;
                        setup_failures += 1;
                        cs.forget();
                        out_rank = -2;
                    } else if sn.send {
                        cs.key(&Key::press(keysym::RETURN, 0));
                        let _ = cs.take_commit();
                        cs.set_context("", "", false);
                    }
                } else if sn.action == "commit" {
                    let _ = commit_target_core(cs, target);
                } else if sn.action == "commit_top1" {
                    if !list.is_empty() {
                        cs.select_candidate(0);
                        let _ = cs.take_commit();
                    }
                    if let Some(e) = cs.engine(Lang::Chinese) {
                        if e.composing() {
                            e.clear();
                        }
                    }
                } else if let Some(e) = cs.engine(Lang::Chinese) {
                    if e.composing() {
                        e.clear();
                    }
                }
            }
        }
        let _ = writeln!(out, "{out_rank}\t{keys}\t{target}\t{top}\t{top_tags}");
    }

    if opt.async_burst_ms > 0 && core {
        let mut cu = async_catchup_ms;
        cu.sort_by(|a, b| a.total_cmp(b));
        let p50 = if cu.is_empty() {
            0.0
        } else {
            cu[(cu.len() - 1).min((cu.len() as f64 * 0.5) as usize)]
        };
        let p95 = if cu.is_empty() {
            0.0
        } else {
            cu[(cu.len() - 1).min((cu.len() as f64 * 0.95) as usize)]
        };
        let hold_rate = if async_keys_total == 0 {
            0.0
        } else {
            100.0 * async_keys_held as f64 / async_keys_total as f64
        };
        let async_top1 = if async_items_total == 0 {
            0.0
        } else {
            100.0 * async_top1_ok as f64 / async_items_total as f64
        };
        let mut af = File::create(&async_sidecar_path).unwrap_or_else(|e| {
            eprintln!("failed to create async sidecar {async_sidecar_path}: {e}");
            process::exit(1);
        });
        if let Err(e) = writeln!(
            af,
            "{{\"burst_ms\":{},\"keys_total\":{},\"keys_held\":{},\"hold_rate\":{:.2},\"catch_up_p50_ms\":{:.2},\"catch_up_p95_ms\":{:.2},\"async_top1\":{:.2}}}",
            opt.async_burst_ms,
            async_keys_total,
            async_keys_held,
            hold_rate,
            p50,
            p95,
            async_top1
        ) {
            eprintln!("failed to write async sidecar {async_sidecar_path}: {e}");
            process::exit(1);
        }
    }

    if setup_failures > 0 {
        eprintln!("zhbench: ERROR: {setup_failures} turn_commit setup failure(s)");
    }
    let _ = writeln!(keys_out, "rss_kb {}", peak_rss_kb());
    let _ = out.flush();
    let _ = keys_out.flush();
    if let Some(ref df) = dump_file {
        if let Ok(mut w) = df.lock() {
            let _ = w.flush();
        }
    }
    if let Some(ref mut pw) = prof {
        let _ = pw.flush();
    }
}
